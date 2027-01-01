//! Liveness on several threads against one, on random graphs that break rules and panic: the same
//! labeled edges, depths, verdicts and shortest counterexample lengths, up to ties.

use std::collections::{HashMap, HashSet};
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use super::super::lasso::{Form, Path, Search};
use super::super::recall::Share;
use super::super::threads;
use super::*;
use crate::builder::{Full, Identity, Quotient};
use crate::matching::{Exact, GraphCanonical, Wide};
use crate::search::Names;
use crate::tests::{SHARDS, shards, spread};
use crate::{Bounds, Checker, Report};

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

	fn step(&self, event: &usize, cx: Step<'_, Self>) -> crate::Transition {
		let Some(to) = self.spec.edges[self.at as usize][*event].0 else {
			return cx.refuse();
		};
		if event % 2 == 1 {
			self.panics(Fault::InStep);
		}
		// A stutter by an even event leaves the state alone, and by an odd one rewrites it.
		if to != self.at || event % 2 == 1 {
			let (next, commit) = cx.mutate();
			(next.from, next.at) = (self.at, to);
			return commit.done();
		}
		cx.stay().done()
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
		.filter(|(_, i)| seed == 0 || seed & (1 << i) != 0)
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
		Property::<_, Graph>::recoverable("recovers", mark(5)),
		Property::can_reach_within("reaches", 3, mark(4), mark(2)),
		Property::eventually_within("eventually within", 6, mark(2)),
		Property::<_, Graph>::leads_to_within("within", 4, mark(6), mark(2)),
		Property::<_, Graph>::once("once", mark(4), mark(3)),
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

/// Replay each witness or counterexample and compare lengths, allowing ties.
fn ended(result: Result<Report<Trace<Maze>>, Error<Trace<Maze>>>) -> String {
	let counts = |stats| Stats { queue: 0, ..stats };
	match result {
		Ok(report) => {
			let witnesses = report
				.witnesses()
				.iter()
				.map(|witness| witness.path.replay().steps().len());
			format!("pass {:?} {:?}", counts(report.stats), witnesses.collect::<Vec<_>>())
		}
		Err(Error::Violation(violation)) => {
			let last = violation.replay().finish();
			let depth = violation.trace().events.len();
			let fault = match violation.rule.as_ref() {
				"invariant" => Some(Fault::Invariant),
				"transition" => Some(Fault::Transition),
				"quiet" => Some(Fault::Quiet),
				_ => None,
			};
			if let Some(fault) = fault {
				assert!(last.has(fault));
				return format!("safety {depth}");
			}
			format!(
				"{} {} {depth} {:?}",
				if violation.is_lasso() { "lasso" } else { "trace" },
				violation.rule,
				counts(violation.stats.unwrap())
			)
		}
		Err(Error::Exceeded(bound)) => format!(
			"{:?} {:?} {:?} {}",
			bound.bound,
			counts(bound.stats),
			bound.levels,
			bound.trace.replay().steps().len()
		),
		Err(Error::Uncovered(uncovered)) => format!(
			"uncovered {uncovered:?} {:?} {:?} {:?}",
			counts(uncovered.stats),
			uncovered.missing,
			uncovered.reached
		),
		Err(Error::Vacuous(vacuous)) => format!("vacuous {:?} {:?}", counts(vacuous.stats), vacuous.properties),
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
			.with_properties($properties.iter())
			.$run()
	}};
}

/// How `$run` ends on one thread and on `$threads`, without goals and with them, on what `$one` makes.
macro_rules! ends {
	($one:expr, $threads:expr, $goal:expr, $run:ident, $properties:expr) => {{
		let one = $one;
		let expected = [
			caught(|| ended(one().with_properties($properties.iter()).$run())),
			caught(|| ended(covered!(one(), $goal, $run, $properties))),
		];
		let many = || spread(one(), $threads);
		let got = [
			caught(|| ended(many().with_properties($properties.iter()).$run())),
			caught(|| ended(covered!(many(), $goal, $run, $properties))),
		];
		(got, expected)
	}};
}

fn every_end_is_one_threads(shard: usize) {
	every_end(false, shard);
}

shards!(every_end_is_one_threads);

fn every_end_by_a_quotient_key_is_one_threads(shard: usize) {
	every_end(true, shard);
}

shards!(every_end_by_a_quotient_key_is_one_threads);

/// Random graphs under random bounds, with several faults: on 1 to 8 threads `live` and
/// `properties` agree on verdict, lengths and complete counts for both the state
/// and a quotient key. A key may only merge representatives that agree.
fn every_end(quotient: bool, shard: usize) {
	let rounds = if cfg!(miri) { 4 } else { 4_000 };
	let mut seen = HashMap::<String, usize>::new();
	let mut next = random(0x9e37_79b9_7f4a_7c15);
	for round in 0..rounds {
		let nodes = 1 + next(40);
		let faults = (0..next(3) * next(3)).map(|_| FAULTS[next(FAULTS.len() as u64) as usize]);
		// A callback that panics after a safety failure can be skipped once
		// the failure is known. Exercise competing failures and competing
		// panics separately so the expected verdict is unambiguous.
		let faults: Vec<_> = faults.collect();
		let safety = |f: &Fault| matches!(f, Fault::Invariant | Fault::Transition | Fault::Quiet);
		let faults = faults.first().map_or_else(Vec::new, |first| {
			faults.iter().copied().filter(|f| safety(f) == safety(first)).collect()
		});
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
		let seed = next(1 << 32) as u32;
		let graph_seed = next(1 << 32) as u32;
		let mask = next(1 << 32) as u32;
		// Assign whole groups of eight so every shard covers all thread counts.
		if round / 8 % SHARDS != shard {
			continue;
		}
		let mut properties = properties(seed);
		if properties.is_empty() {
			properties.push(Property::settles("true", |_| true));
		}
		let one = || -> Checker<'_, Maze> {
			let mut one = checker(init.clone());
			one.fingerprint = !exact;
			one.bounds = bounds;
			one
		};
		let graph = graph_properties(graph_seed);
		let key = move |maze: &Maze| maze.at ^ mask;
		let quotiented = || one().quotient(key).assume_sound();
		let threads = 1 + round % 8;
		let ends = if quotient {
			[
				("live", ends!(quotiented, threads, goal, live, &properties)),
				("properties", ends!(quotiented, threads, goal, properties, &graph)),
			]
		} else {
			[
				("live", ends!(one, threads, goal, live, &properties)),
				("properties", ends!(one, threads, goal, properties, &graph)),
			]
		};
		for (way, (got, expected)) in &ends {
			assert_eq!(
				got, expected,
				"{way} by {mask}, {threads} threads, exact {exact}, goal {goal}, {bounds:?}, {:?}",
				init.spec
			);
		}
		let expected = ends
			.iter()
			.flat_map(|(way, (_, ends))| ends.iter().map(move |end| (way, end)));
		for (way, end) in expected {
			let mut kind: Vec<_> = end.split([' ', '(']).take(3).collect();
			if !matches!(kind[0], "panic" | "lasso" | "trace") {
				kind.truncate(1);
			} else if kind[0] != "panic" {
				kind.truncate(2);
			}
			*seen.entry(format!("{way}: {}", kind.join(" "))).or_default() += 1;
		}
	}
	if cfg!(miri) {
		return;
	}
	let both = [
		"pass",
		"uncovered",
		"vacuous",
		"States",
		"Depth",
		"safety",
		"trace within",
		"trace once",
		"panic klaw: `invariant`",
		"panic klaw: `events`",
		"panic klaw: `step`",
		"panic klaw: `quiet`",
		"panic klaw: goal",
		"panic klaw: property",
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
	for (way, own) in [("live", &live[..]), ("properties", &graph)] {
		for kind in both.iter().chain(own) {
			let kind = format!("{way}: {kind}");
			// Rare kinds have 20-ish hits overall, so a deterministic shard can have one fewer.
			assert!(
				seen.get(&kind).is_some_and(|&n| n >= 20 / SHARDS - 1),
				"{kind}: {seen:?}"
			);
		}
	}
}

/// Count the calls themselves, including in progress turns that split a level.
/// An event contains an Rc so a recorder cannot hand it to another worker.
#[test]
fn a_complete_search_takes_each_step_once() {
	use std::ops::ControlFlow;
	use std::rc::Rc;

	const WIDTH: usize = 256;
	static EVENTS: AtomicUsize = AtomicUsize::new(0);
	static STEPS: AtomicUsize = AtomicUsize::new(0);
	static INVARIANTS: AtomicUsize = AtomicUsize::new(0);
	static FAIRNESS: AtomicUsize = AtomicUsize::new(0);

	#[derive(Clone, Debug, Hash, Eq, PartialEq)]
	struct Fan(usize);

	impl Machine for Fan {
		type Event = Rc<usize>;

		fn events(&self, out: &mut Vec<Self::Event>) {
			EVENTS.fetch_add(1, Ordering::Relaxed);
			// One refusal, one implicit stutter and one rewritten stutter.
			out.extend([usize::MAX, usize::MAX - 1, self.0].map(Rc::new));
			if self.0 == 0 {
				out.extend((1..=WIDTH).map(Rc::new));
			} else {
				out.push(Rc::new(0));
				if self.0 <= WIDTH {
					// Two predecessors of each state in the last level.
					out.push(Rc::new(WIDTH + self.0.div_ceil(2)));
				}
			}
		}

		fn step(&self, event: &Self::Event, cx: Step<'_, Self>) -> crate::Transition {
			STEPS.fetch_add(1, Ordering::Relaxed);
			if **event == usize::MAX {
				return cx.refuse();
			}
			if **event != usize::MAX - 1 {
				cx.update(|next| next.0 = **event)
			} else {
				cx.stay().done()
			}
		}

		fn invariant(&self) -> Result<(), &'static str> {
			INVARIANTS.fetch_add(1, Ordering::Relaxed);
			Ok(())
		}
	}

	impl Fair for Fan {
		type Class = ();

		fn fairness(&self, event: &Self::Event, next: &Self, out: &mut Vec<Fairness>) {
			assert_ne!(self, next);
			assert_eq!(**event, next.0);
			FAIRNESS.fetch_add(1, Ordering::Relaxed);
			out.push(Fairness::Weak(()));
		}
	}

	for threads in [1, 4] {
		for fingerprint in [false, true] {
			for live in [false, true] {
				let mut search = spread(checker(Fan(0)), threads);
				search.fingerprint = fingerprint;
				if fingerprint {
					search = search.on_progress(|_| ControlFlow::Continue(()));
				}
				let marks = AtomicUsize::new(0);
				let steps = AtomicUsize::new(0);
				let mark = |_: &Fan| {
					marks.fetch_add(1, Ordering::Relaxed);
					true
				};
				let stats = if live {
					let holds = |a: &Fan, b: &Fan| {
						assert_ne!(a, b);
						steps.fetch_add(1, Ordering::Relaxed);
						true
					};
					search
						.property(Property::settles("marks", mark))
						.property(Property::steps_settle("steps", holds))
						.live()
				} else {
					search
						.property(Property::<_, Graph>::recoverable("marks", mark))
						.properties()
				}
				.unwrap()
				.stats;
				let states = 1 + WIDTH + WIDTH / 2;
				let edges = 3 * WIDTH + WIDTH / 2;
				assert_eq!(
					(stats.distinct, stats.refused, stats.generated),
					(states, states, edges + 2 * states)
				);
				assert_eq!(EVENTS.swap(0, Ordering::Relaxed), states);
				assert_eq!(INVARIANTS.swap(0, Ordering::Relaxed), states);
				assert_eq!(STEPS.swap(0, Ordering::Relaxed), stats.generated + stats.refused);
				assert_eq!(marks.into_inner(), states);
				assert_eq!(FAIRNESS.swap(0, Ordering::Relaxed), if live { edges } else { 0 });
				assert_eq!(steps.into_inner(), if live { edges } else { 0 });
			}
		}
	}
}

/// A progress turn claims just one of the two siblings per worker. Neither
/// local cache on its own sees the two different strengths.
#[test]
fn workers_must_agree_on_the_strength_of_a_class() {
	let init = walk(
		3,
		&[
			(0, 1, N),
			(0, 2, N),
			(1, 0, Promise::Strong(0)),
			(2, 0, Promise::Weak(0)),
		],
	);
	for fingerprint in [false, true] {
		let mut search = spread(checker(init.clone()), 2).on_progress(|_| std::ops::ControlFlow::Continue(()));
		search.fingerprint = fingerprint;
		let message = caught(|| format!("{:?}", search.property(Prop::Eventually(0).property()).live().is_ok()));
		assert!(
			message.contains("promises class 0 both weak and strong fairness"),
			"{message}"
		);
	}
}

/// Check shortest paths independently of either recorder and of the order in
/// which workers discover equally deep states. Tiny levels must still spread.
#[test]
fn shortest_counterexamples_match_brute_force() {
	use super::common::{deadline, past, recover};

	let mut next = random(0x1b87_3593_fa94_0bb9);
	for _ in 0..if cfg!(miri) { 2 } else { 128 } {
		let nodes = 2 + next(5) as u8;
		let init = walk(nodes, &recover::steps(&mut next, nodes, 20));
		let paths = recover::all_pairs(&init.spec);
		let reach = recover::reach(&mut next, nodes);
		let wedged = reach.wedged(&paths);
		let due = deadline::Deadline::random(&mut next, nodes);
		let missed = due.counted(&init.spec);
		let rule = past::Rule::random(&mut next, nodes);
		let prop = Prop::random(&mut next, nodes);
		let stem = oracle(&init.spec, prop);
		for threads in [1, 4] {
			for fingerprint in [false, true] {
				let start = || {
					let mut search = checker(init.clone());
					search.fingerprint = fingerprint;
					search
				};
				macro_rules! check {
					($search:expr) => {{
						let search = || spread($search, threads);
						let reached = search()
							.property(reach.property("reach", nodes))
							.properties();
						recover::agrees(&init, &paths, wedged, reached);
						deadline::agrees(
							&init,
							due,
							missed,
							search().property(due.property()).properties(),
						);
						past::agrees(
							&init,
							rule,
							search().property(rule.property("past")).properties(),
						);
						let result = search().property(prop.property()).live();
						if let Some(expected) = stem {
							let broken = violation(result);
							assert_eq!(broken.trace().events.len(), expected);
							validate(&init, prop, &broken);
						} else {
							result.unwrap();
						}
					}};
				}
				check!(start());
				check!(start().quotient(|w| w.at).assume_sound());
			}
		}
	}
}

/// Replay every parent link to translate BFS indices back to maze nodes.
/// Check dense depth order, all marks, and every edge with its classes and step bits.
fn maze_nodes(init: &Maze, nodes: &[Node]) -> Vec<(u32, usize)> {
	let mut path = vec![(0, 0)];
	for node in &nodes[1..] {
		let (at, depth) = path[node.parent as usize];
		let to = init.spec.edges[at as usize][node.event as usize].0.unwrap();
		path.push((to, depth + 1));
	}
	assert!(path.is_sorted_by_key(|&(_, depth)| depth));
	assert_eq!(path.iter().map(|p| p.0).collect::<HashSet<_>>().len(), nodes.len());
	path
}

fn same_graph<K, C>(init: &Maze, canonical: &C, properties: &[Property<'_, Maze>], threads: &[usize]) -> (usize, usize)
where
	C: GraphCanonical<Maze> + Sync,
	C::Key: Send,
	K: Share<C::Key>,
{
	let run = Run {
		init,
		bounds: Bounds::default(),
		canonical,
		mode: Check,
	};
	let one = record::<_, _, _, K>(
		run,
		properties,
		Names::NONE,
		Some(|_: &Offer<'_, Maze>, _, _, _: Option<&At>| false),
		&mut Hook::default(),
	)
	.map_err(|_| ())
	.expect("no rule");
	for &threads in threads {
		let workers = spread(checker(init.clone()), threads).searches;
		let goals = crate::coverage::Goals::default();
		let many = threads::record::<_, _, _, K>(
			run,
			workers,
			properties,
			Names::NONE,
			&Seen::new(&goals),
			&mut Hook::default(),
		)
		.map_err(|_| ())
		.expect("no rule")
		.map_err(|_| ())
		.expect("no panic");
		assert_eq!(
			Stats {
				queue: one.stats.queue,
				..many.stats
			},
			one.stats
		);
		let (got, expected) = (&many.graph, &one.graph);
		let positions = maze_nodes(init, &many.nodes);
		let serial = maze_nodes(init, &one.nodes);
		let mut ids = vec![None; init.spec.edges.len()];
		for (id, &(node, _)) in serial.iter().enumerate() {
			ids[node as usize] = Some(id as u32);
		}
		let mut classes = vec![usize::MAX; got.strong.len()];
		for (class, &number) in &many.classes.index {
			let other = one.classes.index[class];
			assert_eq!(got.strong[number], expected.strong[other]);
			classes[number] = other;
		}
		assert_eq!(classes.len(), expected.strong.len());
		assert_eq!(got.len(), expected.len());
		assert_eq!(got.len(), positions.len());
		let steps = judges(properties);
		for state in got.states() {
			let position = positions[state as usize];
			let other = ids[position.0 as usize].unwrap();
			assert_eq!(position, serial[other as usize]);
			for (a, b) in got.marks.iter().zip(&expected.marks) {
				assert_eq!(a.get(state as usize), b.get(other as usize));
			}
			assert_eq!(got.out(state).len(), expected.out(other).len());
			for (a, b) in got.out(state).zip(expected.out(other)) {
				assert_eq!(positions[got.to(a) as usize], serial[expected.to(b) as usize]);
				let mut taken: Vec<_> = got.classes(a).map(|class| classes[class]).collect();
				taken.sort_unstable();
				assert!(expected.classes(b).eq(taken));
				for &i in &steps {
					assert_eq!(got.holds(i, a), expected.holds(i, b));
				}
			}
		}
	}
	(one.graph.first(one.graph.len()), one.graph.sets.len())
}

#[test]
fn small_graphs_are_one_threads() {
	let mut next = random(0x6a09_e667_f3bc_c908);
	let mut overlapping = 0;
	for round in 0..if cfg!(miri) { 2 } else { 500 } {
		let (nodes, classes) = (1 + next(60), next(20));
		let overlaps = OVERLAPS[next(4) as usize];
		let init = maze(&mut next, nodes, 5, classes, overlaps, Vec::new());
		let properties = properties(next(3) as u32 * 0x1234_5677);
		let threads = [1, 1 + round % 8];
		let (_, sets) = same_graph::<Exact, _>(&init, &Identity, &properties, &threads);
		same_graph::<Wide, _>(&init, &Identity, &properties, &threads);
		let key = Quotient(|maze: &Maze| maze.at);
		same_graph::<Exact, _>(&init, &key, &properties, &threads);
		same_graph::<Wide, _>(&init, &key, &properties, &threads);
		overlapping += usize::from(sets > 0);
	}
	assert!(cfg!(miri) || (100..400).contains(&overlapping), "{overlapping} overlap");
}

/// What shape a graph is, by where its steps may lead.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Shape {
	/// To later nodes alone, so every state is peeled.
	Acyclic,
	/// Anywhere, so few are.
	Cyclic,
	/// Mostly round the first few nodes, and from half the rest to later ones alone, so tails hang
	/// off the cycles.
	Sinks,
}

impl Shape {
	fn bend(self, next: &mut impl FnMut(u64) -> u64, maze: &mut Maze) {
		let edges = &mut Arc::get_mut(&mut maze.spec).expect("not yet shared").edges;
		let nodes = edges.len() as u32;
		for (from, out) in (0..).zip(edges) {
			if self == Self::Cyclic {
				continue;
			}
			let core = nodes.div_ceil(8);
			if self == Self::Sinks && from < core {
				// Half of each one's steps stay among them.
				for (to, _) in out.iter_mut().step_by(2) {
					*to = to.map(|to| to % core);
				}
				continue;
			}
			let later = nodes - from - 1;
			let ends = later == 0 || self == Self::Sinks && next(2) == 0;
			for (to, _) in out {
				*to = to.filter(|_| !ends).map(|to| from + 1 + to % later);
			}
		}
	}
}

/// The length of a shortest stem into a fair component that breaks `property`, and the first state
/// it may enter one at, by relaxing every edge until no distance changes.
fn nearest(
	graph: &StateGraph,
	property: usize,
	form: Form,
	levels: &Levels,
	everywhere: &fair::Groups,
) -> Option<(u32, u32)> {
	let mark = |s: u32| graph.marks[property].get(s as usize);
	let edges = || graph.states().flat_map(|s| graph.out(s).map(move |e| (s, e)));
	// The states of every group one of `states` is in.
	let sharing = |groups: &fair::Groups, states: Vec<u32>| -> Vec<u32> {
		let broken: Vec<_> = states.iter().filter_map(|&s| groups[s as usize]).collect();
		let shares = |s: &u32| groups[*s as usize].is_some_and(|group| broken.contains(&group));
		graph.states().filter(shares).collect()
	};
	let by_depth = |states: Vec<u32>| states.into_iter().map(|s| (levels.depth(s), s)).min();
	match form {
		Form::Settles => {
			let unsettled = graph.states().filter(|&s| mark(s) & 1 == 0).collect();
			return by_depth(sharing(everywhere, unsettled));
		}
		Form::StepsSettle => {
			let inside = |s: u32, e| everywhere[s as usize] == everywhere[graph.to(e) as usize];
			let broken = edges().filter(|&(s, e)| !graph.holds(property, e) && inside(s, e));
			return by_depth(sharing(everywhere, broken.map(|(s, _)| s).collect()));
		}
		Form::Eventually | Form::LeadsTo => {}
	}

	let leads = form == Form::LeadsTo;
	let stays = |s: u32| mark(s) & if leads { 2 } else { 1 } == 0;
	let starts = |s: u32| if leads { mark(s) == 1 } else { s == 0 && stays(s) };
	let mut dist: Vec<_> = (graph.states()).map(|s| starts(s).then(|| levels.depth(s))).collect();
	let mut changed = true;
	while changed {
		changed = false;
		for (s, e) in edges() {
			let to = graph.to(e);
			if let Some(next) = dist[s as usize].map(|dist| dist + 1)
				&& stays(to)
				&& dist[to as usize].is_none_or(|dist| next < dist)
			{
				dist[to as usize] = Some(next);
				changed = true;
			}
		}
	}
	let mut groups: fair::Groups = (dist.iter())
		.map(|dist| dist.map(|_| Id::new(fair::SEARCHED)))
		.collect();
	fair::split(graph, &mut groups, 1);
	let triggered = (graph.states())
		.filter(|&s| groups[s as usize].is_some())
		.filter_map(|s| Some((dist[s as usize]?, s)))
		.min();
	// A cycle through a trigger is reached by any path, which loses a tie.
	let triggers = graph.states().filter(|&s| leads && mark(s) == 1).collect();
	let direct = by_depth(sharing(&groups, triggers));
	(triggered.into_iter().chain(direct)).min_by_key(|&(dist, _)| dist)
}

/// Going through a graph of any shape on several threads finds the very components, and for each
/// property the very stem and cycle, that one does, and so the same verdict on several together.
fn analyzes_as_one_thread_does(shard: usize) {
	let mut next = random(0x510e_527f_ade6_82d1);
	// By shape, how many lassos went round a cycle, stopped at a state, or were not found.
	let mut found = HashMap::<(Shape, &str), usize>::new();
	let (mut overlapping, mut later) = (0, 0);
	for round in 0..if cfg!(miri) { 2 } else { 200 } {
		let mine = round % SHARDS == shard;
		for shape in [Shape::Acyclic, Shape::Cyclic, Shape::Sinks] {
			let (nodes, classes) = (1 + next(150), next(8));
			let overlaps = OVERLAPS[next(4) as usize];
			let mut init = maze(&mut next, nodes, 4, classes, overlaps, Vec::new());
			shape.bend(&mut next, &mut init);
			let seed = next(1 << 32) as u32;
			let mut properties = properties(0);
			properties.extend(self::properties(seed).into_iter().map(|mut property| {
				property.name = format!("extra {}", property.name).into();
				property
			}));
			let from = next(properties.len() as u64) as usize;
			if !mine {
				continue;
			}
			let run = Run {
				init: &init,
				bounds: Bounds::default(),
				canonical: &Identity,
				mode: Check,
			};
			let one = record::<_, _, _, Exact>(
				run,
				&properties,
				Names::NONE,
				Some(|_: &Offer<'_, Maze>, _, _, _: Option<&At>| false),
				&mut Hook::default(),
			)
			.map_err(|_| ())
			.expect("no rule");
			let graph = &one.graph;
			overlapping += usize::from(graph.sets.len() > 0);
			let levels = Levels::new(one.nodes.iter().map(|node| node.parent));

			let alone = lasso::everywhere(graph, 1);
			let spread_out = lasso::everywhere(graph, 4);
			// Each state's group as the first state in it.
			let firsts = |groups: &fair::Groups| -> Vec<Option<usize>> {
				let first = |group: &Option<Id>| group.map(|_| groups.iter().position(|other| other == group).unwrap());
				groups.iter().map(first).collect()
			};
			assert_eq!(firsts(&spread_out), firsts(&alone), "{shape:?} {:?}", init.spec);

			for (property, query) in properties.iter().map(Property::query).enumerate() {
				let Query::Lasso(form) = query else {
					continue;
				};
				let path = |threads, shared| {
					let search = Search {
						graph,
						property,
						form,
						levels: &levels,
						threads,
					};
					let path = search.run(shared);
					path.map(|Path { start, stem, cycle }| (start, stem, cycle.expect("a lasso")))
				};
				let expected = path(1, Some(&alone));
				let entry = expected.as_ref().map(|(start, stem, _)| {
					let entry = stem.last().map_or(*start, |&e| graph.to(e));
					(levels.depth(*start) + stem.len() as u32, entry)
				});
				let nearest = nearest(graph, property, form, &levels, &alone);
				assert_eq!(entry, nearest, "{shape:?} {property} {:?}", init.spec);
				assert_eq!(path(4, Some(&spread_out)), expected, "{shape:?} {:?}", init.spec);
				if !form.everywhere() {
					assert_eq!(path(4, None), expected, "{shape:?} {:?}", init.spec);
				}
				let kind = expected.map_or("none", |(.., cycle)| if cycle.is_empty() { "stops" } else { "cycles" });
				*found.entry((shape, kind)).or_default() += 1;
			}

			// From each property on, so that any may be the first broken.
			let together = &properties[from..];
			let live = |threads| match threads {
				1 => ended(checker(init.clone()).with_properties(together.iter()).live()),
				_ => ended(
					spread(checker(init.clone()), threads)
						.with_properties(together.iter())
						.live(),
				),
			};
			let expected = live(1);
			assert_eq!(live(4), expected, "{shape:?} {:?}", init.spec);
			later += usize::from(!expected.starts_with("pass") && !expected.contains(together[0].name.as_ref()));
		}
	}
	if cfg!(miri) {
		return;
	}
	for shape in [Shape::Acyclic, Shape::Cyclic, Shape::Sinks] {
		for kind in ["none", "stops", "cycles"] {
			let count = found.get(&(shape, kind)).copied().unwrap_or(0);
			let never = shape == Shape::Acyclic && kind == "cycles";
			assert!(
				if never { count == 0 } else { count >= 20 / SHARDS },
				"{shape:?} {kind}: {found:?}"
			);
		}
	}
	assert!(
		overlapping >= 100 / SHARDS - 1 && later > 50 / SHARDS,
		"{overlapping} overlapping, {later} later"
	);
}

shards!(analyzes_as_one_thread_does);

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
	let nodes = if cfg!(miri) { 40 } else { 90_000 };
	let init = maze(&mut random(0xbb67_ae85_84ca_a73b), nodes, 12, 300, 40, Vec::new());
	let (edges, sets) = same_graph::<K, _>(&init, &Identity, &properties(0), &[2, 8]);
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

		fn step(&self, _: &(), cx: Step<'_, Self>) -> crate::Transition {
			cx.update(|next| next.0 ^= true)
		}
	}

	let recovers = [Property::recoverable("recovers", |_: &Turning| true)];
	for fingerprint in [false, true] {
		let one = || {
			let mut one = checker(Turning(false));
			one.fingerprint = fingerprint;
			one
		};
		let expected = one()
			.quotient(|_| ())
			.assume_sound()
			.with_properties(recovers.iter())
			.properties()
			.unwrap()
			.stats;
		for threads in 1..=4 {
			let report = spread(one().quotient(|_| ()).assume_sound(), threads)
				.with_properties(recovers.iter())
				.properties()
				.unwrap();
			assert_eq!((report.stats, report.stats.distinct), (expected, 1));
			let end = caught(|| {
				format!(
					"{:?}",
					spread(one(), threads)
						.with_properties(recovers.iter())
						.properties()
						.is_ok()
				)
			});
			assert!(end.contains(TOLD_APART), "{end}");
			let end = caught(|| {
				let apart = one().quotient(|turning: &Turning| turning.0).assume_sound();
				format!(
					"{:?}",
					spread(apart, threads)
						.with_properties(recovers.iter())
						.properties()
						.is_ok()
				)
			});
			assert!(end.contains(TOLD_APART), "{end}");
		}
	}
}

/// Match by `at` so only the stutter check calls the machine's `Eq`. It panics once, then
/// succeeds when the worker's level is searched again on one thread.
#[derive(Clone, Debug)]
struct PanicsInStutter {
	at: bool,
	breaks_invariant: bool,
	panic: Arc<AtomicBool>,
}

impl PartialEq for PanicsInStutter {
	fn eq(&self, other: &Self) -> bool {
		assert!(
			self.at == other.at || !self.panic.swap(false, Ordering::Relaxed),
			"eq during stutter"
		);
		self.at == other.at
	}
}

impl Eq for PanicsInStutter {}

impl Hash for PanicsInStutter {
	fn hash<H: std::hash::Hasher>(&self, hasher: &mut H) {
		self.at.hash(hasher);
	}
}

impl Machine for PanicsInStutter {
	type Event = ();

	fn events(&self, out: &mut Vec<()>) {
		out.push(());
	}

	fn step(&self, _: &(), cx: Step<'_, Self>) -> crate::Transition {
		cx.update(|next| next.at = true)
	}

	fn invariant(&self) -> Result<(), &'static str> {
		(!self.breaks_invariant || !self.at).then_some(()).ok_or("invariant")
	}
}

impl Fair for PanicsInStutter {
	type Class = ();

	fn fairness(&self, _: &(), _: &Self, _: &mut Vec<Fairness>) {}
}

#[test]
fn a_stutter_check_panic_survives_a_successful_replay() {
	let run = |breaks_invariant| {
		let init = PanicsInStutter {
			at: false,
			breaks_invariant,
			panic: Arc::new(AtomicBool::new(true)),
		};
		checker(init).parallel().quotient(|state| state.at).assume_sound()
	};
	let recovers = [Property::recoverable("recovers", |_| true)];
	let settles = [Property::settles("settles", |_| true)];
	let graph = caught(|| format!("{:?}", run(false).with_properties(recovers.iter()).properties().is_ok()));
	let live = caught(|| format!("{:?}", run(false).with_properties(settles.iter()).live().is_ok()));
	assert_eq!(graph, "panic eq during stutter");
	assert_eq!(live, "panic eq during stutter");

	// The search checks the new state's invariant before asking whether the step stutters.
	let broken = violation(run(true).with_properties(settles.iter()).live());
	assert_eq!(broken.rule, "invariant");
	assert_eq!(broken.trace().events, [()]);
	assert!(
		broken.trace().init.panic.load(Ordering::Relaxed),
		"no stutter check before admission"
	);
}

/// Neither fairness nor a predicate is ever asked of a step into a state that breaks the
/// invariant or passes a bound. A partial level may choose different ties before restarting.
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

		fn step(&self, event: &usize, cx: Step<'_, Self>) -> crate::Transition {
			let Some(to) = self.maze.spec.edges[self.maze.at as usize][*event].0 else {
				return cx.refuse();
			};
			let (next, commit) = cx.mutate();
			let next = &mut next.maze;
			(next.from, next.at) = (self.maze.at, to);
			commit.done()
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
		let calls = |result: Result<Report<Trace<Noted>>, Error<Trace<Noted>>>| {
			let mut asked = std::mem::take(&mut *init.asked.lock().unwrap());
			asked.sort_unstable();
			let took = |set: &Mutex<HashSet<_>>| std::mem::take(&mut *set.lock().unwrap());
			let stepped = took(&stepped);
			let marked = std::mem::take(&mut *marked.lock().unwrap());
			let end = match result {
				Ok(_) => "pass".to_string(),
				Err(Error::Exceeded(e)) => format!("{:?} {}", e.bound, e.trace.events.len()),
				Err(Error::Violation(v)) => format!("{} {}", v.rule, v.trace().events.len()),
				Err(Error::Uncovered(_)) => unreachable!("no goals"),
				Err(Error::Vacuous(_)) => unreachable!("only unconditional properties"),
			};
			(end, asked, marked, stepped)
		};
		let expected = calls(one().with_properties(properties.iter()).live());
		let got = calls(spread(one(), 1 + round % 8).with_properties(properties.iter()).live());
		assert_eq!(got.0, expected.0, "{:?}", init.maze.spec);
		if expected.0 == "pass" {
			assert_eq!(got.1, expected.1);
			assert_eq!(got.2, expected.2);
			assert_eq!(got.3, expected.3);
		}
		let mut distance = vec![usize::MAX; nodes as usize];
		distance[0] = 0;
		let mut queue = std::collections::VecDeque::from([0]);
		while let Some(i) = queue.pop_front() {
			for to in init.maze.spec.edges[i].iter().filter_map(|(to, _)| *to) {
				let to = to as usize;
				if distance[to] == usize::MAX {
					distance[to] = distance[i] + 1;
					queue.push_back(to);
				}
			}
		}
		let valid = |at: u32| {
			let node = Maze {
				at,
				..init.maze.clone()
			};
			assert!(node.invariant().is_ok());
			assert!(depth.is_none_or(|d| distance[at as usize] <= d));
			assert!(states.is_none_or(|s| distance[at as usize] < s));
		};
		for &at in &got.2 {
			valid(at);
		}
		for &(source, event) in &got.1 {
			let to = init.maze.spec.edges[source as usize][event].0.unwrap();
			assert_ne!(source, to);
			valid(to);
			assert!(got.3.contains(&(source, to)));
		}
		broken += usize::from(expected.0.contains("invariant"));
		if states.is_some() || depth.is_some() {
			bounded += 1;
		}
		for &(before, after) in &got.3 {
			assert_ne!(before, after);
			valid(after);
		}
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
		let report = late().with_properties(settles(64)).live().unwrap();
		assert_eq!(report.stats.distinct, 64);
		assert_eq!(report.witness("two").unwrap().events, [1]);
		assert!(violation(late().with_properties(settles(63)).live()).is_lasso());
		let early = spread(checker(fan(vec![(Fault::InGoal, 1)])), threads);
		assert_eq!(
			caught(|| ended(early.cover("two", two).with_properties(settles(64)).live())),
			"panic klaw: goal \"two\" panicked after events [0]: InGoal 1"
		);
	}
}

/// Two workers label steps with new classes at once. The second panics in a class callback under
/// the lock on the shared classes, and unwinds past the lock only once the first has labeled a
/// step since. The first must go on, as its own panic could hide the real one.
#[test]
fn a_panicking_class_leaves_its_siblings_running() {
	use std::thread::{self, ThreadId};

	#[derive(Clone, Copy, Debug, PartialEq, Eq)]
	enum Call {
		Clone,
		Eq,
		Hash,
		Strength,
	}

	#[derive(Debug)]
	struct Race {
		/// The first worker, which also searches again after the panic.
		first: ThreadId,
		call: Call,
		/// The call panics once, on the second worker.
		armed: AtomicBool,
		/// The first worker has claimed states of the wide level, which the second waits for.
		claimed: AtomicBool,
		/// The second worker has let go of the lock.
		unwound: AtomicBool,
		/// The first worker began a step at the wide level, then another.
		began: AtomicBool,
		labeled: AtomicBool,
		first_panicked: AtomicBool,
	}

	impl Race {
		fn fires(&self, call: Call) -> bool {
			self.call == call && thread::current().id() != self.first && self.armed.swap(false, Ordering::SeqCst)
		}

		fn panics(&self, call: Call) {
			if self.fires(call) {
				resume_unwind(Box::new(format!("class {call:?}")));
			}
		}
	}

	fn wait(ready: impl Fn() -> bool) {
		while !ready() {
			thread::yield_now();
		}
	}

	struct Class(u32, Arc<Race>);

	impl Clone for Class {
		fn clone(&self) -> Self {
			self.1.panics(Call::Clone);
			Self(self.0, self.1.clone())
		}
	}

	impl PartialEq for Class {
		fn eq(&self, other: &Self) -> bool {
			self.1.panics(Call::Eq);
			self.0 == other.0
		}
	}

	impl Eq for Class {}

	impl Hash for Class {
		fn hash<H: std::hash::Hasher>(&self, hasher: &mut H) {
			self.1.panics(Call::Hash);
			self.0.hash(hasher);
		}
	}

	impl std::fmt::Debug for Class {
		fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
			self.0.fmt(f)
		}
	}

	impl Drop for Class {
		fn drop(&mut self) {
			let race = &self.1;
			if !thread::panicking() || race.labeled.load(Ordering::SeqCst) {
				return;
			}
			if thread::current().id() == race.first {
				race.first_panicked.store(true, Ordering::SeqCst);
			} else {
				race.unwound.store(true, Ordering::SeqCst);
				wait(|| race.labeled.load(Ordering::SeqCst) || race.first_panicked.load(Ordering::SeqCst));
			}
		}
	}

	/// 0 steps to each of the others, and each steps back.
	#[derive(Clone, Debug)]
	struct Fan(u32, Arc<Race>);

	impl PartialEq for Fan {
		fn eq(&self, other: &Self) -> bool {
			self.0 == other.0
		}
	}

	impl Eq for Fan {}

	impl Hash for Fan {
		fn hash<H: std::hash::Hasher>(&self, hasher: &mut H) {
			self.0.hash(hasher);
		}
	}

	impl Machine for Fan {
		type Event = u32;

		fn events(&self, out: &mut Vec<u32>) {
			if self.0 == 0 {
				out.extend(1..=64);
				return;
			}
			if thread::current().id() == self.1.first {
				self.1.claimed.store(true, Ordering::SeqCst);
				wait(|| self.1.unwound.load(Ordering::SeqCst));
			} else {
				// Or it could claim every state before the first worker starts, leaving that one no
				// step to label, and then wait for it forever.
				wait(|| self.1.claimed.load(Ordering::SeqCst));
			}
			out.push(0);
		}

		fn step(&self, event: &u32, cx: Step<'_, Self>) -> crate::Transition {
			cx.update(|next| next.0 = *event)
		}
	}

	impl Fair for Fan {
		type Class = Class;

		fn fairness(&self, _: &u32, _: &Self, out: &mut Vec<Fairness<Class>>) {
			let race = &self.1;
			if self.0 != 0 && thread::current().id() == race.first && race.began.swap(true, Ordering::SeqCst) {
				race.labeled.store(true, Ordering::SeqCst);
			}
			out.push(if race.fires(Call::Strength) {
				Fairness::Strong(Class(0, race.clone()))
			} else {
				Fairness::Weak(Class(self.0, race.clone()))
			});
		}
	}

	for call in [Call::Clone, Call::Eq, Call::Hash, Call::Strength] {
		for _ in 0..if cfg!(miri) { 1 } else { 16 } {
			let race = Arc::new(Race {
				first: thread::current().id(),
				call,
				armed: AtomicBool::new(true),
				claimed: AtomicBool::new(false),
				unwound: AtomicBool::new(false),
				began: AtomicBool::new(false),
				labeled: AtomicBool::new(false),
				first_panicked: AtomicBool::new(false),
			});
			let settles = [Property::settles("settles", |_| true)];
			let fan = spread(checker(Fan(0, race.clone())), 2);
			let end = caught(|| format!("{:?}", fan.with_properties(settles.iter()).live().is_ok()));
			assert!(
				!race.first_panicked.load(Ordering::SeqCst),
				"{call:?} poisoned the other worker"
			);
			assert!(race.labeled.load(Ordering::SeqCst), "the first worker went on");
			assert_eq!(
				end,
				match call {
					Call::Strength => "panic `fairness` promises class 0 both weak and strong fairness".to_string(),
					_ => format!("panic class {call:?}"),
				}
			);
		}
	}
}

/// Stop [`Classes::add`] at each call it makes of a class in turn. It adds nothing until it
/// returns, so the next to take the lock reads every class at its own strength.
#[test]
fn a_class_that_panics_is_never_half_added() {
	use std::cell::Cell;

	/// A class and how many more calls it answers.
	#[derive(Debug)]
	struct Class<'a>(usize, &'a Cell<usize>);

	impl Class<'_> {
		fn call(&self) {
			let Some(left) = self.1.get().checked_sub(1) else {
				resume_unwind(Box::new("class"));
			};
			self.1.set(left);
		}
	}

	impl Clone for Class<'_> {
		fn clone(&self) -> Self {
			self.call();
			Self(self.0, self.1)
		}
	}

	impl PartialEq for Class<'_> {
		fn eq(&self, other: &Self) -> bool {
			self.call();
			self.0 == other.0
		}
	}

	impl Eq for Class<'_> {}

	impl Hash for Class<'_> {
		fn hash<H: std::hash::Hasher>(&self, hasher: &mut H) {
			self.call();
			self.0.hash(hasher);
		}
	}

	let calls = Cell::new(usize::MAX);
	let strength = |class: usize| class.is_multiple_of(3);
	let mut classes = Classes::new();
	let mut strong = Vec::new();
	let mut panics = 0;
	for class in 0..2 * FEW {
		for allowed in 0.. {
			calls.set(allowed);
			let added = catch_unwind(AssertUnwindSafe(|| {
				classes.add(Class(class, &calls), strength(class), &mut strong)
			}));
			calls.set(usize::MAX);
			let met = class + usize::from(added.is_ok());
			assert_eq!((strong.len(), classes.index.len()), (met, met));
			assert_eq!(classes.few.len(), met.min(FEW));
			for known in 0..=class {
				let found = classes.known(&Class(known, &calls), strength(known), &strong);
				assert_eq!(found, (known < met).then_some(known));
			}
			if let Ok(index) = added {
				assert_eq!(index, class);
				break;
			}
			panics += 1;
		}
	}
	// At least the hash of each, and the clone of each of the first few.
	assert!(panics >= 3 * FEW, "{panics}");
}

/// Threads race to number the classes, each state of the wide level naming them in another order,
/// yet the one lasso there is always reads the same: by step, then by name.
#[test]
fn lasso_fairness_reads_the_same_on_any_threads() {
	const WIDE: u32 = 64;
	const GOAL: u32 = WIDE + 1;
	const BACK: u32 = WIDE + 2;
	let weak = |classes: &[u32]| classes.iter().map(|&class| Fairness::Weak(class)).collect::<Vec<_>>();
	// The cycle goes 0, 1, `BACK`. Every other state only reaches the goal.
	let mut edges: Vec<Vec<Edge>> = vec![(1..=WIDE).map(|to| (Some(to), Vec::new())).collect()];
	for at in 1..=WIDE {
		let mut classes = [19, 18, 17, 16, 15, 14, 13, 12, 11, 10, 9, 8];
		classes.rotate_left(at as usize % 12);
		let mut promises = weak(&classes);
		if at == 1 {
			// Enabled at 1 alone, so disabled elsewhere on the cycle.
			promises = weak(&[13, 9, 11]);
		} else {
			promises.push(Fairness::Strong(20 + at % 3));
		}
		let mut out = vec![(Some(GOAL), promises)];
		if at == 1 {
			out.push((Some(BACK), weak(&[18, 8])));
		}
		edges.push(out);
	}
	edges.push(Vec::new());
	edges.push(vec![(Some(0), weak(&[12, 10]))]);
	let init = Maze {
		at: 0,
		from: 0,
		spec: Arc::new(Spec {
			edges,
			faults: Vec::new(),
		}),
	};
	let eventually = [Property::eventually("goal", |maze: &Maze| maze.at == GOAL)];
	let one = violation(checker(init.clone()).with_properties(eventually.iter()).live());
	let fairness = one.lasso_fairness().unwrap();
	assert_eq!(
		fairness.to_string(),
		"taken Weak(18), Weak(8), Weak(10), Weak(12); \
		 disabled Weak(11) at step 0, Weak(13) at step 0, Weak(9) at step 0; \
		 never enabled: Weak(14), Weak(15), Weak(16), Weak(17), Weak(19), Strong(20), Strong(21), Strong(22)"
	);
	for round in 0..if cfg!(miri) { 4 } else { 200 } {
		let many = spread(checker(init.clone()), 2 + round % 7);
		let many = violation(many.with_properties(eventually.iter()).live());
		assert_eq!(many.lasso_fairness(), Some(fairness));
		assert_eq!(many.to_string(), one.to_string());
	}
}

/// The analysis reports no cycle that starves a strong class, so explaining one is a bug to show.
#[test]
#[should_panic = "a fair cycle cannot starve a strong class"]
fn a_starved_strong_class_is_never_explained_away() {
	let mut graph = StateGraph::new(0);
	let mut classes = Classes::new();
	classes.add(0, true, &mut graph.strong);
	for edges in [&[(1, &[][..]), (2, &[0])][..], &[(0, &[])], &[]] {
		graph.state();
		for &(to, taken) in edges {
			graph.edge(to, taken);
		}
	}
	graph.end();
	lasso_fairness(&graph, 0, &[], &[0, 2], 0, &classes);
}
