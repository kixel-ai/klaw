//! Small graphs whose rules, goals, and copies a search must tell apart.
#![allow(dead_code, reason = "each suite that shares this uses its own part of it")]

use std::fmt;
use std::hash::{Hash, Hasher};
use std::sync::Arc;

use klaw::{Fair, Fairness, Machine, Step};

/// Every ordered list of up to `EDGES` edges among `NODES` nodes, each emitting one of `TAGS`
/// outputs, so lists cover refusals, self-loops, converging paths, parallel edges with
/// different outputs, nodes with no edge out, and unreachable nodes.
pub const NODES: u8 = 3;
pub const EDGES: usize = 3;
pub const TAGS: u8 = 2;
/// The output whose step breaks the step's own rule and the transition rule, where a graph sets each.
pub const BAD: u8 = 1;
/// Rules, goals, and bounds drawn for each graph.
pub const VARIANTS: usize = 2;

/// A graph and where its rules break, each mask holding a bit per node.
pub struct Graph {
	/// Each edge's source, target, and output, in the order the machine offers them.
	pub edges: Vec<(u8, u8, u8)>,
	pub invariant: u8,
	pub quiet: u8,
	/// Whether a step emitting [`BAD`] breaks a rule itself.
	pub step: bool,
	/// Whether a step emitting [`BAD`] breaks the transition rule.
	pub transition: bool,
	pub goal: u8,
	/// The edges, a bit each, that lead a walk to its node's other copy. Both copies of a node
	/// are alike but for what they name each event, so matching them by node alone is sound.
	pub flips: u32,
	/// Whether a walk is offered one more event, which only a second copy of a node some edge
	/// leaves accepts, as a stutter: the copies are then no symmetry, but still bisimilar.
	pub idle: bool,
}

pub fn bit(mask: u8, node: u8) -> bool {
	mask >> node & 1 == 1
}

impl Graph {
	/// The edges out of `node`, in order.
	pub fn out(&self, node: u8) -> impl Iterator<Item = usize> + '_ {
		self.edges
			.iter()
			.enumerate()
			.filter(move |(_, edge)| edge.0 == node)
			.map(|(index, _)| index)
	}

	/// The rule taking `edge` breaks, the step's own before the transition rule.
	pub fn breaks(&self, edge: usize) -> Option<&'static str> {
		match self.edges[edge].2 == BAD {
			true if self.step => Some("step"),
			true if self.transition => Some("transition"),
			_ => None,
		}
	}

	pub fn stuck(&self, node: u8) -> bool {
		self.out(node).next().is_none()
	}

	/// The event naming `edge` in `copy`, and the edge an event names: the second copy counts the
	/// edges from the last. The idle event, one past them, is itself in both.
	pub fn rename(&self, copy: u8, index: usize) -> usize {
		match copy {
			1 if index < self.edges.len() => self.edges.len() - 1 - index,
			_ => index,
		}
	}

	/// The copy `edge` leads to from `copy`.
	pub fn turn(&self, copy: u8, edge: usize) -> u8 {
		copy ^ (self.flips >> edge & 1) as u8
	}

	/// Whether `copy` of `node` accepts the idle event.
	pub fn idles(&self, copy: u8, node: u8) -> bool {
		self.idle && copy == 1 && !self.stuck(node)
	}

	/// The edges `events` take from the first copy of node 0.
	pub fn taken(&self, events: &[usize]) -> Vec<usize> {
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

	pub fn step_goal(&self, edge: usize) -> bool {
		bit(self.goal, self.edges[edge].1) && self.edges[edge].2 == BAD
	}
}

/// A walk along a [`Graph`] from node 0, each event naming an edge; states are told apart by
/// node and copy alone, which a fingerprint matches without collisions.
#[derive(Clone)]
pub struct Walk {
	pub at: u8,
	pub copy: u8,
	pub graph: Arc<Graph>,
}

impl Walk {
	pub fn new(graph: &Arc<Graph>) -> Self {
		Self {
			at: 0,
			copy: 0,
			graph: graph.clone(),
		}
	}

	/// The edge `event` names here, unless it is the idle one.
	pub fn edge(&self, event: usize) -> Option<(usize, (u8, u8, u8))> {
		let edge = self.graph.rename(self.copy, event);
		Some((edge, *self.graph.edges.get(edge)?))
	}

	/// Whether `event` takes an edge emitting [`BAD`].
	pub fn bad(&self, event: usize) -> bool {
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

	fn step(&self, event: &usize, cx: Step<'_, Self>) -> klaw::Transition {
		let Some((edge, (from, to, tag))) = self.edge(*event) else {
			return if self.graph.idles(self.copy, self.at) {
				cx.stay().done()
			} else {
				cx.refuse()
			};
		};
		if from != self.at {
			return cx.refuse();
		}
		let copy = self.graph.turn(self.copy, edge);
		// Every way to say where a step leads, a self-loop also by changing nothing.
		let mut commit = match edge % 3 {
			0 if (from, self.copy) == (to, copy) => cx.stay(),
			1 => cx.replace(Self {
				at: to,
				copy,
				graph: self.graph.clone(),
			}),
			_ => {
				let (next, commit) = cx.mutate();
				(next.at, next.copy) = (to, copy);
				commit
			}
		};
		commit.emit(|| tag);
		commit.require(!self.graph.step || tag != BAD, "step");
		// Only the first broken rule counts.
		commit.require(!self.graph.step || tag != BAD, "step again");
		commit.done()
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

#[derive(Clone, Copy, Debug)]
pub struct Limits {
	pub states: Option<usize>,
	pub depth: Option<usize>,
}

pub const NEVER: [&str; 3] = ["never", "never quiet", "never step"];

/// Every edge list over the graph's nodes and outputs, up to [`EDGES`] long.
pub fn edge_lists() -> Vec<Vec<(u8, u8, u8)>> {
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

/// The machine walking a graph, and the key it is matched by.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shape {
	/// One copy, matched by the state itself.
	Plain,
	/// Two copies some edges lead between, a symmetry, matched by a canonical key.
	Mirrored,
	/// Two copies of which only one idles, still a bisimulation, matched by a quotient.
	Idling,
}

/// Use the same seed for each shape so the graphs, bounds and threaded goals line up.
pub fn graphs(shape: Shape) -> impl Iterator<Item = (usize, Arc<Graph>, usize, Limits)> {
	let mut seed = 0x6a09_e667_f3bc_c908u64;
	let mut next = move |bound: u64| {
		seed ^= seed << 13;
		seed ^= seed >> 7;
		seed ^= seed << 17;
		(seed % bound) as usize
	};
	edge_lists()
		.into_iter()
		.enumerate()
		.flat_map(|(index, edges)| (0..VARIANTS).map(move |_| (index, edges.clone())))
		.map(move |(index, edges)| {
			let mut mask = |one_in: u64| {
				(0..NODES)
					.filter(|_| next(one_in) == 0)
					.fold(0, |mask, node| mask | 1 << node)
			};
			// Quiet breaks most often, as only a node with no edge out shows it.
			let (invariant, quiet, goal) = (mask(8), !mask(4), mask(3));
			let (step, transition) = (next(4) == 0, next(4) == 0);
			let flips = next(1 << EDGES) as u32;
			let graph = Arc::new(Graph {
				edges,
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

			(index, graph, turn, limits)
		})
}

pub fn coverage_graphs() -> impl Iterator<Item = (u64, Arc<Graph>, Arc<Graph>)> {
	edge_lists().into_iter().enumerate().map(|(index, edges)| {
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
		let (graph, mirrored) = (graph(0), graph((turn >> 8) as u32 % (1 << EDGES)));
		(turn, graph, mirrored)
	})
}

pub const SETS: [&[&str]; 4] = [
	&["bad", "root", "back", "quiet two", "away", "step", "quiet"],
	&["quiet", "root"],
	&["back", "away"],
	&["step", "bad"],
];

macro_rules! cover {
	($checker:expr, $names:expr) => {{
		let mut names = $names.iter();
		let first = names.next().expect("at least one coverage goal");
		let mut checker = match *first {
			"root" => $checker.cover(*first, |_| true),
			"away" => $checker.cover(*first, |s| s.at != 0),
			"quiet" => $checker.cover_quiet(*first, |_| true),
			"quiet two" => $checker.cover_quiet(*first, |s| s.at == 2),
			"step" => $checker.cover_step(*first, |_, _, _| true),
			"back" => $checker.cover_step(*first, |_, _, after| after.at == 0),
			"bad" => $checker.cover_step(*first, |before, event, _| before.bad(*event)),
			_ => unreachable!(),
		};
		for &name in names {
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
pub(crate) use cover;
