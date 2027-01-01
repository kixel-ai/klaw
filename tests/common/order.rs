//! What a search of a [`Graph`] must report, by the order a plain breadth-first walk of its edge
//! list reaches its nodes in.
#![allow(dead_code, reason = "each suite that shares this uses its own part of it")]

use std::borrow::Cow;
use std::fmt;

use klaw::{Bound, Counterexample, Error, Exceeded, Report, Stats, Trace};

use super::safety::*;

/// A search's [`Stats`], which only klaw can build.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Counts {
	pub distinct: usize,
	pub generated: usize,
	pub depth: usize,
	pub queue: usize,
	pub refused: usize,
	pub quiet: usize,
}

impl From<Stats> for Counts {
	fn from(stats: Stats) -> Self {
		Self {
			distinct: stats.distinct,
			generated: stats.generated,
			depth: stats.depth,
			queue: stats.queue,
			refused: stats.refused,
			quiet: stats.quiet,
		}
	}
}

/// What a goal is asked of.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Goal {
	State,
	/// Only a node no edge leaves.
	Quiet,
	/// An edge into the node, if it emits [`BAD`].
	Step,
}

pub const GOALS: [Goal; 3] = [Goal::State, Goal::Quiet, Goal::Step];

/// The reachable nodes in breadth-first order, each node's edges taken in order, with each
/// node's distance from node 0 and the edge first reaching it.
pub struct Order {
	pub nodes: Vec<u8>,
	/// By node, of which a graph's masks hold eight.
	depth: [usize; 8],
	via: [Option<usize>; 8],
}

impl Order {
	pub fn new(graph: &Graph) -> Self {
		let mut order = Self {
			nodes: vec![0],
			depth: [0; 8],
			via: [None; 8],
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

	pub fn depth(&self, node: u8) -> usize {
		self.depth[node as usize]
	}

	/// The edges first reaching `node`, from node 0.
	pub fn path(&self, graph: &Graph, mut node: u8) -> Vec<usize> {
		let mut path = Vec::new();
		while let Some(edge) = self.via[node as usize] {
			path.push(edge);
			node = graph.edges[edge].0;
		}
		path.reverse();
		path
	}

	/// The path to the first of the first `count` nodes `holds` of.
	pub fn state(&self, graph: &Graph, count: usize, holds: impl Fn(u8) -> bool) -> Option<Vec<usize>> {
		let node = self.nodes[..count].iter().copied().find(|&node| holds(node))?;
		Some(self.path(graph, node))
	}

	/// The path ending with the first edge `holds` of, taking each of `nodes` in order.
	pub fn step(&self, graph: &Graph, nodes: &[u8], holds: impl Fn(usize) -> bool) -> Option<Vec<usize>> {
		let edge = nodes
			.iter()
			.flat_map(|&node| graph.out(node))
			.find(|&edge| holds(edge))?;
		let mut path = self.path(graph, graph.edges[edge].0);
		path.push(edge);
		Some(path)
	}

	/// Each goal [`cover!`] registers, with the path to what first meets it, if anything does.
	pub fn goals(&self, graph: &Graph) -> [(&'static str, Option<Vec<usize>>); 7] {
		let state = |holds: &dyn Fn(u8) -> bool| self.state(graph, self.nodes.len(), holds);
		let step = |holds: &dyn Fn(usize) -> bool| self.step(graph, &self.nodes, holds);
		[
			("root", state(&|_| true)),
			("away", state(&|node| node != 0)),
			("quiet", state(&|node| graph.stuck(node))),
			("quiet two", state(&|node| graph.stuck(node) && node == 2)),
			("step", step(&|_| true)),
			// Never the step that first reaches a state.
			("back", step(&|edge| graph.edges[edge].1 == 0)),
			// Told from a parallel edge between the same nodes only by its event.
			("bad", step(&|edge| graph.edges[edge].2 == BAD)),
		]
	}

	/// Whether a search without bounds or broken rules met each goal in `names`, asserting that it
	/// replays a shortest path to each, the first if `ordered`, or names every one it missed.
	pub fn covers(
		&self,
		graph: &Graph,
		names: &[&str],
		result: Result<Report<Trace<Walk>>, Error<Trace<Walk>>>,
		ordered: bool,
	) -> bool {
		let all = self.goals(graph);
		let expected: Vec<_> = (names.iter())
			.map(|name| all.iter().find(|(goal, _)| goal == name).expect("a goal"))
			.collect();
		let missing: Vec<_> = (expected.iter())
			.filter(|(_, path)| path.is_none())
			.map(|(name, _)| *name)
			.collect();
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
				report.stats
			}
			Err(Error::Uncovered(e)) => {
				assert!(!missing.is_empty(), "{:?}", graph.edges);
				assert_eq!(e.missing, missing);
				let reached = e.reached.iter().map(|goal| (goal.name.as_ref(), goal.depth));
				let want = (expected.iter()).filter_map(|(name, path)| Some((*name, path.as_ref()?.len())));
				assert!(reached.eq(want), "{e:?} {:?}", graph.edges);
				e.stats
			}
			Err(e) => panic!("{e}"),
		};
		let want = self.stats(graph, self.nodes.len());
		assert_eq!(
			(stats.distinct, stats.generated, stats.depth, stats.refused, stats.quiet),
			(want.distinct, want.generated, want.depth, want.refused, want.quiet)
		);
		missing.is_empty()
	}

	pub fn position(&self, node: u8) -> usize {
		self.nodes.iter().position(|&n| n == node).expect("reachable")
	}

	/// The counts of a search that expands the first `count` nodes and admits no other.
	pub fn stats(&self, graph: &Graph, count: usize) -> Counts {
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
		Counts {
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
	pub fn levels(&self, count: usize) -> Vec<usize> {
		let admitted = &self.nodes[..count];
		let mut levels = vec![0; self.depth(admitted[count - 1]) + 1];
		for &node in admitted {
			levels[self.depth(node)] += 1;
		}
		levels
	}

	/// The most nodes at one distance, which a passing search on several threads reports as
	/// its queue.
	pub fn widest(&self) -> usize {
		let mut levels = [0; 8];
		for &node in &self.nodes {
			levels[self.depth(node)] += 1;
		}
		levels.into_iter().max().expect("a level")
	}
}

/// The nodes a bounded search admits, a prefix of the order, and the first step past them.
pub struct Admitted {
	pub count: usize,
	pub past: Option<Past>,
}

pub struct Past {
	bound: Bound,
	/// The distance of the node the step leaves.
	level: usize,
	/// The path to the first node left out.
	events: Vec<usize>,
}

impl Admitted {
	/// What a search admits under `limits`, of which the state bound is not zero.
	pub fn new(graph: &Graph, order: &Order, limits: Limits) -> Self {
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
pub enum Expected {
	/// With the counts one thread reports, and the queue several do.
	Pass {
		stats: Counts,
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
		stats: Counts,
		levels: Vec<usize>,
		events: Vec<usize>,
	},
}

/// A state bound of zero leaves out the initial state, so nothing is checked.
pub fn nothing_admitted() -> Expected {
	Expected::Exceeded {
		bound: Bound::States(0),
		stats: Counts {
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

pub fn exceeded(graph: &Graph, order: &Order, count: usize, past: Past) -> Expected {
	Expected::Exceeded {
		bound: past.bound,
		stats: order.stats(graph, count),
		levels: order.levels(count),
		events: past.events,
	}
}

pub fn expect_check(graph: &Graph, order: &Order, limits: Limits) -> Expected {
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

pub fn expect_find(graph: &Graph, order: &Order, limits: Limits, goal: Goal) -> Expected {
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
pub enum Got {
	Pass(Counts),
	Broken(Cow<'static, str>, Trace<Walk>),
	Found(Trace<Walk>),
	Unreachable,
	Exceeded(Box<Exceeded<Trace<Walk>>>),
}

impl Got {
	pub fn check(result: Result<Report<Trace<Walk>>, Error<Trace<Walk>>>) -> Self {
		match result {
			Ok(report) => Self::Pass(report.stats.into()),
			Err(Error::Violation(violation)) => {
				let Counterexample::Trace(trace) = violation.path else {
					panic!("a rule broken with a cycle");
				};
				Self::Broken(violation.rule, trace)
			}
			Err(Error::Uncovered(uncovered)) => {
				assert_eq!(uncovered.missing, NEVER);
				Self::Pass(uncovered.stats.into())
			}
			Err(Error::Exceeded(exceeded)) => Self::Exceeded(exceeded),
			Err(error) => unreachable!("no conditional properties: {error}"),
		}
	}

	pub fn find(result: Result<Option<Trace<Walk>>, Box<Exceeded<Trace<Walk>>>>) -> Self {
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
pub fn walk(graph: &Graph, trace: &Trace<Walk>) -> u8 {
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
pub fn compare(graph: &Graph, expected: &Expected, got: Got, threaded: bool, goal: Option<Goal>) {
	match (expected, &got) {
		(Expected::Pass { stats, widest }, Got::Pass(got)) => {
			let queue = if threaded { *widest } else { stats.queue };
			let mut stats = Counts { queue, ..*stats };
			if threaded && graph.idle {
				// The copy of each node a thread reaches first may differ, and so whether it idles.
				let offered = |stats: &Counts| stats.generated + stats.refused;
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
				assert_eq!((got.stats.into(), &graph.taken(&got.trace.events)), (*stats, events));
			}
		}
		_ => panic!("got {got:?}"),
	}
}

/// A graph as its edges and rule masks, for a failure message.
pub fn graph_context(graph: &Graph) -> String {
	format!(
		"edges {:?} invariant {:#b} quiet {:#b} step {} transition {} goal {:#b} flips {:#b} idle {}",
		graph.edges, graph.invariant, graph.quiet, graph.step, graph.transition, graph.goal, graph.flips, graph.idle
	)
}
