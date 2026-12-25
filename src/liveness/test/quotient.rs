//! Searches matching by a quotient key against the unreduced graph's brute force.

use super::deadline::Deadline;
use super::past::Rule;
use super::recover::Reach;
use super::*;
use crate::tests::{SHARDS, shards};
use crate::{Graph, Quotient, Report, Stats};

/// A walk whose nodes are copies of a smaller graph's, `key` mapping each to the one it copies.
struct Copies {
	init: Walk,
	key: [u8; 8],
	prop: Prop,
}

/// Which node each copy copies, `copies[u]` of each `u`.
fn keys(copies: &[u8]) -> [u8; 8] {
	let mut key = [0; 8];
	let nodes = (0..).zip(copies).flat_map(|(u, &n)| (0..n).map(move |_| u));
	for (slot, u) in key.iter_mut().zip(nodes) {
		*slot = u;
	}
	key
}

/// The mask over copies whose nodes are in `mask`.
fn spread(mask: u64, nodes: u8, key: &[u8; 8]) -> u64 {
	(0..nodes)
		.filter(|&s| has(mask, key[s as usize]))
		.fold(0, |set, s| set | 1 << s)
}

fn promises(next: &mut impl FnMut(u64) -> u64) -> Promises {
	Promises::random(next, |next| match next(3) {
		0 => Promise::Weak(next(2) as u16),
		1 => Promise::Strong(2 + next(2) as u16),
		_ => Promise::Weak(9),
	})
}

/// A step of the smaller graph, whose copies lead from copy `i` to copy `i + shift`, and whether
/// the step predicate fails on them.
type Edge = (u8, u8, u8, Promises, bool);

/// `copies` copies of each of `nodes` nodes, every one alike: renumbering the copies by any shift
/// maps the graph to itself. So each copy has a fair cycle through it where any has, and the
/// quotient's stems are as long as the graph's.
fn lift(nodes: u8, copies: u8, edges: &[Edge], prop: Prop) -> Copies {
	let key = keys(&vec![copies; nodes as usize]);
	let total = nodes * copies;
	let mut steps = Vec::new();
	let mut bad = 0;
	for &(u, v, shift, class, fails) in edges {
		for i in 0..copies {
			let (from, to) = (u * copies + i, v * copies + (i + shift) % copies);
			steps.push((from, to, class));
			bad |= u64::from(fails) << (from * 8 + to);
		}
	}
	let prop = match prop {
		Prop::Eventually(p) => Prop::Eventually(spread(p, total, &key)),
		Prop::Settles(p) => Prop::Settles(spread(p, total, &key)),
		Prop::LeadsTo(p, q) => Prop::LeadsTo(spread(p, total, &key), spread(q, total, &key)),
		Prop::StepsSettle(_) => Prop::StepsSettle(bad),
	};
	Copies {
		init: walk(total, &steps),
		key,
		prop,
	}
}

fn edges(next: &mut impl FnMut(u64) -> u64, nodes: u8, copies: u8) -> Vec<Edge> {
	(0..next(8))
		.map(|_| {
			(
				next(u64::from(nodes)) as u8,
				next(u64::from(nodes)) as u8,
				next(u64::from(copies)) as u8,
				promises(next),
				next(3) == 0,
			)
		})
		.collect()
}

/// The key a step leads to, the classes it takes, and whether the step predicate fails on it.
type Shape = (u8, Vec<(u16, bool)>, bool);

impl Copies {
	fn checker(&self) -> Checker<'static, Walk, crate::Full, Quotient<impl Fn(&Walk) -> u8 + use<>>> {
		let key = self.key;
		checker(self.init.clone()).quotient(move |w: &Walk| key[w.at as usize])
	}

	fn live<'a>(
		&self,
		checker: Checker<'a, Walk, crate::Full, Quotient<impl Fn(&Walk) -> u8 + 'a>>,
	) -> Result<Report<'a, Walk>, Error<Trace<Walk>>> {
		checker.live(&[self.prop.property()])
	}

	fn key(&self, node: u8) -> u8 {
		self.key[node as usize]
	}

	/// What a quotient must preserve of a step, or `None` of a stutter.
	fn shape(&self, &(from, to, promises): &WalkStep) -> Option<Shape> {
		let bad = matches!(self.prop, Prop::StepsSettle(bad) if has(bad, from * 8 + to));
		(from != to).then(|| (self.key(to), promises.classes(), bad))
	}

	/// Repeat the cycle, by the steps each lap that match the first's, until it returns to a
	/// state it began a lap in, then check that lasso against the machine alone.
	fn validate(&self, mut violation: Violation<Trace<Walk>>) {
		let steps = &self.init.spec.steps;
		let Counterexample::Lasso { stem, cycle } = &mut violation.path else {
			panic!("a lasso");
		};
		let lap = std::mem::take(&mut cycle.events);
		let mut at = 0;
		for &event in &stem.events {
			assert_eq!(steps[event].0, at, "the stem replays");
			at = steps[event].1;
		}
		let shapes: Vec<_> = lap.iter().map(|&event| self.shape(&steps[event])).collect();
		assert!(shapes.iter().all(Option::is_some), "a stutter in a cycle");
		let mut starts = vec![at];
		let mut events = lap;
		let mut laps = Vec::new();
		let first = loop {
			for &event in &events {
				assert_eq!(steps[event].0, at, "the cycle replays");
				at = steps[event].1;
			}
			assert_eq!(self.key(at), self.key(starts[0]), "the cycle returns to its key");
			laps.push(events);
			if let Some(first) = starts.iter().position(|&s| s == at) {
				break first;
			}
			starts.push(at);
			let mut from = at;
			events = shapes
				.iter()
				.map(|shape| {
					let event = steps
						.iter()
						.position(|step| step.0 == from && self.shape(step) == *shape)
						.expect("a state sharing the key takes the same step");
					from = steps[event].1;
					event
				})
				.collect();
		};
		cycle.events = laps.split_off(first).concat();
		cycle.init.at = at;
		stem.events.extend(laps.concat());
		validate(&self.init, self.prop, &violation);
	}

	/// The stem's length, if the property breaks, which each way to match states agrees on, and
	/// whether the cycle steps within a key.
	fn run(&self) -> Option<(usize, bool)> {
		let context = || format!("{:?} on {:?} by {:?}", self.prop, self.init.spec.steps, self.key);
		let mut found = Vec::new();
		for checker in [
			self.checker(),
			self.checker().fingerprint(),
			self.checker().audit(),
			self.checker().fingerprint().audit(),
		] {
			let result = self.live(checker);
			if result.is_ok() {
				found.push(None);
				continue;
			}
			let violation = violation(result);
			let steps = &self.init.spec.steps;
			let within = violation.cycle().expect("a lasso").iter().any(|&event| {
				let (from, to, _) = steps[event];
				self.key(from) == self.key(to)
			});
			found.push(Some((violation.trace().events.len(), within)));
			self.validate(violation);
		}
		assert!(found.iter().all(|got| *got == found[0]), "{found:?}: {}", context());
		found[0]
	}
}

#[test]
fn a_fair_step_within_a_key_is_no_stutter() {
	// 0 and 1 share a key, stepping to each other and each on to 2.
	let pair = |inner, outer, prop| Copies {
		init: walk(3, &[(0, 1, inner), (1, 0, inner), (0, 2, outer), (1, 2, outer)]),
		key: [0, 0, 1, 0, 0, 0, 0, 0],
		prop,
	};
	let at_two = Prop::Eventually(0b100);
	// Flapping takes the class forever, so the step out is never owed.
	assert_eq!(pair(W, W, at_two).run(), Some((0, true)));
	assert_eq!(pair(S, S, at_two).run(), Some((0, true)));
	// Owed a class of its own, it is.
	assert_eq!(pair(W, Promise::Weak(1), at_two).run(), None);
	assert_eq!(pair(N, W, at_two).run(), None);

	// Every step between 0 and 1 breaks the predicate, though none leaves the key.
	let flap = Prop::StepsSettle(1 << 1 | 1 << 8);
	assert_eq!(pair(W, W, flap).run(), Some((0, true)));
	assert_eq!(pair(N, W, flap).run(), None);
	assert_eq!(pair(N, N, flap).run(), Some((0, true)));
}

#[test]
fn replays_the_step_that_breaks_the_predicate() {
	// Both of a state's steps within its key are unpromised, and only the second breaks it.
	let ring = Copies {
		init: walk(3, &[(0, 1, N), (0, 2, N), (1, 2, N), (1, 0, N), (2, 0, N), (2, 1, N)]),
		key: [0; 8],
		prop: Prop::StepsSettle(1 << 2 | 1 << 8 | 1 << (2 * 8 + 1)),
	};
	assert_eq!(ring.run(), Some((0, true)));
}

/// Random graphs whose nodes have interchangeable copies: the quotient's verdict and stem are
/// those brute force finds in the whole graph.
#[test]
fn matches_brute_force_on_random_lifts() {
	let mut next = random(0x510e_527f_ade6_82d1);
	let (mut broken, mut inner) = (0, 0);
	let cases = 6_000;
	for _ in 0..cases {
		let (nodes, copies) = [(1, 2), (1, 3), (1, 6), (2, 2), (2, 3), (3, 2)][next(6) as usize];
		let edges = edges(&mut next, nodes, copies);
		let prop = Prop::random(&mut next, nodes);
		let lifted = lift(nodes, copies, &edges, prop);
		let got = lifted.run();
		let expected = oracle(&lifted.init.spec, lifted.prop);
		assert_eq!(got.map(|(stem, _)| stem), expected, "{prop:?} on {edges:?}");
		broken += usize::from(got.is_some());
		inner += usize::from(got.is_some_and(|(_, within)| within));
	}
	assert!(
		(cases / 4..cases * 3 / 4).contains(&broken),
		"{broken} of {cases} broken"
	);
	assert!(inner >= cases / 20, "{inner} of {cases} cycle within a key");
}

/// Random graphs whose nodes have copies stepping to any copies of the same nodes, then often
/// one change: the audit accepts exactly the keys whose states behave alike, and with those the
/// quotient's verdict is what brute force finds in the whole graph. Its stem may be shorter, as
/// it reaches the key of a fair cycle, which the behavior may enter by another state.
#[test]
fn audits_accept_exactly_the_sound_quotients() {
	let mut next = random(0x9b05_688c_2b3e_6c1f);
	let (mut rejected, mut broken, mut shorter) = (0, 0, 0);
	let cases = 6_000;
	for _ in 0..cases {
		let nodes = 1 + next(3) as u8;
		let copies: Vec<u8> = (0..nodes).map(|_| 1 + next(2) as u8).collect();
		let key = keys(&copies);
		let total: u8 = copies.iter().sum();
		let of = |u: u8| (0..total).filter(move |&s| key[s as usize] == u);
		let mut steps = Vec::new();
		let mut bad = 0;
		for (u, v, _, class, fails) in edges(&mut next, nodes, 1) {
			for from in of(u) {
				// A step within a key leads to another copy, unless there is none.
				let mut to: Vec<u8> = of(v).filter(|&to| to != from).collect();
				if to.is_empty() {
					to.push(from);
				}
				let to = to[next(to.len() as u64) as usize];
				steps.push((from, to, class));
				bad |= u64::from(fails) << (from * 8 + to);
			}
		}
		let mut prop = match Prop::random(&mut next, nodes) {
			Prop::Eventually(p) => Prop::Eventually(spread(p, total, &key)),
			Prop::Settles(p) => Prop::Settles(spread(p, total, &key)),
			Prop::LeadsTo(p, q) => Prop::LeadsTo(spread(p, total, &key), spread(q, total, &key)),
			Prop::StepsSettle(_) => Prop::StepsSettle(bad),
		};
		let node = |next: &mut dyn FnMut(u64) -> u64| next(u64::from(total)) as u8;
		if !steps.is_empty() {
			let step = next(steps.len() as u64) as usize;
			match next(8) {
				0 => steps[step].1 = node(&mut next),
				1 => steps[step].2 = promises(&mut next),
				2 => drop(steps.remove(step)),
				3 => {
					let flip = 1 << node(&mut next);
					prop = match prop {
						Prop::Eventually(p) => Prop::Eventually(p ^ flip),
						Prop::Settles(p) => Prop::Settles(p ^ flip),
						Prop::LeadsTo(p, q) => Prop::LeadsTo(p, q ^ flip),
						Prop::StepsSettle(bad) => Prop::StepsSettle(bad ^ 1 << (steps[step].0 * 8 + steps[step].1)),
					};
				}
				_ => {}
			}
		}
		let copied = Copies {
			init: walk(total, &steps),
			key,
			prop,
		};

		let behavior = |s: u8| {
			let out = || steps.iter().filter(move |step| step.0 == s);
			let shapes: std::collections::HashSet<_> = out().filter_map(|step| copied.shape(step)).collect();
			let marks = prop.property().mark(&Walk {
				at: s,
				..copied.init.clone()
			});
			(shapes, marks, out().next().is_none())
		};
		let reached = distances(&copied.init.spec, 0, u64::MAX);
		let reached: Vec<u8> = (0..total).filter(|&s| reached[s as usize].is_some()).collect();
		let sound = reached.iter().all(|&a| {
			reached
				.iter()
				.all(|&b| copied.key(a) != copied.key(b) || behavior(a) == behavior(b))
		});

		let context = || format!("{prop:?} on {steps:?} by {key:?}");
		if !sound {
			let audited = std::panic::AssertUnwindSafe(|| drop(copied.live(copied.checker().audit())));
			let panic = std::panic::catch_unwind(audited).expect_err(&context());
			let message = panic.downcast_ref::<String>().expect("a message");
			assert!(message.contains("quotient key"), "{message}: {}", context());
			rejected += 1;
			continue;
		}
		let got = copied.run().map(|(stem, _)| stem);
		let expected = oracle(&copied.init.spec, prop);
		assert_eq!(got.is_some(), expected.is_some(), "{}", context());
		assert!(got <= expected, "{got:?} past {expected:?}: {}", context());
		broken += usize::from(got.is_some());
		shorter += usize::from(got < expected);
	}
	assert!(rejected >= cases / 20, "{rejected} of {cases} rejected");
	assert!(
		(cases / 5..cases * 3 / 4).contains(&broken),
		"{broken} of {cases} broken"
	);
	assert!(shorter < broken, "{shorter} of {broken} shorter");
}

/// A property of each kind a `live` search takes.
#[derive(Clone, Copy, Debug)]
enum Mixed {
	/// The one a [`Copies`] holds.
	Fair,
	Past(Rule),
	Deadline(Deadline),
	Recover(Reach),
}

const NAMES: [&str; 4] = ["0", "1", "2", "3"];

impl Mixed {
	/// The property as either scope takes it, unless it needs fairness.
	fn graph<F>(self, name: &'static str, nodes: u8) -> Option<Property<'static, Walk, F>> {
		match self {
			Self::Fair => None,
			Self::Past(rule) => Some(rule.property(name)),
			Self::Deadline(deadline) => Some(deadline.named(name)),
			Self::Recover(reach) => Some(reach.property(name, nodes)),
		}
	}
}

/// A random lift, with a property of each kind over it in any order.
fn mixed(next: &mut impl FnMut(u64) -> u64) -> (Copies, [Mixed; 4]) {
	let (nodes, copies) = [(1, 2), (2, 2), (2, 3), (3, 2), (4, 2)][next(5) as usize];
	let total = nodes * copies;
	let edges = edges(next, nodes, copies);
	let prop = match next(2) {
		0 => Prop::random(next, nodes),
		_ => Prop::Settles(u64::MAX),
	};
	let lifted = lift(nodes, copies, &edges, prop);
	let over = |set| spread(set, total, &lifted.key);

	let small = Deadline::random(next, nodes);
	let reach = recover::reach(next, nodes);
	let mut mixed = [
		Mixed::Fair,
		Mixed::Past(Rule::random(next, nodes).map(over)),
		Mixed::Deadline(Deadline {
			from: small.from.map(over),
			target: over(small.target),
			..small
		}),
		Mixed::Recover(Reach {
			from: over(reach.from),
			target: over(reach.target),
			..reach
		}),
	];
	for i in (1..mixed.len()).rev() {
		mixed.swap(i, next(i as u64 + 1) as usize);
	}
	(lifted, mixed)
}

/// Each of `mixed`, for a `live` search of `lifted`.
fn named(lifted: &Copies, mixed: &[Mixed; 4]) -> Vec<Property<'static, Walk>> {
	(mixed.iter().zip(NAMES))
		.map(|(kind, name)| {
			let nodes = lifted.init.spec.nodes;
			kind.graph(name, nodes).unwrap_or_else(|| lifted.prop.named(name))
		})
		.collect()
}

/// A fair, a past, a deadline and a recoverability property in one search of a random lift, in
/// any order: the first the whole graph breaks is reported, by a counterexample as short as the
/// whole graph's, which replays there.
#[test]
fn mixed_properties_match_the_whole_graph() {
	let mut next = random(0x1f83_d9ab_fb41_bd6b);
	// How often each kind is the first broken, then how often none is.
	let mut first = [0; 5];
	// How often a property after the first is the first broken.
	let mut later = 0;
	for _ in 0..4_000 {
		let (lifted, mixed) = mixed(&mut next);
		let init = &lifted.init;
		let paths = recover::all_pairs(&init.spec);
		let properties = named(&lifted, &mixed);
		let fair = oracle(&init.spec, lifted.prop);
		let expected = mixed.iter().position(|kind| match kind {
			Mixed::Fair => fair.is_some(),
			Mixed::Past(rule) => rule.shortest(&init.spec).is_some(),
			Mixed::Deadline(deadline) => deadline.counted(&init.spec).is_some(),
			Mixed::Recover(reach) => recover::nearest(&paths, reach.wedged(&paths)).is_some(),
		});
		later += usize::from(expected.is_some_and(|i| i > 0));
		first[expected.map_or(4, |i| match mixed[i] {
			Mixed::Fair => 0,
			Mixed::Past(_) => 1,
			Mixed::Deadline(_) => 2,
			Mixed::Recover(_) => 3,
		})] += 1;

		for checker in [
			lifted.checker(),
			lifted.checker().fingerprint(),
			lifted.checker().audit(),
			lifted.checker().fingerprint().audit(),
		] {
			let result = checker.live(&properties);
			let rule = result.as_ref().err().and_then(Error::rule);
			assert_eq!(rule, expected.map(|i| NAMES[i]), "{mixed:?} on {:?}", init.spec.steps);
			let Some(i) = expected else {
				assert!(result.is_ok(), "{mixed:?} on {:?}", init.spec.steps);
				continue;
			};
			match mixed[i] {
				Mixed::Fair => {
					let violation = violation(result);
					assert_eq!(Some(violation.trace().events.len()), fair);
					lifted.validate(violation);
				}
				Mixed::Past(rule) => drop(past::agrees(init, rule, result)),
				Mixed::Deadline(deadline) => {
					deadline::agrees(init, deadline, deadline.counted(&init.spec), result);
				}
				Mixed::Recover(reach) => drop(recover::agrees(init, &paths, reach.wedged(&paths), result)),
			}
		}
	}
	assert!(first.iter().all(|&n| n >= 200), "{first:?}");
	assert!(later >= 1_000, "{later}");
}

/// A verdict with each trace, cycle, and witness, and the counts every quotient fixes.
fn ended(result: Result<Report<'_, Walk>, Error<Trace<Walk>>>) -> String {
	match result {
		Ok(report) => {
			let witnesses = report.witnesses().iter().map(|witness| witness.path.events.clone());
			let Stats {
				distinct, depth, quiet, ..
			} = report.stats;
			format!("pass {distinct} {depth} {quiet} {:?}", witnesses.collect::<Vec<_>>())
		}
		Err(Error::Violation(violation)) => {
			let (events, cycle) = (&violation.trace().events, violation.cycle());
			format!("broken {} {events:?} {cycle:?}", violation.rule)
		}
		Err(Error::Uncovered(uncovered)) => format!("uncovered {uncovered:?}"),
		Err(Error::Exceeded(exceeded)) => panic!("unbounded, yet {exceeded:?}"),
	}
}

/// `live` by a quotient key, and `properties` by one and by the states alone, end on 1 to 4
/// threads as on one, which [`mixed_properties_match_the_whole_graph`] checks against brute force:
/// by the same verdict, trace, cycle, witnesses, and counts.
fn threads_end_as_one_does(shard: usize) {
	let mut next = random(0x428a_2f98_d728_ae22);
	let mut seen = std::collections::BTreeMap::<_, usize>::new();
	for round in 0..if cfg!(miri) { 2 } else { 600 } {
		let (lifted, mixed) = mixed(&mut next);
		let live = named(&lifted, &mixed);
		let graph: Vec<Property<'_, Walk, Graph>> = (mixed.iter().zip(NAMES))
			.filter_map(|(kind, name)| kind.graph(name, lifted.init.spec.nodes))
			.collect();
		let at = next(4) as u8;
		let key = lifted.key;
		let within = move |a: &Walk, _: &usize, b: &Walk| a.at != b.at && key[a.at as usize] == key[b.at as usize];
		let at = move |w: &Walk| key[w.at as usize] == at;
		macro_rules! same {
			($way:literal, $one:expr, $run:ident, $properties:expr) => {
				for fingerprint in [false, true] {
					let one = || {
						let mut one = $one;
						one.fingerprint = fingerprint;
						one
					};
					let expected = [
						ended(one().$run($properties)),
						ended(one().cover("at", at).$run($properties)),
						ended(one().cover_step("within", within).$run($properties)),
					];
					// Every shard tallies every graph, and runs only its own on several threads.
					for threads in (1..=4).filter(|_| round % SHARDS == shard) {
						let many = || crate::tests::spread(one(), threads);
						let got = [
							ended(many().$run($properties)),
							ended(many().cover("at", at).$run($properties)),
							ended(many().cover_step("within", within).$run($properties)),
						];
						let steps = &lifted.init.spec.steps;
						assert_eq!(got, expected, "{} on {threads}: {mixed:?} on {steps:?}", $way);
					}
					for end in expected {
						let kind = end.split(' ').next().expect("a kind").to_owned();
						*seen.entry(($way, kind)).or_default() += 1;
					}
				}
			};
		}
		same!("quotient live", lifted.checker(), live, &live);
		same!("quotient properties", lifted.checker(), properties, &graph);
		same!("properties", checker(lifted.init.clone()), properties, &graph);
	}
	assert!(
		cfg!(miri) || seen.len() == 9 && seen.values().all(|&n| n >= 100),
		"{seen:?}"
	);
}

shards!(threads_end_as_one_does);

#[test]
fn coverage_and_bounds_count_keys() {
	let ring = lift(
		3,
		2,
		&[
			(0, 1, 0, W.into(), false),
			(1, 2, 1, W.into(), false),
			(2, 0, 1, W.into(), false),
		],
		Prop::Eventually(4),
	);
	let live = |states| {
		ring.checker()
			.max_states(states)
			.cover("two", |w| w.at >= 4)
			.live(&[ring.prop.property()])
	};
	let report = live(3).unwrap();
	assert_eq!(report.stats.distinct, 3);
	assert_eq!(report.witness("two").unwrap().events.len(), 2);
	assert!(matches!(live(2), Err(Error::Exceeded(_))));
}
