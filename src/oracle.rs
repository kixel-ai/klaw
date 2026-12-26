//! Safety verdicts checked against every small graph, independently of klaw's search: a plain
//! breadth-first walk of each graph's edge list orders its nodes, and the verdict, broken rule,
//! trace, first excluded step, and counts each search mode must report follow from that order alone.

use std::borrow::Cow;
use std::collections::HashMap;
use std::fmt;
use std::hash::{Hash, Hasher};
use std::sync::Arc;

use crate::tests::{SHARDS, shards, spread};
use crate::{
	Bound, Counterexample, Disabled, Error, Exceeded, Fair, Fairness, Machine, Property, Report, Stats, Step, Trace,
	checker,
};

/// Every ordered list of up to `EDGES` edges among `NODES` nodes, each emitting one of `TAGS`
/// outputs, so lists cover refusals, self-loops, converging paths, parallel edges with
/// different outputs, nodes with no edge out, and unreachable nodes.
const NODES: u8 = 3;
const EDGES: usize = 3;
const TAGS: u8 = 2;
/// The output whose step breaks the step's own rule and the transition rule, where a graph sets each.
const BAD: u8 = 1;
/// Rules, goals, and bounds drawn for each graph.
const VARIANTS: usize = 2;

/// A graph and where its rules break, each mask holding a bit per node.
struct Graph {
	/// Each edge's source, target, and output, in the order the machine offers them.
	edges: Vec<(u8, u8, u8)>,
	invariant: u8,
	quiet: u8,
	/// Whether a step emitting [`BAD`] breaks a rule itself.
	step: bool,
	/// Whether a step emitting [`BAD`] breaks the transition rule.
	transition: bool,
	goal: u8,
	/// The edges, a bit each, that lead a walk to its node's other copy. Both copies of a node
	/// are alike but for what they name each event, so matching them by node alone is sound.
	flips: u8,
	/// Whether a walk is offered one more event, which only a second copy of a node some edge
	/// leaves accepts, as a stutter: the copies are then no symmetry, but still bisimilar.
	idle: bool,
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

fn bit(mask: u8, node: u8) -> bool {
	mask >> node & 1 == 1
}

impl Graph {
	/// The edges out of `node`, in order.
	fn out(&self, node: u8) -> impl Iterator<Item = usize> + '_ {
		self.edges
			.iter()
			.enumerate()
			.filter(move |(_, edge)| edge.0 == node)
			.map(|(index, _)| index)
	}

	/// The rule taking `edge` breaks, the step's own before the transition rule.
	fn breaks(&self, edge: usize) -> Option<&'static str> {
		match self.edges[edge].2 == BAD {
			true if self.step => Some("step"),
			true if self.transition => Some("transition"),
			_ => None,
		}
	}

	fn stuck(&self, node: u8) -> bool {
		self.out(node).next().is_none()
	}

	/// The event naming `edge` in `copy`, and the edge an event names: the second copy counts the
	/// edges from the last. The idle event, one past them, is itself in both.
	fn rename(&self, copy: u8, index: usize) -> usize {
		match copy {
			1 if index < self.edges.len() => self.edges.len() - 1 - index,
			_ => index,
		}
	}

	/// The copy `edge` leads to from `copy`.
	fn turn(&self, copy: u8, edge: usize) -> u8 {
		copy ^ (self.flips >> edge & 1)
	}

	/// Whether `copy` of `node` accepts the idle event.
	fn idles(&self, copy: u8, node: u8) -> bool {
		self.idle && copy == 1 && !self.stuck(node)
	}

	/// The edges `events` take from the first copy of node 0.
	fn taken(&self, events: &[usize]) -> Vec<usize> {
		let mut copy = 0;
		events
			.iter()
			.map(|&event| {
				let edge = self.rename(copy, event);
				copy = self.turn(copy, edge);
				edge
			})
			.collect()
	}

	fn step_goal(&self, edge: usize) -> bool {
		bit(self.goal, self.edges[edge].1) && self.edges[edge].2 == BAD
	}
}

/// A walk along a [`Graph`] from node 0, each event naming an edge; states are told apart by
/// node and copy alone, which a fingerprint matches without collisions.
#[derive(Clone)]
struct Walk {
	at: u8,
	copy: u8,
	graph: Arc<Graph>,
}

impl Walk {
	fn new(graph: &Arc<Graph>) -> Self {
		Self {
			at: 0,
			copy: 0,
			graph: graph.clone(),
		}
	}

	/// The edge `event` names here, unless it is the idle one.
	fn edge(&self, event: usize) -> Option<(usize, (u8, u8, u8))> {
		let edge = self.graph.rename(self.copy, event);
		Some((edge, *self.graph.edges.get(edge)?))
	}

	/// Whether `event` takes an edge emitting [`BAD`].
	fn bad(&self, event: usize) -> bool {
		self.edge(event).is_some_and(|(_, (_, _, tag))| tag == BAD)
	}
}

impl fmt::Debug for Walk {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		write!(f, "{}", self.at)
	}
}

impl PartialEq for Walk {
	fn eq(&self, other: &Self) -> bool {
		(self.at, self.copy) == (other.at, other.copy)
	}
}

impl Eq for Walk {}

impl Hash for Walk {
	fn hash<H: Hasher>(&self, hasher: &mut H) {
		(self.at, self.copy).hash(hasher);
	}
}

impl Machine for Walk {
	type Event = usize;

	fn step(&self, event: usize, cx: &mut Step<'_, Self>) -> Result<(), Disabled> {
		let Some((edge, (from, to, tag))) = self.edge(event) else {
			return if self.graph.idles(self.copy, self.at) {
				Ok(())
			} else {
				Err(Disabled)
			};
		};
		if from != self.at {
			return Err(Disabled);
		}
		let copy = self.graph.turn(self.copy, edge);
		// Every way to say where a step leads, a self-loop also by changing nothing.
		match edge % 3 {
			0 if (from, self.copy) == (to, copy) => {}
			1 => cx.replace(Self {
				at: to,
				copy,
				graph: self.graph.clone(),
			}),
			_ => {
				let next = cx.mutate();
				(next.at, next.copy) = (to, copy);
			}
		}
		cx.emit(|| tag);
		cx.require(!self.graph.step || tag != BAD, "step");
		// Only the first broken rule counts.
		cx.require(!self.graph.step || tag != BAD, "step again");
		Ok(())
	}

	fn invariant(&self) -> Result<(), &'static str> {
		if bit(self.graph.invariant, self.at) {
			Err("invariant")
		} else {
			Ok(())
		}
	}

	fn events(&self, out: &mut Vec<usize>) {
		// In the edges' order in either copy, and so not in the events'.
		let events = self.graph.edges.len() + usize::from(self.graph.idle);
		out.extend((0..events).map(|edge| self.graph.rename(self.copy, edge)));
	}

	fn transition(&self, &event: &usize, next: &Self) -> Result<(), &'static str> {
		let Some((_, (from, to, tag))) = self.edge(event) else {
			assert_eq!(self, next);
			return Ok(());
		};
		assert_eq!((self.at, next.at), (from, to));
		if self.graph.transition && tag == BAD {
			Err("transition")
		} else {
			Ok(())
		}
	}

	fn quiet(&self) -> Result<(), &'static str> {
		if bit(self.graph.quiet, self.at) {
			Err("quiet")
		} else {
			Ok(())
		}
	}
}

impl Fair for Walk {
	type Class = ();

	fn fairness(&self, _: &usize, _: &Self, out: &mut Vec<Fairness>) {
		out.push(Fairness::Unfair);
	}
}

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

#[derive(Clone, Copy, Debug)]
struct Limits {
	states: Option<usize>,
	depth: Option<usize>,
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

/// The names of the goals no search reaches, which leave its verdict and counts alone.
const NEVER: [&str; 3] = ["never", "never quiet", "never step"];

/// What a search reported.
enum Got {
	Pass(Stats),
	Broken(Cow<'static, str>, Trace<Walk>),
	Found(Trace<Walk>),
	Unreachable,
	Exceeded(Box<Exceeded<Trace<Walk>>>),
}

impl Got {
	fn check(result: Result<Report<'_, Walk>, Error<Trace<Walk>>>) -> Self {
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
fn compare(graph: &Graph, expected: &Expected, got: Got, threaded: bool) {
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
			assert_eq!((got.as_ref(), &graph.taken(&trace.events)), (*rule, events));
			walk(graph, trace);
		}
		(Expected::Found(events), Got::Found(trace)) => {
			assert_eq!(&graph.taken(&trace.events), events, "not the first shortest witness");
			walk(graph, trace);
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
			assert_eq!(
				(got.bound, got.stats, &got.levels, &graph.taken(&got.trace.events)),
				(*bound, *stats, levels, events)
			);
			walk(graph, &got.trace);
		}
		_ => panic!("got {got:?}"),
	}
}

/// Every edge list over the graph's nodes and outputs, up to [`EDGES`] long.
fn edge_lists() -> Vec<Vec<(u8, u8, u8)>> {
	let kinds: Vec<_> = (0..NODES)
		.flat_map(|from| (0..NODES).flat_map(move |to| (0..TAGS).map(move |tag| (from, to, tag))))
		.collect();
	let mut lists = vec![Vec::new()];
	let mut last = lists.clone();
	for _ in 0..EDGES {
		last = last
			.iter()
			.flat_map(|list| {
				kinds.iter().map(|&kind| {
					let mut list = list.clone();
					list.push(kind);
					list
				})
			})
			.collect();
		lists.extend(last.iter().cloned());
	}
	lists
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

/// The machine walking a graph, and the key it is matched by.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Shape {
	/// One copy, matched by the state itself.
	Plain,
	/// Two copies some edges lead between, a symmetry, matched by a canonical key.
	Mirrored,
	/// Two copies of which only one idles, still a bisimulation, matched by a quotient.
	Idling,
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
	let mut seed = 0x6a09_e667_f3bc_c908u64;
	let mut next = move |bound: u64| {
		seed ^= seed << 13;
		seed ^= seed >> 7;
		seed ^= seed << 17;
		(seed % bound) as usize
	};
	let mut seen = HashMap::<String, usize>::new();
	// Passes that a key makes shorter, and those that count an idle step.
	let (mut merged, mut idled) = (0, 0);
	for (index, edges) in edge_lists().into_iter().enumerate() {
		for _ in 0..VARIANTS {
			let mut mask = |one_in: u64| {
				(0..NODES)
					.filter(|_| next(one_in) == 0)
					.fold(0, |mask, node| mask | 1 << node)
			};
			// Quiet breaks most often, as only a node with no edge out shows it.
			let (invariant, quiet, goal) = (mask(8), !mask(4), mask(3));
			let (step, transition) = (next(4) == 0, next(4) == 0);
			let flips = next(1 << EDGES) as u8;
			let graph = Arc::new(Graph {
				edges: edges.clone(),
				invariant,
				quiet,
				step,
				transition,
				goal,
				flips: if shape == Shape::Plain { 0 } else { flips },
				idle: shape == Shape::Idling,
			});
			// Spawning threads costs far more than the search, so several threads find one kind.
			let turn = next(3);
			let limits = Limits {
				states: (next(2) == 0).then(|| next(NODES as u64 + 1)),
				depth: (next(2) == 0).then(|| next(NODES as u64)),
			};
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
					compare(&graph, &check, Got::check(checker().check()), $threaded);
					let covered = checker()
						.cover(NEVER[0], |_| false)
						.cover_quiet(NEVER[1], |_| false)
						.cover_step(NEVER[2], |_, _, _| false)
						.check();
					assert!(covered.is_err());
					compare(&graph, &check, Got::check(covered), $threaded);
					for (goal, find) in $finds {
						let got = match goal {
							Goal::State => checker().find(at),
							Goal::Quiet => checker().find_quiet(at),
							Goal::Step => checker().find_step(into),
						};
						compare(&graph, find, Got::find(got), $threaded);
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
			// Every shard draws and tallies every graph, and compares only its own.
			if index % SHARDS != shard {
				continue;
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
							compare_all!(one().canonical(node), false, finds);
							compare_all!(one().canonical(node).audit(), false, finds);
						}
						(Shape::Mirrored, Some(n)) => compare_all!(spread(one().canonical(node), n), true, finds),
						(Shape::Idling, None) => {
							compare_all!(one().quotient(node), false, finds);
							compare_all!(one().quotient(node).audit(), false, finds);
						}
						(Shape::Idling, Some(n)) => compare_all!(spread(one().quotient(node), n), true, finds),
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
		assert!(seen.get(kind).is_some_and(|&n| n >= 10), "{kind}: {seen:?}");
	}
	assert_eq!(merged >= 200, shape != Shape::Plain, "{merged} merged");
	assert_eq!(idled >= 200, shape == Shape::Idling, "{idled} idled");
}

/// A graph as its edges and rule masks, for a failure message.
fn graph_context(graph: &Graph) -> String {
	format!(
		"edges {:?} invariant {:#b} quiet {:#b} step {} transition {} goal {:#b} flips {:#b} idle {}",
		graph.edges, graph.invariant, graph.quiet, graph.step, graph.transition, graph.goal, graph.flips, graph.idle
	)
}

/// Every small graph: a passing check or liveness run with goals of every kind, on one thread
/// and several, by fingerprint, exactly, and by a key, replays each goal's first shortest
/// witness in offer order, or names every goal missed and how far the rest are.
fn coverage_matches_offer_order(shard: usize) {
	let (mut covered, mut uncovered, mut revisits) = (0, 0, 0);
	let mut threaded = [0; 4];
	for (index, edges) in edge_lists().into_iter().enumerate().skip(shard).step_by(SHARDS) {
		// Vary how states are matched, which edges lead between the copies a key merges, and which
		// goals several threads cover, from graph to graph: running every combination on every
		// graph would mostly repeat itself.
		let turn = (index as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15) >> 32;
		let graph = |flips| {
			Arc::new(Graph {
				edges: edges.clone(),
				invariant: 0,
				quiet: 0,
				step: false,
				transition: false,
				goal: 0,
				flips,
				idle: false,
			})
		};
		let (graph, mirrored) = (graph(0), graph((turn >> 8) as u8 % (1 << EDGES)));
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
		macro_rules! cover {
			($checker:expr, $names:expr) => {{
				let mut checker = $checker;
				for &name in $names {
					checker = match name {
						"root" => checker.cover(name, |_| true),
						"away" => checker.cover(name, |s| s.at != 0),
						"quiet" => checker.cover_quiet(name, |_| true),
						"quiet two" => checker.cover_quiet(name, |s| s.at == 2),
						"step" => checker.cover_step(name, |_, _, _| true),
						"back" => checker.cover_step(name, |_, _, after| after.at == 0),
						"bad" => checker.cover_step(name, |before, event, _| before.bad(*event)),
						_ => unreachable!(),
					};
				}
				checker
			}};
		}
		let names: [&[&'static str]; 4] = [
			&["bad", "root", "back", "quiet two", "away", "step", "quiet"],
			&["quiet", "root"],
			&["back", "away"],
			&["step", "bad"],
		];
		for (set, names) in names.into_iter().enumerate() {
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
			let mut results = vec![
				(&graph, cover!(one(), names).max_depth(2).max_states(3).check()),
				(&mirrored, cover!(copies(), names).canonical(|s: &Walk| s.at).check()),
				(&graph, cover!(one(), names).live(&passes())),
				(
					&mirrored,
					cover!(copies(), names).quotient(|s: &Walk| s.at).live(&passes()),
				),
				(&graph, cover!(spread(one(), 1), names).check()),
				(&graph, cover!(spread(one(), 1), names).live(&passes())),
			];
			if turn % 4 == set as u64 {
				threaded[set] += 1;
				results.push(if (turn / 4).is_multiple_of(2) {
					(&graph, cover!(spread(one(), 3), names).check())
				} else {
					let copies = spread(copies(), 3).canonical(|s: &Walk| s.at);
					(&mirrored, cover!(copies, names).check())
				});
				results.push((&graph, cover!(spread(one(), 3), names).live(&passes())));
			}
			for (graph, result) in results {
				let stats = match result {
					Ok(report) => {
						assert!(missing.is_empty(), "{missing:?} {:?}", graph.edges);
						assert!(report.witness("absent").is_none());
						assert_eq!(report.witnesses().len(), expected.len());
						for (got, (name, path)) in report.witnesses().iter().zip(&expected) {
							assert_eq!(
								(got.name.as_ref(), Some(&graph.taken(&got.path.events))),
								(*name, path.as_ref()),
								"{:?}",
								graph.edges
							);
							assert_eq!(report.witness(name).unwrap().events, got.path.events);
							walk(graph, &got.path);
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
