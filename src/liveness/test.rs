#[path = "../../tests/common/liveness/mod.rs"]
mod common;
mod limit;
mod quotient;
mod spread;
mod threads;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use common::{N, Promise, Promises, Prop, Walk, WalkStep, oracle, random, validate, walk};

use super::fair::{self, SEARCHED};
use super::store::{Chunks, Id, Offsets, Packed};
use super::*;
use crate::chunks::CHUNK_BYTES;
use crate::matching::SPLIT;
use crate::tests::{Colliding, SHARDS, shards, spread, support, violation};
use crate::{Error, Graph, Property, Step, checker};

fn idle() -> Walk {
	common::walk(1, &[] as &[(u8, u8, Promises)])
}

impl Fair for Colliding {
	type Class = ();

	fn fairness(&self, _: &u8, _: &Self, out: &mut Vec<Fairness>) {
		out.push(Fairness::Weak(()));
	}
}

#[test]
fn conditional_properties_fail_when_their_triggers_are_unreachable() {
	let init = idle();
	let properties = [
		Property::leads_to("leads", |_| false, |_| false),
		Property::leads_to_within("leads within", 1, |_| false, |_| false).into(),
		Property::<_, Graph>::can_reach("can reach", |_| false, |_| false).into(),
		Property::<_, Graph>::can_reach_within("can reach within", 1, |_| false, |_| false).into(),
		Property::<_, Graph>::once("once", |_| false, |_| false).into(),
		Property::<_, Graph>::historically("historically", |_| false, |_| false).into(),
		Property::<_, Graph>::since("since", |_| false, |_| false, |_| false).into(),
	];
	let Err(Error::Vacuous(vacuous)) = checker(init).with_properties(properties.iter()).live() else {
		panic!("expected a vacuous-property error");
	};
	assert_eq!(
		vacuous.properties.iter().map(AsRef::as_ref).collect::<Vec<_>>(),
		[
			"leads",
			"leads within",
			"can reach",
			"can reach within",
			"once",
			"historically",
			"since",
		]
	);
}

#[test]
fn allow_vacuous_is_preserved_when_a_graph_property_enters_live() {
	let property = Property::<_, Graph>::can_reach("never", |_| false, |_| false).allow_vacuous();
	assert!(checker(idle()).property(property).live().is_ok());
}

#[test]
fn a_later_counterexample_beats_an_earlier_vacuous_property() {
	let properties = [
		Property::leads_to("vacuous", |_| false, |_| false),
		Property::eventually("broken", |_| false),
	];
	let Err(Error::Violation(violation)) = checker(idle()).with_properties(properties.iter()).live() else {
		panic!("expected the later property to break");
	};
	assert_eq!(violation.rule, "broken");
}

#[test]
fn vacuous_properties_beat_uncovered_goals() {
	let property = Property::leads_to("vacuous", |_| false, |_| false);
	let result = checker(idle()).cover("missing", |_| false).property(property).live();
	assert!(matches!(result, Err(Error::Vacuous(_))));
}

#[test]
fn property_names_must_be_unique() {
	let result = std::panic::catch_unwind(|| {
		let properties = [
			Property::eventually("same", |_| true),
			Property::settles("same", |_| true),
		];
		let _ = checker(idle()).with_properties(properties.iter()).live();
	});
	let panic = result.expect_err("duplicate property names must panic");
	let text = panic.downcast_ref::<String>().expect("panic text");
	assert!(text.contains("duplicate property \"same\""), "{text}");
}

#[test]
fn property_registration_rejects_empty_collections_immediately() {
	let result = std::panic::catch_unwind(|| {
		let empty = std::iter::empty::<Property<'static, Walk>>();
		let _ = checker(idle()).with_properties(empty);
	});
	let panic = result.expect_err("empty property collections must panic");
	let text = panic.downcast_ref::<String>().expect("panic text");
	assert!(
		text.contains("with_properties requires at least one property"),
		"{text}"
	);
}

#[test]
fn property_registration_rejects_duplicate_names_immediately() {
	let result = std::panic::catch_unwind(|| {
		let _ = checker(idle())
			.property(Property::eventually("same", |_| true))
			.property(Property::settles("same", |_| true));
	});
	let panic = result.expect_err("duplicate property names must panic during registration");
	let text = panic.downcast_ref::<String>().expect("panic text");
	assert!(text.contains("duplicate property \"same\""), "{text}");
}

#[test]
fn property_scope_can_still_be_given_explicitly() {
	let property = Property::<_, Graph>::recoverable("same", |_| true);
	assert!(checker(idle()).property::<Graph>(&property).properties().is_ok());
}

#[test]
fn vacuity_agrees_across_threads_and_reductions() {
	let property = || Property::<_, Graph>::once("never", |_| false, |_| false);
	let exact = checker(idle()).property(property()).properties();
	let parallel = crate::tests::spread(checker(idle()), 2)
		.property(property())
		.properties();
	let quotient = checker(idle())
		.quotient(|_: &Walk| ())
		.audit()
		.property(property())
		.properties();
	let canonical = checker(idle())
		.canonical(|_: &Walk| ())
		.audit()
		.property(property())
		.properties();
	for result in [exact, parallel, quotient, canonical] {
		let Err(Error::Vacuous(vacuous)) = result else {
			panic!("expected vacuity");
		};
		assert_eq!(vacuous.properties, ["never"]);
	}
}

/// An assumed key can hide the cycle. Both the exact prefix and an audit
/// detect the same mistake in a handwritten hash.
#[test]
fn a_hash_that_skips_a_field_hides_a_cycle() {
	let search =
		|| checker(Colliding { at: 0, exit: false }).property(Property::eventually("AtOne", |c: &Colliding| c.at == 1));
	assert_eq!(
		search()
			.quotient(|c| c.at.min(1))
			.assume_sound()
			.live()
			.unwrap()
			.stats
			.distinct,
		2
	);
	assert!(crate::tests::message(|| search().live()).contains("Hash collision"));
	let refused = crate::tests::message(|| drop(search().audit().live()));
	assert!(
		refused.contains("Hash collision for unequal states after [1] and [2]"),
		"{refused}"
	);
}

/// The index of the first of `props` that [`oracle`] finds broken, and the length of its stem.
fn first_broken(init: &Walk, props: &[Prop]) -> Option<(usize, usize)> {
	(props.iter().enumerate()).find_map(|(i, &prop)| oracle(&init.spec, prop).map(|stem| (i, stem)))
}

/// Check `props` together on `init`, on one thread and several: the [`first_broken`] is reported, with a lasso as short as when checked alone.
fn matches_oracle_together(init: &Walk, props: &[Prop], expected: Option<(usize, usize)>) {
	const NAMES: [&str; 5] = ["0", "1", "2", "3", "4"];
	for threads in [None, Some(2), Some(3)] {
		let properties: Vec<_> = props.iter().zip(NAMES).map(|(prop, name)| prop.named(name)).collect();
		let checker = checker(init.clone());
		let result = match threads {
			None => checker.with_properties(properties.iter()).live(),
			Some(threads) => spread(checker, threads).with_properties(properties.iter()).live(),
		};
		let Some((i, stem)) = expected else {
			assert!(result.is_ok(), "{props:?} on {:?}", init.spec.steps);
			continue;
		};
		let violation = violation(result);
		assert_eq!(
			(violation.rule.as_ref(), violation.trace().events.len()),
			(NAMES[i], stem),
			"{props:?} on {:?}",
			init.spec.steps
		);
		validate(init, props[i], &violation);
	}
}

/// Several properties sharing one graph, on graphs with and without cycles.
fn matches_brute_force_with_several_properties(shard: usize) {
	let mut next = random(0x6a09_e667_f3bc_c908);
	// How often each position was the first broken, and how often none was.
	let mut first = [0; 6];
	for case in 0..if cfg!(miri) { 2 * SHARDS } else { 6_000 } {
		let nodes = 2 + next(5) as u8;
		let steps: Vec<WalkStep> = (0..next(12))
			.map(|_| {
				let promises = Promises::random(&mut next, |next| match next(3) {
					0 | 1 => Promise::Weak(next(3) as u16),
					_ => Promise::Strong(3 + next(2) as u16),
				});
				let (from, to) = (next(u64::from(nodes)) as u8, next(u64::from(nodes)) as u8);
				// Every other graph is acyclic but for stutters.
				let (from, to) = if case % 2 == 0 {
					(from.min(to), from.max(to))
				} else {
					(from, to)
				};
				(from, to, promises)
			})
			.collect();
		// Some trivially true, so later ones are often reached.
		let props: Vec<Prop> = (0..1 + next(5))
			.map(|_| match next(8) {
				0 => Prop::Settles(u64::MAX),
				1 => Prop::StepsSettle(0),
				2 => Prop::LeadsTo(0, 0),
				3 => Prop::Eventually(1),
				_ => Prop::random(&mut next, nodes),
			})
			.collect();
		// Assign pairs so every shard checks graphs with and without cycles.
		if case / 2 % SHARDS == shard {
			let init = walk(nodes, &steps);
			let expected = first_broken(&init, &props);
			first[expected.map_or(5, |(i, _)| i)] += 1;
			matches_oracle_together(&init, &props, expected);
		}
	}
	assert!(cfg!(miri) || first.iter().all(|&n| n >= 50 / SHARDS), "{first:?}");
}

shards!(matches_brute_force_with_several_properties);

/// As many classes as each width a packed label takes, up to past a byte, alone and overlapping.
fn matches_brute_force_with_many_classes(shard: usize) {
	let mut next = random(0xbb67_ae85_84ca_a73b);
	let mut broken = 0;
	// Fewer of the large ones, whose brute force takes time quadratic in the classes.
	for (classes, cases) in [
		(0u64, 60),
		(1, 60),
		(2, 60),
		(3, 60),
		(4, 60),
		(15, 60),
		(16, 60),
		(255, 8),
		(256, 8),
		(300, 8),
	]
	.into_iter()
	.filter(|&(classes, _)| !cfg!(miri) || classes < 255)
	{
		for case in 0..if cfg!(miri) { SHARDS } else { cases } {
			let nodes = 2 + next(3) as u8;
			// Each class at least once, then some unfair steps, or none for one class alone.
			let unfair = if case % 2 == 0 { 0 } else { 1 + next(4) };
			let class = |i| match i {
				_ if i >= classes => Promise::Unfair,
				0..256 => Promise::Weak(i as u16),
				_ => Promise::Strong(i as u16),
			};
			let steps: Vec<WalkStep> = (0..classes + unfair)
				.map(|i| {
					// Every fourth graph overlaps its later classes with earlier ones.
					let overlaps = case % 4 > 1 && i > classes / 2;
					let other = if overlaps { class(next(i)) } else { N };
					let promises = Promises([class(i), other, N]);
					(next(u64::from(nodes)) as u8, next(u64::from(nodes)) as u8, promises)
				})
				.collect();
			let props = [Prop::random(&mut next, nodes), Prop::random(&mut next, nodes)];
			// Reverse every other group so each eight gives every shard both parities
			// and one graph each with and without overlapping classes.
			let slot = case % SHARDS;
			let owner = if case / SHARDS % 2 == 0 {
				slot
			} else {
				SHARDS - 1 - slot
			};
			if owner != shard {
				continue;
			}
			let init = walk(nodes, &steps);
			let expected = first_broken(&init, &props);
			matches_oracle_together(&init, &props, expected);
			broken += usize::from(expected.is_some());
		}
	}
	assert!(
		cfg!(miri) || (100 / SHARDS..350 / SHARDS).contains(&broken),
		"{broken} broken"
	);
}

shards!(matches_brute_force_with_many_classes);

/// The states of the fair components left of `within`, by repeatedly closing reachability
/// over what is left and dropping what cannot be on a fair cycle: each state's component.
fn components(edges: &[Vec<(u32, Vec<usize>)>], strong: &[bool], within: u64) -> Vec<u64> {
	let n = edges.len();
	let mut left = within;
	loop {
		let inside = |s: usize| left >> s & 1 == 1;
		let mut reach: Vec<u64> = (0..n).map(|s| if inside(s) { 1 << s } else { 0 }).collect();
		loop {
			let before = reach.clone();
			for s in (0..n).filter(|&s| inside(s)) {
				for (to, _) in &edges[s] {
					reach[s] |= reach[*to as usize];
				}
			}
			if reach == before {
				break;
			}
		}
		let component: Vec<u64> = (0..n)
			.map(|s| {
				(0..n)
					.filter(|&t| reach[s] >> t & 1 == 1 && reach[t] >> s & 1 == 1)
					.fold(0, |set, t| set | 1 << t)
			})
			.collect();
		let fair = |s: usize| {
			let members = || (0..n).filter(|&t| component[s] >> t & 1 == 1);
			let enables = |t: usize, class| edges[t].iter().any(|(_, c)| c.contains(&class));
			(0..strong.len()).all(|class| {
				let taken = members().any(|t| {
					edges[t]
						.iter()
						.any(|(to, c)| c.contains(&class) && component[s] >> to & 1 == 1)
				});
				taken
					|| if strong[class] {
						!enables(s, class)
					} else {
						!members().all(|t| enables(t, class))
					}
			})
		};
		let keep = (0..n).filter(|&s| inside(s) && fair(s)).fold(0, |set, s| set | 1 << s);
		if keep == left {
			return component;
		}
		left = keep;
	}
}

/// Splitting parts of random graphs of up to 40 states, sparse to dense, into fair components
/// against [`components`], on one thread and several.
fn splits_into_the_fair_components(shard: usize) {
	let (kept, overlapping) = split_graphs(if cfg!(miri) { SHARDS } else { 3_000 }, Some(shard));
	assert!(cfg!(miri) || kept.iter().all(|&n| n > 1_000 / SHARDS), "{kept:?}");
	assert!(
		cfg!(miri) || (500 / SHARDS..2_500 / SHARDS).contains(&overlapping),
		"{overlapping} overlapping"
	);
}

// The sixth graph is the first to keep a multi-state component, which the sharded draws above stop
// short of under Miri.
#[test]
fn splits_into_the_fair_components_sample() {
	let (kept, overlapping) = split_graphs(6, None);
	assert!(kept.iter().all(|&n| n > 0), "{kept:?}");
	assert!((1..6).contains(&overlapping), "{overlapping} overlapping");
}

fn split_graphs(cases: usize, shard: Option<usize>) -> ([usize; 2], usize) {
	let mut next = random(0x3c6e_f372_fe94_f82b);
	let mut kept = [0; 2];
	let mut overlapping = 0;
	for case in 0..cases {
		let n = 1 + next(40);
		let degree = 1 + next(3);
		let strong: Vec<bool> = (0..next(5)).map(|_| next(2) == 0).collect();
		// Most steps lead on, so tails, bridges, and small components are common.
		let back = 1 + next(8);
		// Whether a step may take several classes.
		let overlap = next(3) > 0;
		let edges: Vec<Vec<(u32, Vec<usize>)>> = (0..n)
			.map(|s| {
				(0..next(degree + 1))
					.filter_map(|_| {
						let to = if next(back) == 0 { next(n) } else { s + 1 + next(6) };
						let classes = strong.len() as u64;
						let mut taken: Vec<usize> = (0..if overlap { 3 } else { 1 })
							.map(|_| next(3 * classes + 1))
							.filter(|&c| c < classes)
							.map(|c| c as usize)
							.collect();
						canonical(&mut taken);
						(to < n && to != s).then_some((to as u32, taken))
					})
					.collect()
			})
			.collect();
		let within = if next(2) == 0 { u64::MAX } else { next(u64::MAX) } & ((1 << n) - 1);
		if shard.is_some_and(|shard| case % SHARDS != shard) {
			continue;
		}
		let mut graph = StateGraph::new(0);
		graph.strong.clone_from(&strong);
		for out in &edges {
			graph.state();
			for (to, classes) in out {
				graph.edge(*to, classes);
			}
		}
		graph.end();
		let flat = || edges.iter().flatten().enumerate();
		assert!(flat().all(|(e, (_, classes))| graph.classes(e).eq(classes.iter().copied())));
		assert!(flat().all(|(e, (_, classes))| graph.has_classes(e) == !classes.is_empty()));
		// Only an edge taking several classes costs the graph any sets.
		let overlaps = flat().any(|(_, (_, classes))| classes.len() > 1);
		assert_eq!(graph.sets.len() > 0, overlaps);
		overlapping += usize::from(overlaps);
		let expected = components(&edges, &strong, within);
		for &set in &expected {
			kept[usize::from(set.count_ones() > 1)] += usize::from(set != 0);
		}
		for threads in [1, 4] {
			let mut groups: fair::Groups = (0..n)
				.map(|s| (within >> s & 1 == 1).then(|| Id::new(SEARCHED)))
				.collect();
			fair::split(&graph, &mut groups, threads);
			let got: Vec<u64> = groups
				.iter()
				.map(|group| {
					let same = |t: &u64| group.is_some() && groups[*t as usize] == *group;
					(0..n).filter(same).fold(0, |set, t| set | 1 << t)
				})
				.collect();
			assert_eq!(got, expected, "{threads} threads on {edges:?} {strong:?} {within:#b}");
		}
	}
	(kept, overlapping)
}

shards!(splits_into_the_fair_components);

/// A ring of three whose steps go elsewhere once `calls` of them were taken.
#[derive(Clone)]
struct Drifting {
	at: u8,
	calls: Arc<AtomicUsize>,
}

impl fmt::Debug for Drifting {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		write!(f, "{}", self.at)
	}
}

impl PartialEq for Drifting {
	fn eq(&self, other: &Self) -> bool {
		self.at == other.at
	}
}

impl Eq for Drifting {}

impl Hash for Drifting {
	fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
		self.at.hash(state);
	}
}

impl Machine for Drifting {
	type Event = ();

	fn step(&self, _: &(), cx: Step<'_, Self>) -> crate::Transition {
		let left = self.calls.load(Ordering::Relaxed).checked_sub(1);
		self.calls.store(left.unwrap_or(0), Ordering::Relaxed);
		cx.update(|next| next.at = (self.at + 1) % 3 + if left.is_some() { 0 } else { 3 })
	}

	fn events(&self, out: &mut Vec<()>) {
		out.push(());
	}
}

impl Fair for Drifting {
	type Class = ();

	fn fairness(&self, (): &(), _: &Self, out: &mut Vec<Fairness>) {
		out.push(Fairness::Weak(()));
	}
}

#[test]
fn detects_a_machine_that_drifts_before_the_replay() {
	// Three steps to record, two (parallel tree walk) or three (serial search) to rediscover the
	// fingerprints, and three to replay.
	for threaded in [false, true] {
		for calls in [3, 6, 9] {
			let message = match calls {
				3 => Some("a second search visited different states"),
				6 => Some("a recorded step did not replay"),
				_ => None,
			};
			let result = std::panic::catch_unwind(|| {
				// No audit, whose own steps would count.
				let checker = checker(Drifting {
					at: 0,
					calls: Arc::new(AtomicUsize::new(calls)),
				});
				let never = [Property::eventually("Never", |_: &Drifting| false)];
				let result = if threaded {
					spread(checker, 2).with_properties(never.iter()).live()
				} else {
					checker.with_properties(never.iter()).live()
				};
				violation(result).cycle().map(<[_]>::len)
			});
			match (result, message) {
				(Ok(cycle), None) => assert_eq!(cycle, Some(3)),
				(Err(panic), Some(message)) => {
					let text = panic
						.downcast_ref::<String>()
						.cloned()
						.or_else(|| panic.downcast_ref::<&str>().map(ToString::to_string));
					let text = text.expect("a message");
					assert!(text.contains(message), "{text}");
				}
				(result, message) => panic!("threaded {threaded} after {calls}: got {result:?}, not {message:?}"),
			}
		}
	}
}

/// Non-determinism cases that a naive parent-link replay without a `(index, fingerprint)` digest
/// would miss:
/// 1. Drifting into a *different* closed cycle returning to `init` (`0 -> 4 -> 5 -> 0`).
/// 2. Drifting on a trace-only (`recoverable`) counterexample with zero stem/cycle hops.
/// 3. Swapping two events' targets (`0 --0--> 1, 0 --1--> 2` becomes `0 --0--> 2, 0 --1--> 1`),
///    preserving the exact visited state set and BFS depths (catching what an index-free multiset
///    digest would miss).
#[test]
fn parallel_recall_catches_closed_cycle_trace_and_permutation_drift() {
	#[derive(Clone, Debug)]
	enum Mode {
		ClosedCycle,
		TraceOnly,
		Permute,
	}

	#[derive(Clone, Debug)]
	struct Shifty {
		at: u8,
		mode: Mode,
		calls: Arc<AtomicUsize>,
	}

	impl PartialEq for Shifty {
		fn eq(&self, other: &Self) -> bool {
			self.at == other.at
		}
	}
	impl Eq for Shifty {}
	impl Hash for Shifty {
		fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
			self.at.hash(state);
		}
	}

	impl Machine for Shifty {
		type Event = u8;

		fn events(&self, out: &mut Vec<u8>) {
			match self.mode {
				Mode::ClosedCycle => out.push(0),
				Mode::TraceOnly => {
					if self.at < 2 || (self.at >= 4 && self.at < 5) {
						out.push(0);
					}
				}
				Mode::Permute => {
					if self.at == 0 {
						out.extend([0, 1]);
					} else {
						out.push(0);
					}
				}
			}
		}

		fn step(&self, event: &u8, cx: Step<'_, Self>) -> crate::Transition {
			let mut n = self.calls.load(Ordering::Relaxed);
			let drifted = loop {
				let Some(next) = n.checked_sub(1) else {
					break true;
				};
				match self
					.calls
					.compare_exchange_weak(n, next, Ordering::Relaxed, Ordering::Relaxed)
				{
					Ok(_) => break false,
					Err(now) => n = now,
				}
			};
			let next_at = match self.mode {
				Mode::ClosedCycle => match (drifted, self.at) {
					(false, 0) => 1,
					(false, 1) => 2,
					(false, 2) => 0,
					(true, 0) => 4,
					(true, 4) => 5,
					_ => 0,
				},
				Mode::TraceOnly => match (drifted, self.at) {
					(false, 0) => 1,
					(false, 1) => 2,
					(true, 0) => 4,
					(true, 4) => 5,
					_ => return cx.refuse(),
				},
				Mode::Permute => match (drifted, self.at, *event) {
					(false, 0, 0) => 1,
					(false, 0, 1) => 2,
					(true, 0, 0) => 2,
					(true, 0, 1) => 1,
					(_, 1, _) => 1,
					(_, 2, _) => 2,
					_ => return cx.refuse(),
				},
			};
			cx.update(|next| next.at = next_at)
		}

		fn quiet(&self) -> Result<(), &'static str> {
			Ok(())
		}
	}

	impl Fair for Shifty {
		type Class = ();

		fn fairness(&self, _: &u8, _: &Self, out: &mut Vec<Fairness>) {
			out.push(Fairness::Weak(()));
		}
	}

	fn expect_drift(name: &str, f: impl FnOnce() + std::panic::UnwindSafe) {
		let panic = std::panic::catch_unwind(f).expect_err(name);
		let text = panic
			.downcast_ref::<String>()
			.cloned()
			.or_else(|| panic.downcast_ref::<&str>().map(ToString::to_string))
			.expect("panic message");
		assert!(
			text.contains("a second search visited different states"),
			"{name}: unexpected panic {text}"
		);
	}

	// 1. ClosedCycle: 3 steps during search (0->1, 1->2, 2->0), then drifts to 0->4->5->0.
	expect_drift("closed cycle", || {
		let init = Shifty {
			at: 0,
			mode: Mode::ClosedCycle,
			calls: Arc::new(AtomicUsize::new(3)),
		};
		let _ = spread(checker(init), 2)
			.property(Property::eventually("Never", |_: &Shifty| false))
			.live();
	});

	// 2. TraceOnly: 2 steps during search (0->1, 1->2), then drifts to 0->4->5.
	//    Counterexample is trace to index 2 with zero stem/cycle hops.
	expect_drift("trace only", || {
		let init = Shifty {
			at: 0,
			mode: Mode::TraceOnly,
			calls: Arc::new(AtomicUsize::new(2)),
		};
		let _ = spread(checker(init), 2)
			.property(Property::<_, Graph>::recoverable("Target", |s: &Shifty| s.at == 9))
			.properties();
	});

	// 3. Permute: 4 steps during search (0->1, 0->2, 1->1, 2->2), then swaps 0's events.
	//    Visited state set {0, 1, 2} and depths {(0,0), (1,1), (2,1)} are unchanged!
	expect_drift("permute events", || {
		let init = Shifty {
			at: 0,
			mode: Mode::Permute,
			calls: Arc::new(AtomicUsize::new(4)),
		};
		let _ = spread(checker(init), 2)
			.property(Property::eventually("Never", |_: &Shifty| false))
			.live();
	});
}

/// A graph takes indices short of `u32::MAX - 1`, leaving room for an [`Id`] of each and one
/// more, and refuses any past them.
#[test]
fn refuses_states_past_the_limit() {
	assert_eq!(Id::new(u32::MAX - 1).get(), u32::MAX - 1);
	assert!(std::panic::catch_unwind(|| Id::new(u32::MAX)).is_err());
	graph::admit(graph::MOST - 1);
	assert!(std::panic::catch_unwind(|| graph::admit(graph::MOST)).is_err());
}

#[test]
fn an_optional_id_takes_four_bytes() {
	assert_eq!(size_of::<Option<Id>>(), 4);
}

#[test]
fn packs_values_as_they_widen() {
	let mut next = random(0xa54f_f53a_5f1d_36f1);
	// Each run draws from more bits than the last, from a constant to a full word.
	let mut packed = Packed::new();
	let mut plain = Vec::new();
	for (bits, width) in [(0, 0), (1, 1), (2, 2), (3, 4), (7, 8), (9, 16), (31, 32), (32, 32)] {
		let most = u32::try_from((1u64 << bits) - 1).unwrap();
		for i in 0..if cfg!(miri) { 32 } else { 1_000 } + next(64) {
			let value = if i == 0 { most } else { next(1 << bits) as u32 };
			packed.push(value);
			plain.push(value);
		}
		assert_eq!(packed.width(), width);
		assert!((0..plain.len()).all(|i| packed.get(i) == plain[i]), "{bits} bits");
	}
	// A constant other than zero costs nothing, and widens straight to what follows it needs.
	let mut packed = Packed::new();
	for _ in 0..100 {
		packed.push(5);
	}
	assert_eq!((packed.width(), packed.get(99)), (0, 5));
	packed.push(0);
	assert_eq!((packed.width(), packed.get(99), packed.get(100)), (4, 5, 0));
}

#[test]
fn chunks_keep_every_value() {
	// Past two chunks of each, one of them a value a chunk.
	fn keeps<T: Clone + PartialEq + fmt::Debug>(n: usize, value: impl Fn(usize) -> T) {
		let mut chunks = Chunks::<T>::new();
		for i in 0..n {
			assert_eq!(chunks.len(), i);
			chunks.push(value(i));
		}
		assert!((0..n).all(|i| *chunks.get(i) == value(i)));
		assert!(chunks.iter().cloned().eq((0..n).map(&value)));
		assert!(chunks.into_iter().eq((0..n).map(value)));
	}
	keeps(600_000 / ((1 << 20) / CHUNK_BYTES), |i| i as u32);
	keeps(5, |i| vec![i; 3]);
	keeps(5, |_| ());
	// Values this large need a larger stack than a test's.
	std::thread::Builder::new()
		.stack_size(1 << 26)
		.spawn(|| keeps(3, |i| [i as u8; CHUNK_BYTES + 1]))
		.expect("a thread")
		.join()
		.expect("large values keep");
}

/// Edge indices past `u32::MAX` move every offset to eight bytes.
#[cfg(target_pointer_width = "64")]
#[test]
fn offsets_outgrow_four_bytes() {
	let last = u32::MAX as usize;
	let all = [0, 0, 7, last - 1, last, last + 1, last + 1, last * 5];
	let mut offsets = Offsets::new();
	for (i, &offset) in all.iter().enumerate() {
		offsets.push(offset);
		assert_eq!(matches!(offsets, Offsets::Long(_)), offset > last);
		assert_eq!(offsets.len(), i + 1);
		assert!((0..=i).all(|j| offsets.get(j) == all[j]));
	}
}

/// Numbers follow insertion order through the split into shards, for fingerprints that share a
/// slot or a shard too.
#[test]
fn numbers_fingerprints_as_a_map_does() {
	let mut next = random(0x510e_527f_ade6_82d1);
	let mut map = HashMap::new();
	let mut index = Index::new();
	for _ in 0..5 * SPLIT {
		let key = next(4 * SPLIT as u64);
		// Four to each of either half, though no two alike in both.
		let half = |key: u64| (key / 4).wrapping_mul(0x9e37_79b9_7f4a_7c15);
		let print = [
			half(key),
			half(key.rotate_left(2) ^ (key >> 62)).rotate_left(32) ^ (key % 4),
		];
		let known = map.get(&key).copied();
		assert_eq!(index.find(print), known);
		let number = map.len() as u32;
		assert_eq!(index.insert(print), known.map_or(Ok(number), Err));
		map.entry(key).or_insert(number);
	}
	assert!(map.len() > 2 * SPLIT, "never split");
}

#[test]
fn a_stem_reaches_the_longest_an_id_holds() {
	assert_eq!(lasso::farther(Id::new(u32::MAX - 2)).get(), u32::MAX - 1);
}

#[test]
#[should_panic(expected = "a stem would take 2^32 - 1 steps or more")]
fn a_longer_stem_panics() {
	lasso::farther(Id::new(u32::MAX - 1));
}

#[test]
fn flood_resumes_worker_panic() {
	let caller = std::thread::current().id();
	let both = std::sync::Barrier::new(2);
	let panic = std::panic::catch_unwind(|| {
		flood::flood(2, vec![0, 1], |s, _| {
			both.wait();
			if std::thread::current().id() != caller {
				std::panic::panic_any(s);
			}
		});
	})
	.unwrap_err();
	assert!(panic.downcast::<u32>().is_ok());
}

#[test]
fn partitioned_peel_matches_serial_peel() {
	let mut next = random(0x243f_6a88_85a3_08d3);
	for _ in 0..if cfg!(miri) { 4 } else { 200 } {
		let n = 2 + next(32) as usize;
		let mut graph = StateGraph::new(0);
		graph.strong.push(false);
		for s in 0..n {
			graph.state();
			for _ in 0..next(4) {
				let to = next(n as u64) as u32;
				if to != s as u32 {
					let classes: &[usize] = if next(2) == 0 { &[0] } else { &[] };
					graph.edge(to, classes);
				}
			}
		}
		graph.end();
		let groups: fair::Groups = (0..n).map(|_| (next(4) > 0).then(|| Id::new(SEARCHED))).collect();
		let mut serial = groups.clone();
		let mut parallel = groups;
		fair::split(&graph, &mut serial, 1);
		fair::split(&graph, &mut parallel, 4);
		let firsts = |g: &fair::Groups| -> Vec<Option<usize>> {
			g.iter()
				.map(|group| group.map(|_| g.iter().position(|other| other == group).unwrap()))
				.collect()
		};
		assert_eq!(firsts(&parallel), firsts(&serial));
	}
}

#[test]
fn packed_extend_buf_matches_push_across_widths_and_alignments() {
	let mut next = random(0x6a09_e667_f3bc_c908);
	// Exhaustive bit alignment test for every power-of-two width.
	for width in [0u32, 1, 2, 4, 8, 16, 32] {
		let max_val = if width == 0 {
			7
		} else {
			u32::MAX >> (32 - width)
		};
		for prefix_len in [0usize, 1, 2, 3, 7, 15, 16, 31, 32, 63, 64, 65] {
			let mut expected = Vec::new();
			let mut packed = Packed::new();
			for _ in 0..prefix_len {
				let v = if width == 0 {
					max_val
				} else {
					next(u64::from(max_val) + 1) as u32
				};
				expected.push(v);
				packed.push(v);
			}
			for chunk_len in [0usize, 1, 2, 3, 7, 15, 16, 31, 32, 63, 64, 65, 130] {
				let mut buf = store::PackedBuf::default();
				buf.reset(packed.width());
				for _ in 0..chunk_len {
					let v = if width == 0 {
						max_val
					} else {
						next(u64::from(max_val) + 1) as u32
					};
					expected.push(v);
					buf.push(v);
				}
				packed.extend_buf(&buf);
			}
			for (i, &v) in expected.iter().enumerate() {
				assert_eq!(packed.get(i), v, "width={width} prefix={prefix_len} at={i}");
			}
		}
	}
	// Mixed-width widening, uniform-to-packed, and packed-to-narrower transitions.
	let mut expected = Vec::new();
	let mut packed = Packed::new();
	let chunks: &[(&[u32], u32)] = &[
		(&[5; 70], 0),
		(&[5; 13], 0),
		(&[9; 65], 0),
		(&[0, 1, 0, 1, 1], 0),
		(&[0, 3, 2, 1, 3, 0, 2], 4),
		(&[0x1234, 0x5678, 0, 1], 0),
		(&[7; 129], 16),
		(&[u32::MAX, 0, u32::MAX - 1], 0),
		(&[1, 0, 1], 1),
	];
	for &(values, hint) in chunks {
		let mut buf = store::PackedBuf::default();
		buf.reset(hint);
		for &v in values {
			expected.push(v);
			buf.push(v);
		}
		packed.extend_buf(&buf);
	}
	for (i, &v) in expected.iter().enumerate() {
		assert_eq!(packed.get(i), v, "mixed at={i}");
	}
}

#[cfg(target_pointer_width = "64")]
#[test]
fn offsets_extend_relative_handles_u32_overflow() {
	let mut offsets = Offsets::new();
	offsets.extend_relative(0, &[0, 3, 7]);
	assert!(matches!(offsets, Offsets::Short(_)));
	let near = u32::MAX as usize - 2;
	offsets.extend_relative(near, &[0, 1, 2, 3, 10]);
	assert!(matches!(offsets, Offsets::Long(_)));
	let expected = [0, 3, 7, near, near + 1, near + 2, near + 3, near + 10];
	assert_eq!(offsets.len(), expected.len());
	for (i, &v) in expected.iter().enumerate() {
		assert_eq!(offsets.get(i), v);
	}
}

#[test]
fn parallel_reverse_and_wedged_match_serial() {
	let mut next = random(0xbb67_ae85_84ca_a73b);
	for _ in 0..if cfg!(miri) { 4 } else { 150 } {
		let n = 2 + next(96) as usize;
		let mut graph = StateGraph::new(1);
		for s in 0..n {
			graph.state();
			graph.marks[0].push(next(4) as u32);
			for _ in 0..next(4) {
				let to = next(n as u64) as u32;
				if to != s as u32 {
					graph.edge(to, &[]);
				}
			}
		}
		graph.end();
		let rev_serial = recover::Reverse::new(&graph, 1);
		let rev_parallel = recover::Reverse::new(&graph, 4);
		for s in graph.states() {
			let mut a = recover::Reverse::into(&rev_serial, s).to_vec();
			let mut b = recover::Reverse::into(&rev_parallel, s).to_vec();
			a.sort_unstable();
			b.sort_unstable();
			assert_eq!(a, b, "reverse edges for state {s}");
		}
		for bound in [None, Some(0), Some(1), Some(2), Some(5)] {
			let s_res = recover::wedged(&graph, 0, bound, 1, || &rev_serial);
			let p_res = recover::wedged(&graph, 0, bound, 4, || &rev_parallel);
			assert_eq!(p_res, s_res, "wedged mismatch for bound={bound:?}");
		}
	}
}
