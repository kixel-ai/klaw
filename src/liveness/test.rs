use std::rc::Rc;

use super::*;
use crate::tests::{Colliding, violation};
use crate::{Disabled, Machine, checker};

/// A fair class of [`Walk`] steps, carrying its strength.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Promise {
	Weak(u8),
	Strong(u8),
}

type WalkStep = (u8, u8, Option<Promise>);

/// A directed graph whose events are its steps, each with the promise it carries.
struct Spec {
	nodes: u8,
	steps: Vec<WalkStep>,
}

/// A walk along a [`Spec`]; only the node is the state.
#[derive(Clone)]
struct Walk {
	at: u8,
	spec: Rc<Spec>,
}

impl fmt::Debug for Walk {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		write!(f, "{}", self.at)
	}
}

impl PartialEq for Walk {
	fn eq(&self, other: &Self) -> bool {
		self.at == other.at
	}
}

impl Eq for Walk {}

impl Hash for Walk {
	fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
		self.at.hash(state);
	}
}

impl Machine for Walk {
	/// The step's index in the spec.
	type Event = usize;
	type Output = usize;

	fn step(&mut self, step: usize, out: &mut Vec<usize>) -> Result<(), Disabled> {
		let (from, to, _) = self.spec.steps[step];
		if from != self.at {
			return Err(Disabled);
		}
		self.at = to;
		out.push(step);
		Ok(())
	}
}

impl Explore for Walk {
	fn events(&self, out: &mut Vec<usize>) {
		out.extend(0..self.spec.steps.len());
	}

	fn quiet(&self) -> Result<(), &'static str> {
		Ok(())
	}
}

impl Fair for Walk {
	type Class = Promise;

	fn fairness(&self, step: &usize) -> Option<Promise> {
		self.spec.steps[*step].2.clone()
	}

	fn strong(class: &Promise) -> bool {
		matches!(class, Promise::Strong(_))
	}
}

impl Fair for Colliding {
	type Class = ();

	fn fairness(&self, _: &u8) -> Option<()> {
		Some(())
	}

	fn strong((): &()) -> bool {
		false
	}
}

fn walk(nodes: u8, steps: &[WalkStep]) -> Walk {
	Walk {
		at: 0,
		spec: Rc::new(Spec {
			nodes,
			steps: steps.to_vec(),
		}),
	}
}

/// Whether `bit` is in the set `mask`.
fn has(mask: u64, bit: u8) -> bool {
	mask >> bit & 1 == 1
}

/// A property over node sets: the nodes each predicate holds at, or for `StepsSettle` the
/// steps `from * 8 + to` it fails on.
#[derive(Clone, Copy, Debug)]
enum Prop {
	Eventually(u64),
	Settles(u64),
	LeadsTo(u64, u64),
	StepsSettle(u64),
}

impl Prop {
	fn property(self) -> Property<Walk> {
		match self {
			Prop::Eventually(p) => Property::eventually("prop", move |w: &Walk| has(p, w.at)),
			Prop::Settles(p) => Property::settles("prop", move |w: &Walk| has(p, w.at)),
			Prop::LeadsTo(p, q) => {
				Property::leads_to("prop", move |w: &Walk| has(p, w.at), move |w: &Walk| has(q, w.at))
			}
			Prop::StepsSettle(bad) => {
				Property::steps_settle("prop", move |a: &Walk, b: &Walk| !has(bad, a.at * 8 + b.at))
			}
		}
	}
}

/// The steps that change the node; the rest stutter.
fn moves(spec: &Spec) -> impl Iterator<Item = &WalkStep> {
	spec.steps.iter().filter(|(from, to, _)| from != to)
}

/// The nodes reachable from `from` through nodes in `within`, with their distances.
fn distances(spec: &Spec, from: u8, within: u64) -> Vec<Option<usize>> {
	let mut dist = vec![None; spec.nodes as usize];
	if !has(within, from) {
		return dist;
	}
	dist[from as usize] = Some(0);
	let mut queue = VecDeque::from([from]);
	while let Some(u) = queue.pop_front() {
		for &(a, b, _) in moves(spec) {
			if a == u && has(within, b) && dist[b as usize].is_none() {
				dist[b as usize] = Some(dist[u as usize].expect("queued") + 1);
				queue.push_back(b);
			}
		}
	}
	dist
}

/// Whether `class` is owed a step by a behavior visiting `nodes` infinitely often.
fn owed(spec: &Spec, class: &Promise, nodes: &[u8]) -> bool {
	let mut enabled = nodes
		.iter()
		.map(|&s| moves(spec).any(|(a, _, c)| *a == s && c.as_ref() == Some(class)));
	match class {
		Promise::Weak(_) => enabled.all(|e| e),
		Promise::Strong(_) => enabled.any(|e| e),
	}
}

/// The shortest stem of a lasso breaking `prop`, by trying every set of nodes a behavior
/// could visit forever, taking every step among them, or `None` if every fair behavior
/// keeps it.
fn oracle(spec: &Spec, prop: Prop) -> Option<usize> {
	let all = (1u64 << spec.nodes) - 1;
	let (region, starts): (u64, Vec<(u8, usize)>) = match prop {
		Prop::Eventually(p) => (all & !p, vec![(0, 0)]),
		Prop::Settles(_) | Prop::StepsSettle(_) => (all, vec![(0, 0)]),
		Prop::LeadsTo(p, q) => {
			let depth = distances(spec, 0, all);
			let starts = (0..spec.nodes)
				.filter(|&s| has(p, s) && !has(q, s))
				.filter_map(|s| depth[s as usize].map(|d| (s, d)))
				.collect();
			(all & !q, starts)
		}
	};
	let mut best: Option<usize> = None;
	for set in 1..=all {
		if set & !region != 0 {
			continue;
		}
		let nodes: Vec<u8> = (0..spec.nodes).filter(|&s| has(set, s)).collect();
		let inside = |&&(a, b, _): &&WalkStep| has(set, a) && has(set, b);
		let fair = moves(spec).filter_map(|(_, _, c)| c.as_ref()).all(|class| {
			!owed(spec, class, &nodes) || moves(spec).filter(inside).any(|(_, _, c)| c.as_ref() == Some(class))
		});
		let connected = nodes.iter().all(|&s| {
			let dist = distances(spec, s, set);
			nodes.iter().all(|&t| dist[t as usize].is_some())
		});
		let breaks = match prop {
			Prop::Eventually(_) | Prop::LeadsTo(..) => true,
			Prop::Settles(p) => set & !p != 0,
			Prop::StepsSettle(bad) => moves(spec).filter(inside).any(|&(a, b, _)| has(bad, a * 8 + b)),
		};
		if !fair || !connected || !breaks {
			continue;
		}
		let mut stems: Vec<usize> = starts
			.iter()
			.filter_map(|&(start, depth)| {
				let dist = distances(spec, start, region);
				nodes.iter().filter_map(|&s| dist[s as usize]).min().map(|d| depth + d)
			})
			.collect();
		// A trigger the behavior keeps visiting is never answered, however it got there.
		if let Prop::LeadsTo(p, _) = prop
			&& set & p != 0
		{
			let depth = distances(spec, 0, all);
			stems.extend(nodes.iter().filter_map(|&s| depth[s as usize]));
		}
		best = stems.into_iter().chain(best).min();
	}
	best
}

/// Check a lasso against the machine alone: it replays, its cycle closes, its cycle is
/// fair, and it breaks `prop`.
fn validate(init: &Walk, prop: Prop, violation: &Violation<Walk>) {
	let spec = &init.spec;
	let cycle = violation.cycle.as_ref().expect("a lasso");
	let mut at = init.clone();
	assert_eq!(violation.trace.init, at);
	let mut path = vec![at.at];
	for &event in violation.trace.events.iter().chain(cycle) {
		at.step(event, &mut Vec::new()).expect("replays");
		path.push(at.at);
	}
	let stem = violation.trace.events.len();
	assert_eq!(at.at, path[stem], "the cycle closes");

	let looped = &path[stem..];
	let taken: Vec<&WalkStep> = cycle
		.iter()
		.map(|&event| &spec.steps[event])
		.filter(|(a, b, _)| a != b)
		.collect();
	for class in moves(spec).filter_map(|(_, _, c)| c.as_ref()) {
		let starved = owed(spec, class, looped) && !taken.iter().any(|(_, _, c)| c.as_ref() == Some(class));
		assert!(!starved, "{class:?} starved");
	}

	match prop {
		Prop::Eventually(p) => assert!(path.iter().all(|&s| !has(p, s))),
		Prop::Settles(p) => assert!(looped.iter().any(|&s| !has(p, s))),
		Prop::LeadsTo(p, q) => {
			assert!(looped.iter().all(|&s| !has(q, s)));
			let answered = path.iter().rposition(|&s| has(q, s)).map_or(0, |i| i + 1);
			assert!(path[answered..].iter().any(|&s| has(p, s)), "a trigger left unanswered");
		}
		Prop::StepsSettle(bad) => assert!(taken.iter().any(|(a, b, _)| has(bad, a * 8 + b))),
	}
}

/// Check `prop` on `init` with both fingerprint and exact matching, which must agree,
/// validating any lasso, and return its stem and cycle as nodes.
fn run(init: &Walk, prop: Prop) -> Option<(Vec<u8>, Vec<u8>)> {
	let fingerprint = lasso(checker(init.clone()), init, prop);
	let exact = lasso(checker(init.clone()).exact(), init, prop);
	assert_eq!(exact, fingerprint, "exact matching disagrees on {prop:?}");
	fingerprint
}

fn lasso(checker: Checker<Walk>, init: &Walk, prop: Prop) -> Option<(Vec<u8>, Vec<u8>)> {
	let result = checker.live(&[prop.property()]);
	if result.is_ok() {
		return None;
	}
	let violation = violation(result);
	validate(init, prop, &violation);
	// The stem's states, then the cycle's, as one replay through both reaches them.
	let mut nodes: Vec<u8> = violation.replay().steps().iter().map(|step| step.state.at).collect();
	let cycle = nodes.split_off(violation.trace.events.len());
	Some((nodes, cycle))
}

const W: Option<Promise> = Some(Promise::Weak(0));
const S: Option<Promise> = Some(Promise::Strong(0));

#[test]
fn weak_fairness_forbids_stopping() {
	let at_one = Prop::Eventually(0b10);
	// Unpromised, the walk may stop at 0 forever.
	assert_eq!(run(&walk(2, &[(0, 1, None)]), at_one), Some((vec![], vec![])));
	assert_eq!(run(&walk(2, &[(0, 1, W)]), at_one), None);
}

#[test]
fn strong_fairness_outlasts_flapping_where_weak_starves() {
	// 0 and 1 flap; only 1 may step to 2, so the step is enabled every other state.
	let flap = |fair| walk(3, &[(0, 1, Some(Promise::Weak(1))), (1, 0, None), (1, 2, fair)]);
	let at_two = Prop::Eventually(0b100);
	assert_eq!(run(&flap(W), at_two), Some((vec![], vec![1, 0])));
	assert_eq!(run(&flap(S), at_two), None);
}

#[test]
fn strong_fairness_keeps_the_subcycle_that_never_enables_it() {
	// 1 enables the strongly fair exit to 2; 0 and 3 cycle on a weakly fair class without
	// ever enabling it, so that livelock survives once 1 is pruned.
	let init = walk(
		4,
		&[
			(0, 1, None),
			(1, 0, None),
			(1, 2, S),
			(0, 3, Some(Promise::Weak(1))),
			(3, 0, Some(Promise::Weak(1))),
		],
	);
	assert_eq!(run(&init, Prop::Eventually(0b100)), Some((vec![], vec![3, 0])));
}

#[test]
fn reports_a_flapping_choice_that_never_settles() {
	// A relay fed through 0 or 2 keeps switching, unfed at 1 and 3, as WarmSettle's
	// `Pick` livelock does; both steps are the system's own, so weakly fair.
	let react = Some(Promise::Weak(0));
	let deliver = Some(Promise::Weak(1));
	let flap = walk(
		4,
		&[
			(0, 1, react.clone()),
			(1, 2, deliver.clone()),
			(2, 3, react),
			(3, 0, deliver),
		],
	);
	let fed = Prop::Settles(0b0101);
	assert_eq!(run(&flap, fed), Some((vec![], vec![1, 2, 3, 0])));
	// Each switch changes the route, so the routes never settle either.
	let switch = Prop::StepsSettle(1 << 1 | 1 << (2 * 8 + 3));
	assert_eq!(run(&flap, switch), Some((vec![], vec![1, 2, 3, 0])));

	// Once fed through 2 the relay stays.
	let settled = walk(4, &[(0, 1, Some(Promise::Weak(0))), (1, 2, Some(Promise::Weak(1)))]);
	assert_eq!(run(&settled, fed), None);
	assert_eq!(run(&settled, switch), None);
}

#[test]
fn leads_to_reports_a_shortest_stem_to_the_trigger() {
	// 1 and 3 trigger, and 2 answers.
	let answered = walk(4, &[(0, 1, W), (1, 2, Some(Promise::Weak(1))), (2, 3, W), (3, 2, W)]);
	assert_eq!(run(&answered, Prop::LeadsTo(0b1010, 0b100)), None);
	// An unpromised step to the dead end 3 leaves 1 unanswered; stopping at 1 is unfair.
	let detour = walk(4, &[(0, 1, W), (1, 2, Some(Promise::Weak(1))), (1, 3, None)]);
	assert_eq!(run(&detour, Prop::LeadsTo(0b10, 0b100)), Some((vec![1, 3], vec![])));
	// `[]<>Q`, no livelock away from 2: the answer keeps coming back, unless the walk
	// may stop at 3.
	assert_eq!(run(&answered, Prop::LeadsTo(0b1111, 0b100)), None);
	assert_eq!(run(&detour, Prop::LeadsTo(0b1111, 0b100)), Some((vec![1, 3], vec![])));
}

#[test]
fn leads_to_finds_a_trigger_inside_the_cycle() {
	// Repeating the ring from 0 visits the trigger 1 forever, unanswered, with no stem;
	// reaching 1 first takes a step.
	let ring = walk(2, &[(0, 1, W), (1, 0, W)]);
	assert_eq!(run(&ring, Prop::LeadsTo(0b10, 0)), Some((vec![], vec![1, 0])));
	// Two steps reach either the dead end 2 through the trigger 1, or the ring of 4 and the
	// trigger 5; on a tie the stem passes the trigger, so the cycle needs nothing more.
	let fork = walk(6, &[(0, 1, W), (1, 2, W), (0, 3, W), (3, 4, W), (4, 5, W), (5, 4, W)]);
	assert_eq!(run(&fork, Prop::LeadsTo(0b100010, 0)), Some((vec![1, 2], vec![])));
}

#[test]
fn checks_rules_before_properties() {
	#[derive(Clone, Debug, PartialEq, Eq, Hash)]
	struct Capped(u8);

	impl Machine for Capped {
		type Event = ();
		type Output = ();

		fn step(&mut self, (): (), _: &mut Vec<()>) -> Result<(), Disabled> {
			self.0 += 1;
			Ok(())
		}

		fn invariant(&self) -> Result<(), &'static str> {
			if self.0 > 2 { Err("cap") } else { Ok(()) }
		}
	}

	impl Explore for Capped {
		fn events(&self, out: &mut Vec<()>) {
			out.push(());
		}
	}

	impl Fair for Capped {
		type Class = ();

		fn fairness(&self, (): &()) -> Option<()> {
			None
		}

		fn strong((): &()) -> bool {
			false
		}
	}

	// The predicates assume the invariant, as a property may, so they never see 3.
	let within = |c: &Capped| {
		assert!(c.0 <= 2, "saw a state breaking the invariant");
		false
	};
	let properties = [
		Property::eventually("never", within),
		Property::steps_settle("still", move |a, b| within(a) || within(b)),
	];
	let violation = violation(checker(Capped(0)).live(&properties));
	assert_eq!(violation.rule, "cap");
	assert!(violation.cycle.is_none());
}

#[test]
fn exact_matching_finds_a_cycle_through_a_hash_collision() {
	let init = Colliding { at: 0, exit: false };
	let at_one = [Property::eventually("AtOne", |c: &Colliding| c.at == 1)];
	let violation = violation(checker(init.clone()).exact().live(&at_one));
	assert_eq!(violation.rule, "AtOne");
	assert!(violation.trace.events.is_empty());
	let states = violation
		.replay()
		.steps()
		.iter()
		.map(|step| step.state.at)
		.collect::<Vec<_>>();
	assert_eq!(states, [2, 0]);

	// A fingerprint merges 2 into 1, so the cycle through 2 goes unseen.
	let stats = checker(init).live(&at_one).unwrap();
	assert_eq!(stats.distinct, 2);
}

#[test]
fn live_stops_at_a_bound() {
	let ring = walk(3, &[(0, 1, W), (1, 2, W), (2, 0, W)]);
	let Err(Error::Exceeded(exceeded)) = checker(ring).max_states(2).live(&[Prop::Eventually(0b100).property()]) else {
		panic!("expected the bound exceeded");
	};
	assert_eq!(exceeded.bound, crate::Bound::States(2));
	assert_eq!(exceeded.trace.events.len(), 2);
	// Nodes 0 and 1, each offered all three steps and taking its own alone.
	assert_eq!((exceeded.stats.refused, &exceeded.levels[..]), (2 * 2, &[1, 1][..]));
}

/// Random graphs of up to six nodes, every property kind, against [`oracle`].
#[test]
fn matches_brute_force_on_random_graphs() {
	let mut seed = 0x9e37_79b9_7f4a_7c15u64;
	let mut next = move |bound: u64| {
		seed ^= seed << 13;
		seed ^= seed >> 7;
		seed ^= seed << 17;
		seed % bound
	};
	let mut broken = 0;
	let cases = 10_000;
	for _ in 0..cases {
		let nodes = 1 + next(6) as u8;
		let steps: Vec<WalkStep> = (0..next(11))
			.map(|_| {
				let class = match next(5) {
					0 | 1 => None,
					2 => Some(Promise::Weak(next(2) as u8)),
					3 => Some(Promise::Strong(next(2) as u8)),
					_ => Some(Promise::Weak(9)),
				};
				(next(u64::from(nodes)) as u8, next(u64::from(nodes)) as u8, class)
			})
			.collect();
		let init = walk(nodes, &steps);
		let prop = match next(4) {
			0 => Prop::Eventually(next(1 << nodes)),
			1 => Prop::Settles(next(1 << nodes)),
			2 => Prop::LeadsTo(next(1 << nodes), next(1 << nodes)),
			_ => Prop::StepsSettle(next(1 << 48)),
		};
		let expected = oracle(&init.spec, prop);
		let got = run(&init, prop).map(|(stem, _)| stem.len());
		assert_eq!(got, expected, "{prop:?} on {steps:?}");
		broken += usize::from(got.is_some());
	}
	// Both outcomes are well represented.
	assert!(
		(cases / 4..cases * 3 / 4).contains(&broken),
		"{broken} of {cases} broken"
	);
}

/// `search` admits indices up to `u32::MAX`, so a graph may hold 2^32 states; every one must
/// be enumerated, and one more is a broken graph rather than a wrapped, empty range.
#[cfg(target_pointer_width = "64")]
#[test]
fn enumerates_every_index_at_the_limit() {
	let limit = 1usize << 32;
	let mut all = states(limit);
	assert_eq!(all.len(), limit);
	assert_eq!(all.next(), Some(0));
	assert_eq!(all.next_back(), Some(u32::MAX));
	assert!(std::panic::catch_unwind(|| states(limit + 1).next_back()).is_err());
}

/// Tarjan's counter reaches 2^32 after opening the last state of a full run, and stops
/// explicitly rather than reusing an index after that.
#[cfg(target_pointer_width = "64")]
#[test]
fn tarjan_indexes_up_to_the_limit() {
	let properties = [];
	let mut graph = Graph::<Walk, Exact>::new(&properties);
	graph.offsets = vec![0, 0, 0];
	let mut tarjan = Tarjan::new(2);
	tarjan.counter = u32::MAX as usize;
	tarjan.open(0, &graph);
	assert_eq!(tarjan.index[0], Some(u32::MAX));
	assert!(std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| tarjan.open(1, &graph))).is_err());
}

/// Groups, which may outnumber states, and edges stay as compact as a `u32` index.
#[test]
fn compact() {
	assert_eq!(size_of::<Option<Group>>(), 8);
	assert_eq!(size_of::<Edge>(), 8);
}

#[test]
fn coverage_uses_the_live_graph_after_checking_properties() {
	let ring = || checker(walk(3, &[(0, 1, W), (1, 2, W), (2, 0, W)])).cover("two", |s, _| s.at == 2);
	let reached = Prop::Eventually(0b100).property();
	let report = ring().exact().live(&[reached]).unwrap();
	assert_eq!(report.witness("two").unwrap().events, [0, 1]);
	assert_eq!((report.stats.generated, report.stats.refused), (3, 3 * 3 - 3));
	let missing = || ring().cover("never", |_, _| false);
	assert!(matches!(
		missing().live(&[Prop::Eventually(0).property()]),
		Err(Error::Violation(_))
	));
	assert!(matches!(missing().max_states(1).live(&[]), Err(Error::Exceeded(_))));
	let Err(Error::Uncovered(e)) = missing().live(&[]) else {
		panic!()
	};
	assert_eq!(e.reached[0].path.events, [0, 1]);
	assert!(e.to_string().contains("never"));
	assert!(e.to_string().contains("distinct: 3"));
}
