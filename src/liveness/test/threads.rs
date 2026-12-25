//! Liveness on several threads against one, on random graphs that break rules and panic: the same
//! graph, array for array, and the same end.

use std::collections::{HashMap, HashSet};
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::sync::{Arc, Mutex};

use super::super::recall::{Digest, Share};
use super::super::threads;
use super::*;
use crate::matching::{Exact, LiveCanonical, Wide};
use crate::tests::{SHARDS, shards, spread};
use crate::{Bounds, Checker, Full, Identity, Quotient, Report};

/// A walk along a random graph, told apart by node alone.
#[derive(Clone, Debug)]
struct Maze {
	at: u32,
	/// The node it came from, which `Eq` and `Hash` skip, so it shows which step a search kept.
	from: u32,
	spec: Arc<Spec>,
}

/// Where an event leads, or `None` if refused, and the promises covering it.
type Edge = (Option<u32>, Vec<Fairness<u32>>);

#[derive(Debug)]
struct Spec {
	/// Each node's events.
	edges: Vec<Vec<Edge>>,
	/// What breaks or panics, and at which node.
	faults: Vec<(Fault, u32)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Fault {
	Invariant,
	Transition,
	Quiet,
	/// Promises a class met elsewhere the other strength.
	Strength,
	/// Promises a class both strengths by one step.
	Both,
	/// A panic in each callback.
	InInvariant,
	InEvents,
	InStep,
	InQuiet,
	InFairness,
	InMark,
	/// Of the state stepped into.
	InHolds,
	InGoal,
}

const FAULTS: [Fault; 13] = [
	Fault::Invariant,
	Fault::Transition,
	Fault::Quiet,
	Fault::Strength,
	Fault::Both,
	Fault::InInvariant,
	Fault::InEvents,
	Fault::InStep,
	Fault::InQuiet,
	Fault::InFairness,
	Fault::InMark,
	Fault::InHolds,
	Fault::InGoal,
];

impl Maze {
	fn has(&self, fault: Fault) -> bool {
		self.spec.faults.contains(&(fault, self.at))
	}

	fn panics(&self, fault: Fault) {
		if self.has(fault) {
			// Without the hook, whose message each would print.
			resume_unwind(Box::new(format!("{fault:?} {}", self.at)));
		}
	}

	fn check(&self, fault: Fault, rule: &'static str) -> Result<(), &'static str> {
		if self.has(fault) { Err(rule) } else { Ok(()) }
	}
}

impl PartialEq for Maze {
	fn eq(&self, other: &Self) -> bool {
		self.at == other.at
	}
}

impl Eq for Maze {}

impl Hash for Maze {
	fn hash<H: std::hash::Hasher>(&self, hasher: &mut H) {
		self.at.hash(hasher);
	}
}

impl Machine for Maze {
	type Event = usize;

	fn events(&self, out: &mut Vec<usize>) {
		self.panics(Fault::InEvents);
		out.extend(0..self.spec.edges[self.at as usize].len());
	}

	fn step(&self, event: usize, cx: &mut Step<'_, Self>) -> Result<(), Disabled> {
		let to = self.spec.edges[self.at as usize][event].0.ok_or(Disabled)?;
		if event % 2 == 1 {
			self.panics(Fault::InStep);
		}
		// A stutter by an even event leaves the state alone, and by an odd one rewrites it.
		if to != self.at || event % 2 == 1 {
			let next = cx.mutate();
			(next.from, next.at) = (self.at, to);
		}
		Ok(())
	}

	fn invariant(&self) -> Result<(), &'static str> {
		self.panics(Fault::InInvariant);
		self.check(Fault::Invariant, "invariant")
	}

	fn transition(&self, _: &usize, next: &Self) -> Result<(), &'static str> {
		next.check(Fault::Transition, "transition")
	}

	fn quiet(&self) -> Result<(), &'static str> {
		self.panics(Fault::InQuiet);
		self.check(Fault::Quiet, "quiet")
	}
}

impl Fair for Maze {
	type Class = u32;

	fn fairness(&self, event: &usize, next: &Self, out: &mut Vec<Fairness<u32>>) {
		self.panics(Fault::InFairness);
		let (to, promises) = &self.spec.edges[self.at as usize][*event];
		assert_eq!((next.from, Some(next.at)), (self.at, *to), "asked about another step");
		assert!(out.is_empty(), "asked with promises left");
		for &promise in promises {
			out.push(match promise {
				Fairness::Weak(class) if self.has(Fault::Strength) => Fairness::Strong(class),
				promise => promise,
			});
			if let Fairness::Weak(class) = promise
				&& self.has(Fault::Both)
			{
				out.push(Fairness::Strong(class));
			}
		}
	}
}

/// How few steps take several classes, at times so few that some thread's part has none.
const OVERLAPS: [u64; 4] = [0, 0, 3, 40];

/// `faults`, each at any node. One step in `overlaps`, or none if zero, takes
/// several classes, in any order and with repeats.
fn maze(
	next: &mut impl FnMut(u64) -> u64,
	nodes: u64,
	degree: u64,
	classes: u64,
	overlaps: u64,
	faults: Vec<Fault>,
) -> Maze {
	let edges = (0..nodes)
		.map(|_| {
			(0..next(degree + 1))
				.map(|_| {
					let count = if overlaps > 0 && next(overlaps) == 0 { 4 } else { 1 };
					let promises = (0..count)
						.map(|_| match next(classes + 1) as u32 {
							0 => Fairness::Unfair,
							class if class % 3 == 0 => Fairness::Strong(class),
							class => Fairness::Weak(class),
						})
						.collect();
					((next(6) > 0).then(|| next(nodes) as u32), promises)
				})
				.collect()
		})
		.collect();
	let faults = faults.into_iter().map(|fault| (fault, next(nodes) as u32)).collect();
	Maze {
		at: 0,
		from: 0,
		spec: Arc::new(Spec { edges, faults }),
	}
}

/// Properties of every kind, some of which often hold, whose predicates panic as told to.
fn properties(seed: u32) -> Vec<Property<'static, Maze>> {
	let mark = move |by: u32| {
		move |maze: &Maze| {
			maze.panics(Fault::InMark);
			!(maze.at.wrapping_mul(0x9e37_79b9).wrapping_add(seed).rotate_left(9)).is_multiple_of(by)
		}
	};
	let holds = move |by: u32| {
		move |before: &Maze, after: &Maze| {
			after.panics(Fault::InHolds);
			!(before.at ^ after.at.rotate_left(7))
				.wrapping_add(seed)
				.is_multiple_of(by)
		}
	};
	let mut all = [
		Property::leads_to("leads", mark(9), mark(2)),
		Property::steps_settle("steps", holds(11)),
		Property::settles("settles", mark(7)),
		Property::eventually("eventually", mark(3)),
		Property::steps_settle("more steps", holds(3)),
		Property::<Maze, Graph>::recoverable("recovers", mark(5)).into(),
		Property::<Maze, Graph>::leads_to_within("within", 4, mark(6), mark(2)).into(),
		Property::<Maze, Graph>::once("once", mark(4), mark(3)).into(),
	];
	// The first broken is reported, so each kind goes first at times.
	let first = seed as usize % all.len();
	all.rotate_left(first);
	(all.into_iter().zip(0..))
		.filter(|(_, i)| seed == 0 || seed.rotate_right(*i) % 3 == 0)
		.map(|(property, _)| property)
		.collect()
}

/// As [`properties`], of each kind that [`Checker::properties`] checks.
fn graph_properties(seed: u32) -> Vec<Property<'static, Maze, Graph>> {
	let mark = move |by: u32| {
		move |maze: &Maze| {
			maze.panics(Fault::InMark);
			!(maze.at.wrapping_mul(0x9e37_79b9).wrapping_add(seed).rotate_left(9)).is_multiple_of(by)
		}
	};
	let mut all = [
		Property::recoverable("recovers", mark(5)),
		Property::can_reach_within("reaches", 3, mark(4), mark(2)),
		Property::eventually_within("eventually within", 6, mark(2)),
		Property::leads_to_within("within", 4, mark(6), mark(2)),
		Property::once("once", mark(4), mark(3)),
		Property::historically("historically", mark(3), mark(7)),
		Property::since("since", mark(4), mark(5), mark(2)),
	];
	let first = seed as usize % all.len();
	all.rotate_left(first);
	let count = 1 + seed.rotate_right(9) as usize % 3;
	all.into_iter().take(count).collect()
}

/// What `run` returned, or panicked with.
fn caught(run: impl FnOnce() -> String) -> String {
	match catch_unwind(AssertUnwindSafe(run)) {
		Ok(outcome) => outcome,
		Err(panic) => match panic.downcast::<String>() {
			Ok(message) => format!("panic {message}"),
			Err(panic) => format!("panic {}", panic.downcast_ref::<&str>().expect("a message")),
		},
	}
}

/// A verdict with every count, and every state and event of each trace, lasso, and witness.
fn ended(result: Result<Report<'_, Maze>, Error<Trace<Maze>>>) -> String {
	let steps = |replay: crate::Replay<'_, Maze>| -> Vec<(usize, u32, u32)> {
		(replay.steps().iter())
			.map(|step| (step.event, step.state.from, step.state.at))
			.collect()
	};
	match result {
		Ok(report) => {
			let witnesses = report.witnesses().iter().map(|witness| steps(witness.path.replay()));
			format!("pass {:?} {:?}", report.stats, witnesses.collect::<Vec<_>>())
		}
		Err(Error::Violation(violation)) => format!(
			"{} {} {:?} {:?}",
			if violation.is_lasso() { "lasso" } else { "trace" },
			violation.rule,
			violation.trace().events.len(),
			steps(violation.replay())
		),
		Err(Error::Exceeded(bound)) => format!(
			"{:?} {:?} {:?} {:?}",
			bound.bound,
			bound.stats,
			bound.levels,
			steps(bound.trace.replay())
		),
		Err(Error::Uncovered(uncovered)) => format!("uncovered {uncovered:?} {:?}", uncovered.reached),
	}
}

/// `$run`, `live` or `properties`, with goals of every kind, which the one-thread and threaded kinds share no trait for.
macro_rules! covered {
	($checker:expr, $goal:expr, $run:ident, $properties:expr) => {{
		let goal = $goal;
		let at = move |maze: &Maze| {
			maze.panics(Fault::InGoal);
			maze.at == goal
		};
		let into = move |_: &Maze, event: &usize, after: &Maze| after.at == goal && event % 2 == 1;
		$checker
			.cover("at", at)
			.cover_step("into", into)
			.cover_step("any", |_, _, _| true)
			.cover_quiet("quiet", |_| true)
			.$run($properties)
	}};
}

/// How `$run` ends on one thread and on `$threads`, without goals and with them, on what `$one` makes.
macro_rules! ends {
	($one:expr, $threads:expr, $goal:expr, $run:ident, $properties:expr) => {{
		let one = $one;
		let many = || spread(one(), $threads);
		let expected = [
			caught(|| ended(one().$run($properties))),
			caught(|| ended(covered!(one(), $goal, $run, $properties))),
		];
		let got = [
			caught(|| ended(many().$run($properties))),
			caught(|| ended(covered!(many(), $goal, $run, $properties))),
		];
		(got, expected)
	}};
}

/// Which search [`every_end`] compares across threads.
#[derive(Clone, Copy)]
enum Way {
	Live,
	Properties,
}

fn every_end_is_one_threads(shard: usize) {
	every_end(false, Way::Live, shard);
}

shards!(every_end_is_one_threads);

fn every_properties_end_is_one_threads(shard: usize) {
	every_end(false, Way::Properties, shard);
}

shards!(every_properties_end_is_one_threads);

fn every_end_by_a_quotient_key_is_one_threads(shard: usize) {
	every_end(true, Way::Live, shard);
}

shards!(every_end_by_a_quotient_key_is_one_threads);

fn every_properties_end_by_a_quotient_key_is_one_threads(shard: usize) {
	every_end(true, Way::Properties, shard);
}

shards!(every_properties_end_by_a_quotient_key_is_one_threads);

/// Random graphs under random bounds, with several faults: on 1 to 8 threads `live` and
/// `properties` end as on one, by the same verdict, lasso, counts, witnesses, or panic, naming the
/// same events. So they do by a quotient key, whether or not it is a bisimulation, or tells a
/// state from its equal: the least step into a key is what picks its state on any threads.
fn every_end(quotient: bool, way: Way, shard: usize) {
	let rounds = if cfg!(miri) { 4 } else { 4_000 };
	let mut seen = HashMap::<String, usize>::new();
	let mut next = random(0x9e37_79b9_7f4a_7c15);
	for round in 0..rounds {
		let nodes = 1 + next(40);
		let faults = (0..next(3) * next(3)).map(|_| FAULTS[next(FAULTS.len() as u64) as usize]);
		let faults = faults.collect();
		let classes = next(12);
		let overlaps = OVERLAPS[next(4) as usize];
		let init = maze(&mut next, nodes, 4, classes, overlaps, faults);
		let bounds = Bounds {
			states: (next(4) == 0).then(|| next(nodes + 1) as usize),
			depth: (next(4) == 0).then(|| next(6) as usize),
			replay: None,
		};
		let goal = next(nodes) as u32;
		let exact = next(2) == 0;
		let mut properties = properties(next(1 << 32) as u32);
		if properties.is_empty() {
			properties.push(Property::settles("true", |_| true));
		}
		let threads = 1 + round % 8;
		let graph = graph_properties(next(1 << 32) as u32);
		let by = 1 + next(4) as u32;
		// Drawn for every shard, so each round is identical; grouped in eights so every shard
		// covers every count of threads.
		if round / 8 % SHARDS != shard {
			continue;
		}
		let one = || -> Checker<'_, Maze> {
			let mut one = checker(init.clone());
			one.fingerprint = !exact;
			one.bounds = bounds;
			one
		};
		// One key in four reads what `Eq` skips.
		let key = move |maze: &Maze| match by {
			1 => (maze.at, maze.from),
			by => (maze.at / by, 0),
		};
		let quotiented = || one().quotient(key);
		let (label, (got, expected)) = match (quotient, way) {
			(true, Way::Live) => ("live", ends!(quotiented, threads, goal, live, &properties)),
			(true, Way::Properties) => ("properties", ends!(quotiented, threads, goal, properties, &graph)),
			(false, Way::Live) => ("live", ends!(one, threads, goal, live, &properties)),
			(false, Way::Properties) => ("properties", ends!(one, threads, goal, properties, &graph)),
		};
		assert_eq!(
			got, expected,
			"{label} by {by}, {threads} threads, exact {exact}, goal {goal}, {bounds:?}, {:?}",
			init.spec
		);
		for end in &expected {
			let mut kind: Vec<_> = end.split([' ', '(']).take(3).collect();
			if !matches!(kind[0], "panic" | "lasso" | "trace") {
				kind.truncate(1);
			} else if kind[0] != "panic" {
				kind.truncate(2);
			}
			*seen.entry(kind.join(" ")).or_default() += 1;
		}
	}
	if cfg!(miri) {
		return;
	}
	let both = [
		"pass",
		"uncovered",
		"States",
		"Depth",
		"trace invariant",
		"trace transition",
		"trace quiet",
		"trace within",
		"trace once",
		"panic klaw: `invariant`",
		"panic klaw: `events`",
		"panic klaw: `step`",
		"panic klaw: `quiet`",
		"panic klaw: a",
	];
	let live = [
		"trace recovers",
		"lasso leads",
		"lasso steps",
		"lasso settles",
		"lasso eventually",
		"panic klaw: `fairness`",
	];
	let graph = [
		"trace recovers",
		"trace reaches",
		"trace eventually",
		"trace historically",
		"trace since",
	];
	// From a state told apart from its equal, and a key of states that behave differently.
	let unsound: &[_] = match quotient {
		true => &["panic klaw: `Hash`", "panic a recorded"],
		false => &[],
	};
	let own: &[_] = match way {
		Way::Live => &live,
		Way::Properties => &graph,
	};
	// Each shard runs 1/SHARDS of the 4,000 rounds; rare kinds with ~20 total hits have ~4+ per shard.
	for kind in both.iter().chain(own).chain(unsound) {
		assert!(seen.get(*kind).is_some_and(|&n| n >= 4), "{kind}: {seen:?}");
	}
}

/// Every array of the graph recorded on each number of `threads` is one thread's.
/// How many edges and sets of classes it has.
fn same_graph<K, C>(init: &Maze, canonical: &C, properties: &[Property<'_, Maze>], threads: &[usize]) -> (usize, usize)
where
	C: LiveCanonical<Maze> + Sync,
	C::Key: Send,
	K: Share<C::Key>,
{
	let run = Run {
		init,
		bounds: Bounds::default(),
		canonical,
		mode: Check,
	};
	let one = record::<_, _, _, K>(run, properties, |_, _, _| false)
		.map_err(|_| ())
		.expect("no rule");
	for &threads in threads {
		let workers = spread(checker(init.clone()), threads).searches;
		let many = threads::record::<_, _, _, K>(run, workers, properties, &|_, _, _| false, || false);
		let many = many.map_err(|_| ()).expect("no rule").expect("no panic");
		assert_eq!(many.stats, one.stats);
		let ways = |nodes: &[Node]| nodes.iter().map(|node| (node.parent, node.event)).collect::<Vec<_>>();
		assert!(ways(&many.nodes) == ways(&one.nodes), "{threads} threads' ways in");
		let (got, expected) = (&many.graph, &one.graph);
		let (states, edges) = (expected.len(), expected.first(expected.len()));
		assert_eq!((got.len(), got.first(got.len())), (states, edges));
		assert!(
			(0..states).all(|s| got.first(s) == expected.first(s)),
			"{threads} threads' offsets"
		);
		assert!(
			(0..edges).all(|e| got.to(e) == expected.to(e)),
			"{threads} threads' targets"
		);
		assert!(
			(0..edges).all(|e| got.labels.get(e) == expected.labels.get(e)),
			"{threads} threads' classes"
		);
		assert_eq!(got.labels.len(), expected.labels.len());
		assert_eq!(got.labels.width(), expected.labels.width());
		assert_eq!(got.sets.len(), expected.sets.len());
		let sets = |graph: &StateGraph| -> Vec<Vec<usize>> {
			// Each label names a class until one names several.
			let labels = match expected.sets.len() {
				0 => expected.strong.len(),
				sets => sets,
			} as u32;
			(1..=labels).map(|label| graph.sets.classes(label).collect()).collect()
		};
		assert_eq!(sets(got), sets(expected));
		assert_eq!(got.strong, expected.strong);
		for (class, &strong) in &one.classes.index {
			let known = |classes: &Classes<u32>| classes.known(class, expected.strong[strong], &expected.strong);
			assert_eq!(known(&many.classes), known(&one.classes));
		}
		for (got, expected) in (got.marks.iter().zip(&expected.marks)).chain(got.steps.iter().zip(&expected.steps)) {
			assert_eq!((got.len(), got.width()), (expected.len(), expected.width()));
			assert!(
				(0..got.len()).all(|i| got.get(i) == expected.get(i)),
				"{threads} threads' predicates"
			);
		}
	}
	(one.graph.first(one.graph.len()), one.graph.sets.len())
}

fn small_graphs_are_one_threads(shard: usize) {
	let mut next = random(0x6a09_e667_f3bc_c908);
	let mut overlapping = 0;
	for round in 0..if cfg!(miri) { 2 } else { 500 } {
		let (nodes, classes) = (1 + next(60), next(20));
		let overlaps = OVERLAPS[next(4) as usize];
		let init = maze(&mut next, nodes, 5, classes, overlaps, Vec::new());
		let properties = properties(next(3) as u32 * 0x1234_5677);
		// Drawn for every shard, so each round is identical; grouped in eights so every shard
		// covers every count of threads.
		if round / 8 % SHARDS != shard {
			continue;
		}
		let threads = [1, 1 + round % 8];
		let (_, sets) = same_graph::<Exact, _>(&init, &Identity, &properties, &threads);
		same_graph::<Wide, _>(&init, &Identity, &properties, &threads);
		// Of the states sharing a key, the threads expand the one that one thread does.
		let halves = Quotient(|maze: &Maze| maze.at / 2);
		same_graph::<Exact, _>(&init, &halves, &properties, &threads);
		same_graph::<Wide, _>(&init, &halves, &properties, &threads);
		overlapping += usize::from(sets > 0);
	}
	assert!(
		cfg!(miri) || (100 / SHARDS..400 / SHARDS).contains(&overlapping),
		"{overlapping} overlap"
	);
}

shards!(small_graphs_are_one_threads);

/// Levels wide enough to fill bins, and graphs large enough to split the tables and fill several
/// chunks and blocks of each array.
#[test]
fn a_large_graph_is_one_threads_exactly() {
	a_large_graph_is_one_threads::<Exact>();
}

#[test]
fn a_large_graph_is_one_threads_by_fingerprint() {
	a_large_graph_is_one_threads::<Wide>();
}

fn a_large_graph_is_one_threads<K: Share<Maze>>() {
	let nodes = if cfg!(miri) { 200 } else { 90_000 };
	let init = maze(&mut random(0xbb67_ae85_84ca_a73b), nodes, 12, 300, 40, Vec::new());
	let (edges, sets) = same_graph::<K, _>(&init, &Identity, &properties(0), &[2, 16]);
	assert!(cfg!(miri) || edges > 1 << 18, "{edges} edges fill no chunk");
	assert!(cfg!(miri) || sets > 1 << 12, "{sets} sets");
}

/// A step back into an equal state whose `Hash` differs is a stutter where a quotient key matches
/// the two, as only the key's `Hash` is read, and is refused where the states match by themselves.
#[test]
fn a_stutter_is_told_by_its_key() {
	#[derive(Clone, Debug)]
	struct Turning(bool);

	impl PartialEq for Turning {
		fn eq(&self, _: &Self) -> bool {
			true
		}
	}

	impl Eq for Turning {}

	impl Hash for Turning {
		fn hash<H: std::hash::Hasher>(&self, hasher: &mut H) {
			self.0.hash(hasher);
		}
	}

	impl Machine for Turning {
		type Event = ();

		fn events(&self, out: &mut Vec<()>) {
			out.push(());
		}

		fn step(&self, (): (), cx: &mut Step<'_, Self>) -> Result<(), Disabled> {
			cx.mutate().0 ^= true;
			Ok(())
		}
	}

	let recovers = [Property::recoverable("recovers", |_: &Turning| true)];
	for fingerprint in [false, true] {
		let one = || {
			let mut one = checker(Turning(false));
			one.fingerprint = fingerprint;
			one
		};
		let expected = one().quotient(|_| ()).properties(&recovers).unwrap().stats;
		for threads in 1..=4 {
			let report = spread(one().quotient(|_| ()), threads).properties(&recovers).unwrap();
			assert_eq!((report.stats, report.stats.distinct), (expected, 1));
			let end = caught(|| format!("{:?}", spread(one(), threads).properties(&recovers).is_ok()));
			assert!(end.contains(TOLD_APART), "{end}");
			let end = caught(|| {
				let apart = one().quotient(|turning: &Turning| turning.0);
				format!("{:?}", spread(apart, threads).properties(&recovers).is_ok())
			});
			assert!(end.contains(TOLD_APART), "{end}");
		}
	}
}

/// Neither fairness nor a predicate is ever asked of a step into a state that breaks the
/// invariant or passes a bound, and fairness of just the steps one thread asks it of.
#[test]
fn asks_nothing_of_a_state_left_out() {
	/// Notes each call, as a panic on several threads would only start the search on one.
	#[derive(Clone, Debug)]
	struct Noted {
		maze: Maze,
		asked: Arc<Mutex<Vec<(u32, usize)>>>,
	}

	impl PartialEq for Noted {
		fn eq(&self, other: &Self) -> bool {
			self.maze == other.maze
		}
	}

	impl Eq for Noted {}

	impl Hash for Noted {
		fn hash<H: std::hash::Hasher>(&self, hasher: &mut H) {
			self.maze.hash(hasher);
		}
	}

	impl Machine for Noted {
		type Event = usize;

		fn events(&self, out: &mut Vec<usize>) {
			self.maze.events(out);
		}

		fn step(&self, event: usize, cx: &mut Step<'_, Self>) -> Result<(), Disabled> {
			let to = self.maze.spec.edges[self.maze.at as usize][event].0.ok_or(Disabled)?;
			let next = &mut cx.mutate().maze;
			(next.from, next.at) = (self.maze.at, to);
			Ok(())
		}

		fn invariant(&self) -> Result<(), &'static str> {
			self.maze.invariant()
		}

		fn quiet(&self) -> Result<(), &'static str> {
			Ok(())
		}
	}

	impl Fair for Noted {
		type Class = u32;

		fn fairness(&self, event: &usize, next: &Self, out: &mut Vec<Fairness<u32>>) {
			self.asked.lock().unwrap().push((self.maze.at, *event));
			self.maze.fairness(event, &next.maze, out);
		}
	}

	let mut next = random(0x3c6e_f372_fe94_f82b);
	let (mut broken, mut bounded) = (0, 0);
	for round in 0..if cfg!(miri) { 4 } else { 1_500 } {
		let nodes = 2 + next(40);
		let faults = vec![Fault::Invariant; next(4) as usize];
		let overlaps = OVERLAPS[next(4) as usize];
		let maze = maze(&mut next, nodes, 5, 4, overlaps, faults);
		if maze.has(Fault::Invariant) {
			continue;
		}
		let states = (next(2) == 0).then(|| 1 + next(nodes) as usize);
		let depth = (next(3) == 0).then(|| next(5) as usize);
		let init = Noted {
			maze,
			asked: Arc::default(),
		};
		let one = || -> Checker<'_, Noted, Full> {
			let mut one = checker(init.clone());
			(one.bounds.states, one.bounds.depth) = (states, depth);
			one
		};
		let marked = Mutex::new(HashSet::new());
		let stepped = Mutex::new(HashSet::new());
		let properties = [
			Property::settles("marks", |noted: &Noted| {
				marked.lock().unwrap().insert(noted.maze.at);
				true
			}),
			Property::steps_settle("steps", |before: &Noted, after: &Noted| {
				stepped.lock().unwrap().insert((before.maze.at, after.maze.at));
				true
			}),
		];
		let calls = |result: Result<Report<'_, Noted>, Error<Trace<Noted>>>| {
			let mut asked = std::mem::take(&mut *init.asked.lock().unwrap());
			asked.sort_unstable();
			let took = |set: &Mutex<HashSet<_>>| std::mem::take(&mut *set.lock().unwrap());
			let stepped = took(&stepped);
			let marked = std::mem::take(&mut *marked.lock().unwrap());
			let end = match &result {
				Ok(_) => "pass".to_string(),
				Err(error) => format!("{error:?}"),
			};
			(end, asked, marked, stepped)
		};
		let expected = calls(one().live(&properties));
		let got = calls(spread(one(), 1 + round % 8).live(&properties));
		assert_eq!((&got.0, &got.1), (&expected.0, &expected.1), "{:?}", init.maze.spec);
		assert_eq!(got.2, expected.2);
		broken += usize::from(expected.0.contains("invariant"));
		if states.is_some() || depth.is_some() {
			bounded += 1;
		}
		for &(_, at) in &got.3 {
			let after = Maze {
				at,
				..init.maze.clone()
			};
			assert!(
				after.invariant().is_ok(),
				"a predicate saw {at}, which breaks the invariant"
			);
		}
		assert_eq!(got.3, expected.3, "a predicate saw a step one thread does not take");
	}
	assert!(cfg!(miri) || broken > 200 && bounded > 200, "{broken} {bounded}");
}

/// One thread asks a goal nothing once it holds, so it passes though the goal would panic on a
/// later state of the level, and records the whole graph then.
#[test]
fn a_goal_reached_first_hides_its_later_panic() {
	for round in 0..if cfg!(miri) { 4 } else { 200 } {
		let step = |to| (Some(to), vec![Fairness::Weak(1)]);
		let fan = |faults| Maze {
			at: 0,
			from: 0,
			spec: Arc::new(Spec {
				edges: [vec![(1..64).map(step).collect()], vec![vec![step(0)]; 63]].concat(),
				faults,
			}),
		};
		let two = |maze: &Maze| {
			maze.panics(Fault::InGoal);
			maze.at == 2
		};
		let threads = 2 + round % 7;
		let settles = |by: u32| [Property::settles("settles", move |maze: &Maze| maze.at < by)];
		let late = || {
			let init = fan(vec![(Fault::InGoal, 3), (Fault::InGoal, 63)]);
			spread(checker(init), threads).cover("two", two)
		};
		let report = late().live(&settles(64)).unwrap();
		assert_eq!(report.stats.distinct, 64);
		assert_eq!(report.witness("two").unwrap().events, [1]);
		assert!(violation(late().live(&settles(63))).is_lasso());
		let early = spread(checker(fan(vec![(Fault::InGoal, 1)])), threads);
		assert_eq!(
			caught(|| ended(early.cover("two", two).live(&settles(64)))),
			"panic klaw: a goal panicked after events [0]: InGoal 1"
		);
	}
}

/// So that a second search on several threads is known to visit the same states.
#[test]
fn the_digest_reads_every_state_in_order() {
	let digest = |levels: &[Vec<[u64; 2]>]| {
		let mut digest = Digest::default();
		for level in levels {
			<Wide as Share<Maze>>::log(&mut digest, level);
		}
		digest
	};
	let (a, b, c) = ([1, 2], [3, 4], [5, 6]);
	assert_eq!(digest(&[vec![a, b], vec![c]]), digest(&[vec![a], vec![b, c]]));
	for other in [[a, a, c], [a, b, b], [b, a, c], [a, c, b]] {
		assert_ne!(digest(&[vec![a, b, c]]), digest(&[other.to_vec()]));
	}
}
