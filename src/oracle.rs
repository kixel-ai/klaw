//! Safety verdicts checked against every small graph, independently of klaw's search: a plain
//! breadth-first walk of each graph's edge list orders its nodes, and the verdict, broken rule,
//! shortest depth, and admitted counts follow from that order. Parallel traces may break ties differently.

use std::borrow::Cow;
use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;

#[path = "../tests/common/safety.rs"]
mod safety;
use safety::*;

use crate::tests::{SHARDS, shards, spread};
use crate::{Bound, Counterexample, Error, Exceeded, Property, Report, Stats, Trace, checker};

/// Two branches meet at 3, from which only 2 and 3 are reachable. At 1 a step
/// swaps copies, so a deadline can expire there, replaying a renamed event on
/// each swap. Spread the two branches over workers even on this small graph.
#[test]
fn canonical_properties_replay_shortest_violations() {
	let graph = Arc::new(Graph {
		edges: vec![(0, 1, 0), (0, 2, 0), (1, 1, 1), (1, 3, 0), (2, 3, 0), (3, 2, 0)],
		invariant: 0,
		quiet: 0,
		step: false,
		transition: false,
		goal: 0,
		flips: 1 << 2,
		idle: false,
	});
	let at = |node| move |s: &Walk| s.at == node;
	// Each row has just one shortest violating sequence of nodes after the root.
	for (property, expected) in [
		(Property::recoverable("back", at(1)), &[2][..]),
		(Property::can_reach("return", at(2), at(1)), &[2]),
		(Property::recoverable_within("near", 1, at(2)), &[1]),
		(Property::can_reach_within("hop", 1, at(1), at(2)), &[1]),
		(Property::eventually_within("join", 3, at(3)), &[1, 1, 1]),
		(Property::leads_to_within("leave", 3, at(1), at(3)), &[1, 1, 1, 1]),
		(Property::once("once", at(3), at(1)), &[2, 3]),
		(Property::historically("always", at(3), |s| s.at != 2), &[2, 3]),
		(Property::since("since", at(3), |s| s.at != 1, at(0)), &[1, 3]),
	] {
		let properties = &[property];
		for fingerprint in [false, true] {
			let plain = || {
				let checker = checker(Walk::new(&graph)).audit();
				if fingerprint { checker.fingerprint() } else { checker }
			};
			let reduced = || plain().canonical(|s: &Walk| s.at);
			for result in [
				plain()
					.with_properties(properties[0].clone(), properties.iter().skip(1).cloned())
					.properties(),
				spread(plain(), 2)
					.with_properties(properties[0].clone(), properties.iter().skip(1).cloned())
					.properties(),
				reduced()
					.with_properties(properties[0].clone(), properties.iter().skip(1).cloned())
					.properties(),
				spread(reduced(), 2)
					.with_properties(properties[0].clone(), properties.iter().skip(1).cloned())
					.properties(),
			] {
				let violation = crate::tests::violation(result);
				assert_eq!(violation.rule, properties[0].name);
				assert!(!violation.is_lasso());
				let trace = violation.trace();
				walk(&graph, trace);
				let nodes: Vec<_> = graph.taken(&trace.events).iter().map(|&e| graph.edges[e].1).collect();
				assert_eq!(nodes, expected, "{}", violation.rule);
			}
		}
	}
}

/// What a goal is asked of.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Goal {
	State,
	/// Only a node no edge leaves.
	Quiet,
	/// An edge into the node, if it emits [`BAD`].
	Step,
}

const GOALS: [Goal; 3] = [Goal::State, Goal::Quiet, Goal::Step];

/// The reachable nodes in breadth-first order, each node's edges taken in order, with each
/// node's distance from node 0 and the edge first reaching it.
struct Order {
	nodes: Vec<u8>,
	depth: [usize; NODES as usize],
	via: [Option<usize>; NODES as usize],
}

impl Order {
	fn new(graph: &Graph) -> Self {
		let mut order = Self {
			nodes: vec![0],
			depth: [0; NODES as usize],
			via: [None; NODES as usize],
		};
		let mut next = 0;
		while let Some(&node) = order.nodes.get(next) {
			next += 1;
			for edge in graph.out(node) {
				let to = graph.edges[edge].1;
				if !order.nodes.contains(&to) {
					order.depth[to as usize] = order.depth[node as usize] + 1;
					order.via[to as usize] = Some(edge);
					order.nodes.push(to);
				}
			}
		}
		order
	}

	fn depth(&self, node: u8) -> usize {
		self.depth[node as usize]
	}

	/// The edges first reaching `node`, from node 0.
	fn path(&self, graph: &Graph, mut node: u8) -> Vec<usize> {
		let mut path = Vec::new();
		while let Some(edge) = self.via[node as usize] {
			path.push(edge);
			node = graph.edges[edge].0;
		}
		path.reverse();
		path
	}

	/// The path to the first of the first `count` nodes `holds` of.
	fn state(&self, graph: &Graph, count: usize, holds: impl Fn(u8) -> bool) -> Option<Vec<usize>> {
		let node = self.nodes[..count].iter().copied().find(|&node| holds(node))?;
		Some(self.path(graph, node))
	}

	/// The path ending with the first edge `holds` of, taking each of `nodes` in order.
	fn step(&self, graph: &Graph, nodes: &[u8], holds: impl Fn(usize) -> bool) -> Option<Vec<usize>> {
		let edge = nodes
			.iter()
			.flat_map(|&node| graph.out(node))
			.find(|&edge| holds(edge))?;
		let mut path = self.path(graph, graph.edges[edge].0);
		path.push(edge);
		Some(path)
	}

	fn position(&self, node: u8) -> usize {
		self.nodes.iter().position(|&n| n == node).expect("reachable")
	}

	/// The counts of a search that expands the first `count` nodes and admits no other.
	fn stats(&self, graph: &Graph, count: usize) -> Stats {
		let admitted = &self.nodes[..count];
		// After expanding the node at each position, the nodes admitted so far less those
		// expanded wait in the queue.
		let parents: Vec<usize> = self.nodes[1..]
			.iter()
			.map(|&node| self.position(graph.edges[self.via[node as usize].expect("reached")].0))
			.collect();
		let waiting = (0..count).map(|expanded| {
			let admitted = 1 + parents.iter().filter(|&&parent| parent <= expanded).count();
			admitted.min(count) - (expanded + 1)
		});
		// One thread expands the copy the first path to a node leads to.
		let copy = |node| {
			let path = self.path(graph, node);
			path.into_iter().fold(0, |copy, edge| graph.turn(copy, edge))
		};
		let idles = |node| usize::from(graph.idles(copy(node), node));
		let generated = admitted.iter().map(|&node| graph.out(node).count() + idles(node)).sum();
		Stats {
			distinct: count,
			generated,
			depth: self.depth(admitted[count - 1]),
			queue: waiting.fold(1, usize::max),
			// Every admitted node is offered every edge, and refuses those leaving another node.
			refused: count * (graph.edges.len() + usize::from(graph.idle)) - generated,
			// Every admitted node is expanded, and is quiet where no edge leaves it.
			quiet: admitted.iter().filter(|&&node| graph.stuck(node)).count(),
		}
	}

	/// The nodes of the first `count` at each distance, through the farthest.
	fn levels(&self, count: usize) -> Vec<usize> {
		let admitted = &self.nodes[..count];
		let mut levels = vec![0; self.depth(admitted[count - 1]) + 1];
		for &node in admitted {
			levels[self.depth(node)] += 1;
		}
		levels
	}

	/// The most nodes at one distance, which a passing search on several threads reports as
	/// its queue.
	fn widest(&self) -> usize {
		let mut levels = [0; NODES as usize];
		for &node in &self.nodes {
			levels[self.depth(node)] += 1;
		}
		levels.into_iter().max().expect("a level")
	}
}

/// The nodes a bounded search admits, a prefix of the order, and the first step past them.
struct Admitted {
	count: usize,
	past: Option<Past>,
}

struct Past {
	bound: Bound,
	/// The distance of the node the step leaves.
	level: usize,
	/// The path to the first node left out.
	events: Vec<usize>,
}

impl Admitted {
	/// What a search admits under `limits`, of which the state bound is not zero.
	fn new(graph: &Graph, order: &Order, limits: Limits) -> Self {
		let shallow = order
			.nodes
			.iter()
			.filter(|&&node| limits.depth.is_none_or(|d| order.depth(node) <= d))
			.count();
		let count = shallow.min(limits.states.unwrap_or(usize::MAX));
		let past = order.nodes.get(count).map(|&first| Past {
			// A step past both bounds at once reports the state bound.
			bound: match limits.states {
				Some(n) if n == count => Bound::States(n),
				_ => Bound::Depth(limits.depth.expect("a bound left the node out")),
			},
			level: order.depth(first) - 1,
			events: order.path(graph, first),
		});
		Self { count, past }
	}
}

/// What a search must report.
#[derive(Debug)]
enum Expected {
	/// With the counts one thread reports, and the queue several do.
	Pass {
		stats: Stats,
		widest: usize,
	},
	/// Exactly this rule, by the first of the shortest traces in breadth-first order.
	Broken {
		rule: &'static str,
		events: Vec<usize>,
	},
	/// Exactly the first shortest trace to a goal, in offer order.
	Found(Vec<usize>),
	Unreachable,
	/// Exactly this bound, these counts and levels, and this path to the first node past the
	/// bound.
	Exceeded {
		bound: Bound,
		stats: Stats,
		levels: Vec<usize>,
		events: Vec<usize>,
	},
}

/// A state bound of zero leaves out the initial state, so nothing is checked.
fn nothing_admitted() -> Expected {
	Expected::Exceeded {
		bound: Bound::States(0),
		stats: Stats {
			distinct: 0,
			generated: 0,
			depth: 0,
			queue: 0,
			refused: 0,
			quiet: 0,
		},
		levels: vec![0],
		events: Vec::new(),
	}
}

fn exceeded(graph: &Graph, order: &Order, count: usize, past: Past) -> Expected {
	Expected::Exceeded {
		bound: past.bound,
		stats: order.stats(graph, count),
		levels: order.levels(count),
		events: past.events,
	}
}

fn expect_check(graph: &Graph, order: &Order, limits: Limits) -> Expected {
	if limits.states == Some(0) {
		return nothing_admitted();
	}
	let Admitted { count, past } = Admitted::new(graph, order, limits);
	// Each broken rule's trace length; whether a quiet node breaks it, which at one length is
	// checked after every step out of the level above; and the edge breaking it, as its source's
	// place in the order then its own, where a step's rules come before the state it admits.
	let mut broken = Vec::new();
	for (position, &node) in order.nodes[..count].iter().enumerate() {
		let depth = order.depth(node);
		if bit(graph.invariant, node) {
			let via = order.via[node as usize].map(|edge| (order.position(graph.edges[edge].0), edge));
			broken.push(((depth, false, via, true), "invariant", order.path(graph, node)));
		}
		if graph.stuck(node) && bit(graph.quiet, node) {
			broken.push((
				(depth, true, Some((position, 0)), false),
				"quiet",
				order.path(graph, node),
			));
		}
		// Steps out of the level that passes a bound are checked, even into nodes left out;
		// those out of a deeper level are not, as a node left out may break a rule sooner.
		if past.as_ref().is_none_or(|past| depth <= past.level) {
			for edge in graph.out(node) {
				if let Some(rule) = graph.breaks(edge) {
					let mut events = order.path(graph, node);
					events.push(edge);
					broken.push(((depth + 1, false, Some((position, edge)), false), rule, events));
				}
			}
		}
	}
	if let Some((_, rule, events)) = broken.into_iter().min_by_key(|&(key, ..)| key) {
		return Expected::Broken { rule, events };
	}
	match past {
		Some(past) => exceeded(graph, order, count, past),
		None => Expected::Pass {
			stats: order.stats(graph, count),
			widest: order.widest(),
		},
	}
}

fn expect_find(graph: &Graph, order: &Order, limits: Limits, goal: Goal) -> Expected {
	if limits.states == Some(0) {
		return nothing_admitted();
	}
	let Admitted { count, past } = Admitted::new(graph, order, limits);
	let found = match goal {
		Goal::State => order.state(graph, count, |node| bit(graph.goal, node)),
		Goal::Quiet => order.state(graph, count, |node| bit(graph.goal, node) && graph.stuck(node)),
		Goal::Step => {
			// As for the transition rule: steps out of the level that passes a bound count, even
			// into nodes left out, but none out of a deeper level.
			let asked = |&&node: &&u8| past.as_ref().is_none_or(|past| order.depth(node) <= past.level);
			let asked: Vec<u8> = order.nodes[..count].iter().filter(asked).copied().collect();
			order.step(graph, &asked, |edge| graph.step_goal(edge))
		}
	};
	match (found, past) {
		(Some(events), _) => Expected::Found(events),
		(None, Some(past)) => exceeded(graph, order, count, past),
		(None, None) => Expected::Unreachable,
	}
}

/// What a search reported.
enum Got {
	Pass(Stats),
	Broken(Cow<'static, str>, Trace<Walk>),
	Found(Trace<Walk>),
	Unreachable,
	Exceeded(Box<Exceeded<Trace<Walk>>>),
}

impl Got {
	fn check(result: Result<Report<Trace<Walk>>, Error<Trace<Walk>>>) -> Self {
		match result {
			Ok(report) => Self::Pass(report.stats),
			Err(Error::Violation(violation)) => {
				let Counterexample::Trace(trace) = violation.path else {
					panic!("a rule broken with a cycle");
				};
				Self::Broken(violation.rule, trace)
			}
			Err(Error::Uncovered(uncovered)) => {
				assert_eq!(uncovered.missing, NEVER);
				Self::Pass(uncovered.stats)
			}
			Err(Error::Exceeded(exceeded)) => Self::Exceeded(exceeded),
			Err(Error::Vacuous(_)) => unreachable!("no conditional properties"),
		}
	}

	fn find(result: Result<Option<Trace<Walk>>, Box<Exceeded<Trace<Walk>>>>) -> Self {
		match result {
			Ok(Some(trace)) => Self::Found(trace),
			Ok(None) => Self::Unreachable,
			Err(exceeded) => Self::Exceeded(exceeded),
		}
	}
}

impl fmt::Debug for Got {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		match self {
			Self::Pass(stats) => write!(f, "pass {stats:?}"),
			Self::Broken(rule, trace) => write!(f, "{rule} {:?}", trace.events),
			Self::Found(trace) => write!(f, "found {:?}", trace.events),
			Self::Unreachable => write!(f, "unreachable"),
			Self::Exceeded(exceeded) => write!(
				f,
				"{:?} {:?} {:?} {:?}",
				exceeded.bound, exceeded.stats, exceeded.levels, exceeded.trace.events
			),
		}
	}
}

/// Walk `trace` along the graph, checking each step is an edge out of the node it is at and
/// that klaw's replay reaches the same nodes with the edges' outputs; the node reached.
fn walk(graph: &Graph, trace: &Trace<Walk>) -> u8 {
	assert_eq!(trace.init.at, 0);
	let mut at = 0;
	let steps = trace.replay().steps();
	assert_eq!(steps.len(), trace.events.len());
	for ((&event, edge), step) in trace.events.iter().zip(graph.taken(&trace.events)).zip(&steps) {
		let (from, to, tag) = graph.edges[edge];
		assert_eq!(from, at, "edge {edge} does not leave {at}");
		at = to;
		assert_eq!(
			(step.event, step.state.at, &step.outputs[..]),
			(event, to, &[tag.to_string()][..])
		);
	}
	at
}

/// Assert a search on several threads (`threaded`) or one reported `expected`.
fn compare(graph: &Graph, expected: &Expected, got: Got, threaded: bool, goal: Option<Goal>) {
	match (expected, &got) {
		(Expected::Pass { stats, widest }, Got::Pass(got)) => {
			let queue = if threaded { *widest } else { stats.queue };
			let mut stats = Stats { queue, ..*stats };
			if threaded && graph.idle {
				// The copy of each node a thread reaches first may differ, and so whether it idles.
				let offered = |stats: &Stats| stats.generated + stats.refused;
				assert_eq!(offered(got), offered(&stats));
				assert!(got.generated.abs_diff(stats.generated) <= stats.distinct - stats.quiet);
				(stats.generated, stats.refused) = (got.generated, got.refused);
			}
			assert_eq!(*got, stats);
		}
		(Expected::Broken { rule, events }, Got::Broken(got, trace)) => {
			let at = walk(graph, trace);
			let taken = graph.taken(&trace.events);
			assert_eq!(taken.len(), events.len());
			match got.as_ref() {
				"invariant" => assert!(bit(graph.invariant, at)),
				"quiet" => assert!(bit(graph.quiet, at) && graph.stuck(at)),
				other => assert_eq!(graph.breaks(*taken.last().unwrap()), Some(other)),
			}
			if !threaded {
				assert_eq!((got.as_ref(), &taken), (*rule, events));
			}
		}
		(Expected::Found(events), Got::Found(trace)) => {
			let at = walk(graph, trace);
			let taken = graph.taken(&trace.events);
			assert_eq!(taken.len(), events.len());
			match goal.unwrap() {
				Goal::State => assert!(bit(graph.goal, at)),
				Goal::Quiet => assert!(bit(graph.goal, at) && graph.stuck(at)),
				Goal::Step => assert!(graph.step_goal(*taken.last().unwrap())),
			}
			if !threaded {
				assert_eq!(&taken, events, "not the first shortest witness");
			}
		}
		(Expected::Unreachable, Got::Unreachable) => {}
		(
			Expected::Exceeded {
				bound,
				stats,
				levels,
				events,
			},
			Got::Exceeded(got),
		) => {
			let at = walk(graph, &got.trace);
			assert_eq!(
				(got.bound, &got.levels, got.trace.events.len()),
				(*bound, levels, events.len())
			);
			if threaded {
				assert_eq!(got.stats.distinct, stats.distinct);
				assert_eq!(got.stats.depth, stats.depth);
				assert_eq!(got.stats.quiet, stats.quiet);
				assert_eq!(got.stats.generated + got.stats.refused, stats.generated + stats.refused);
				if !graph.idle {
					assert_eq!(got.stats.generated, stats.generated);
				}
				assert!(Order::new(graph).position(at) >= stats.distinct);
			} else {
				assert_eq!((got.stats, &graph.taken(&got.trace.events)), (*stats, events));
			}
		}
		_ => panic!("got {got:?}"),
	}
}

/// A label for the coverage tally.
fn kind(expected: &Expected, past: bool) -> String {
	let kind = match expected {
		Expected::Pass { .. } => "pass".to_string(),
		Expected::Broken { rule, events } if events.is_empty() => format!("{rule} at 0"),
		Expected::Broken { rule, .. } => rule.to_string(),
		Expected::Found(events) if events.is_empty() => "found at 0".to_string(),
		Expected::Found(_) => "found".to_string(),
		Expected::Unreachable => "unreachable".to_string(),
		// Always past a bound.
		Expected::Exceeded { bound, .. } => return format!("{bound:?}").split('(').next().expect("a name").to_string(),
	};
	if past { format!("{kind} past a bound") } else { kind }
}

// Tests for each shape, so that they run at once.

fn safety_verdicts_match_tiny_graphs(shard: usize) {
	safety_verdicts(Shape::Plain, shard);
}

shards!(safety_verdicts_match_tiny_graphs);

fn canonical_verdicts_match_tiny_graphs(shard: usize) {
	safety_verdicts(Shape::Mirrored, shard);
}

shards!(canonical_verdicts_match_tiny_graphs);

fn quotient_verdicts_match_tiny_graphs(shard: usize) {
	safety_verdicts(Shape::Idling, shard);
}

shards!(quotient_verdicts_match_tiny_graphs);

/// Every small graph with drawn rules, goals, and bounds: `check` and `find`, on one thread and
/// on several each spreading a level over all of them, by fingerprint and exactly, report what
/// the graph's breadth-first order says they must, however many copies of it a key merges.
fn safety_verdicts(shape: Shape, shard: usize) {
	let mut seen = HashMap::<String, usize>::new();
	// Passes that a key makes shorter, and those that count an idle step.
	let (mut merged, mut idled) = (0, 0);
	for (index, graph, turn, limits) in graphs(shape) {
		if index % SHARDS != shard {
			continue;
		}
		let order = Order::new(&graph);
		let check = expect_check(&graph, &order, limits);
		let finds = GOALS.map(|goal| (goal, expect_find(&graph, &order, limits, goal)));
		let past = limits.states != Some(0) && Admitted::new(&graph, &order, limits).past.is_some();
		*seen.entry(kind(&check, past)).or_default() += 1;
		for (goal, find) in &finds {
			*seen.entry(format!("{goal:?} {}", kind(find, past))).or_default() += 1;
		}

		let at = |walk: &Walk| bit(walk.graph.goal, walk.at);
		let into = |walk: &Walk, event: &usize, _: &Walk| {
			walk.edge(*event).is_some_and(|(edge, _)| walk.graph.step_goal(edge))
		};
		let node = |walk: &Walk| walk.at;
		// The two kinds of checker share no type, so each search is written once here.
		macro_rules! compare_all {
			($checker:expr, $threaded:expr, $finds:expr) => {{
				let checker = || $checker;
				compare(&graph, &check, Got::check(checker().check()), $threaded, None);
				let covered = checker()
					.cover(NEVER[0], |_| false)
					.cover_quiet(NEVER[1], |_| false)
					.cover_step(NEVER[2], |_, _, _| false)
					.check();
				assert!(covered.is_err());
				compare(&graph, &check, Got::check(covered), $threaded, None);
				for (goal, find) in $finds {
					let got = match goal {
						Goal::State => checker().find(at),
						Goal::Quiet => checker().find_quiet(at),
						Goal::Step => checker().find_step(into),
					};
					compare(&graph, find, Got::find(got), $threaded, Some(*goal));
				}
			}};
		}
		if let Expected::Pass { stats, .. } = &check {
			// Without a key or bounds, which may leave a copy out.
			let whole = checker(Walk::new(&graph)).check().expect("a pass").stats;
			merged += usize::from(whole.distinct > stats.distinct);
			let steps = order.nodes.iter().map(|&node| graph.out(node).count()).sum();
			idled += usize::from(stats.generated > steps);
		}
		for exact in [false, true] {
			let one = || {
				let mut one = checker(Walk::new(&graph));
				one.fingerprint = !exact;
				one.bounds.states = limits.states;
				one.bounds.depth = limits.depth;
				one
			};
			let context = || format!("{:?} {limits:?} exact {exact}", graph_context(&graph));
			let run = |threads: Option<usize>| {
				let finds = match threads {
					Some(threads) if threads > 1 => &finds[turn..=turn],
					_ => &finds[..],
				};
				match (shape, threads) {
					(Shape::Plain, None) => compare_all!(one(), false, finds),
					(Shape::Plain, Some(n)) => compare_all!(spread(one(), n), true, finds),
					(Shape::Mirrored, None) => {
						compare_all!(one().canonical(node).assume_sound(), false, finds);
						compare_all!(one().canonical(node).audit(), false, finds);
					}
					(Shape::Mirrored, Some(n)) => {
						compare_all!(spread(one().canonical(node).assume_sound(), n), true, finds)
					}
					(Shape::Idling, None) => {
						compare_all!(one().quotient(node).assume_sound(), false, finds);
						compare_all!(one().quotient(node).audit(), false, finds);
					}
					(Shape::Idling, Some(n)) => {
						compare_all!(spread(one().quotient(node).assume_sound(), n), true, finds)
					}
				}
			};
			for threads in [None, Some(1), Some(3)] {
				let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run(threads)));
				if let Err(panic) = result {
					eprintln!("{threads:?} threads: {}", context());
					std::panic::resume_unwind(panic);
				}
			}
		}
	}
	for kind in [
		"pass",
		"invariant at 0",
		"quiet at 0",
		"invariant",
		"step",
		"transition",
		"quiet",
		"invariant past a bound",
		"step past a bound",
		"transition past a bound",
		"quiet past a bound",
		"States",
		"Depth",
		"State found at 0",
		"State found",
		"State unreachable",
		"State found past a bound",
		"State States",
		"State Depth",
		"Quiet found at 0",
		"Quiet found",
		"Quiet unreachable",
		"Quiet found past a bound",
		"Step found",
		"Step unreachable",
		"Step found past a bound",
		"Step States",
		"Step Depth",
	] {
		assert!(seen.get(kind).is_some_and(|&n| n >= 10 / SHARDS), "{kind}: {seen:?}");
	}
	assert_eq!(merged >= 200 / SHARDS, shape != Shape::Plain, "{merged} merged");
	assert_eq!(idled >= 200 / SHARDS, shape == Shape::Idling, "{idled} idled");
}

/// A graph as its edges and rule masks, for a failure message.
fn graph_context(graph: &Graph) -> String {
	format!(
		"edges {:?} invariant {:#b} quiet {:#b} step {} transition {} goal {:#b} flips {:#b} idle {}",
		graph.edges, graph.invariant, graph.quiet, graph.step, graph.transition, graph.goal, graph.flips, graph.idle
	)
}

/// Every small graph: a passing check or liveness run with goals of every kind, on one thread
/// and several, by fingerprint, exactly, and by a key, replays each goal's shortest
/// witness (in offer order on a serial search), or names every goal missed and how far the rest are.
fn coverage_matches_offer_order(shard: usize) {
	let (mut covered, mut uncovered, mut revisits) = (0, 0, 0);
	let mut threaded = [0; 4];
	for (turn, graph, mirrored) in coverage_graphs().skip(shard).step_by(SHARDS) {
		let order = Order::new(&graph);
		let state = |holds: &dyn Fn(u8) -> bool| order.state(&graph, order.nodes.len(), holds);
		let step = |holds: &dyn Fn(usize) -> bool| order.step(&graph, &order.nodes, holds);
		// A few subsets, so that some leave no goal missing.
		let all = [
			("root", state(&|_| true)),
			("away", state(&|node| node != 0)),
			("quiet", state(&|node| graph.stuck(node))),
			("quiet two", state(&|node| graph.stuck(node) && node == 2)),
			("step", step(&|_| true)),
			// Never the step that first reaches a state.
			("back", step(&|edge| graph.edges[edge].1 == 0)),
			// Told from a parallel edge between the same nodes only by its event.
			("bad", step(&|edge| graph.edges[edge].2 == BAD)),
		];
		revisits += usize::from(all[5].1.is_some());
		for (set, names) in SETS.into_iter().enumerate() {
			let expected: Vec<_> = (names.iter())
				.map(|name| all.iter().find(|(goal, _)| goal == name).expect("a goal"))
				.collect();
			let missing: Vec<_> = (expected.iter())
				.filter(|(_, path)| path.is_none())
				.map(|(name, _)| *name)
				.collect();
			let exact = (turn / 8 + set as u64).is_multiple_of(2);
			let of = |graph| {
				let mut one = checker(Walk::new(graph));
				one.fingerprint = !exact;
				one
			};
			let (one, copies) = (|| of(&graph), || of(&mirrored));
			let passes = || [Property::eventually("root", |s: &Walk| s.at == 0)];
			let serial = [
				(&graph, cover!(one(), names).max_depth(2).max_states(3).check()),
				(
					&mirrored,
					cover!(copies(), names)
						.canonical(|s: &Walk| s.at)
						.assume_sound()
						.check(),
				),
				(
					&graph,
					cover!(one(), names)
						.with_properties(passes()[0].clone(), passes().iter().skip(1).cloned())
						.live(),
				),
				(
					&mirrored,
					cover!(copies(), names)
						.quotient(|s: &Walk| s.at)
						.assume_sound()
						.with_properties(passes()[0].clone(), passes().iter().skip(1).cloned())
						.live(),
				),
			];
			let mut results = vec![
				(&graph, cover!(spread(one(), 1), names).check()),
				(
					&graph,
					cover!(spread(one(), 1), names)
						.with_properties(passes()[0].clone(), passes().iter().skip(1).cloned())
						.live(),
				),
			];
			if turn % 4 == set as u64 {
				threaded[set] += 1;
				results.push(if (turn / 4).is_multiple_of(2) {
					(&graph, cover!(spread(one(), 3), names).check())
				} else {
					let copies = spread(copies(), 3).canonical(|s: &Walk| s.at).assume_sound();
					(&mirrored, cover!(copies, names).check())
				});
				results.push((
					&graph,
					cover!(spread(one(), 3), names)
						.with_properties(passes()[0].clone(), passes().iter().skip(1).cloned())
						.live(),
				));
			}
			for (ordered, (graph, result)) in serial
				.into_iter()
				.map(|r| (true, r))
				.chain(results.into_iter().map(|r| (false, r)))
			{
				let stats = match result {
					Ok(report) => {
						assert!(missing.is_empty(), "{missing:?} {:?}", graph.edges);
						assert!(report.witness("absent").is_none());
						assert_eq!(report.witnesses().len(), expected.len());
						for (got, (name, path)) in report.witnesses().iter().zip(&expected) {
							let taken = graph.taken(&got.path.events);
							assert_eq!(got.name, *name);
							assert_eq!(taken.len(), path.as_ref().unwrap().len());
							if ordered {
								assert_eq!(&taken, path.as_ref().unwrap());
							}
							assert_eq!(report.witness(name).unwrap().events, got.path.events);
							let at = walk(graph, &got.path);
							match *name {
								"root" => assert_eq!(at, 0),
								"away" => assert_ne!(at, 0),
								"quiet" => assert!(graph.stuck(at)),
								"quiet two" => assert!(at == 2 && graph.stuck(at)),
								"step" => assert!(!taken.is_empty()),
								"back" => assert!(at == 0 && !taken.is_empty()),
								"bad" => assert_eq!(graph.edges[*taken.last().unwrap()].2, BAD),
								_ => unreachable!(),
							}
						}
						covered += 1;
						report.stats
					}
					Err(Error::Uncovered(e)) => {
						assert!(!missing.is_empty(), "{:?}", graph.edges);
						assert_eq!(e.missing, missing);
						let reached = e.reached.iter().map(|goal| (goal.name.as_ref(), goal.depth));
						let want = (expected.iter()).filter_map(|(name, path)| Some((*name, path.as_ref()?.len())));
						assert!(reached.eq(want), "{e:?} {:?}", graph.edges);
						uncovered += 1;
						e.stats
					}
					Err(e) => panic!("{e}"),
				};
				let want = order.stats(graph, order.nodes.len());
				assert_eq!(
					(stats.distinct, stats.generated, stats.depth, stats.refused, stats.quiet),
					(want.distinct, want.generated, want.depth, want.refused, want.quiet)
				);
			}
		}
	}
	let least = 1_000 / SHARDS;
	assert!(threaded.iter().all(|&n| n > least), "{threaded:?}");
	assert!(
		covered > least && uncovered > least && revisits > least,
		"{covered} {uncovered} {revisits}"
	);
}

shards!(coverage_matches_offer_order);
