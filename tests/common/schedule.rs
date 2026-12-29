use std::fmt;
use std::hash::{Hash, Hasher};
use std::sync::Arc;

use klaw::{Machine, Step, Walk, walk};

pub const NODES: u8 = 4;
pub const EDGES: u64 = 5;
/// The schedules tried on each graph have up to this many events.
pub const LENGTH: usize = 3;
pub const GRAPHS: u64 = 2000;

#[derive(Clone, Copy, Debug)]
pub struct Edge {
	pub from: u8,
	pub to: u8,
	/// Whether every node offers the edge, leaving `step` to refuse it, rather than `events`
	/// offering it only where it starts, leaving `step` to accept it anywhere.
	pub everywhere: bool,
	/// Whether the step breaks its own rule.
	pub step: bool,
	/// Whether the step breaks the transition rule.
	pub transition: bool,
}

/// A graph and where its rules break, each mask holding a bit per node.
#[derive(Clone, Debug)]
pub struct Graph {
	pub edges: Vec<Edge>,
	pub invariant: u8,
	pub quiet: u8,
}

pub fn bit(mask: u8, node: u8) -> bool {
	mask >> node & 1 == 1
}

/// A splitmix64 generator, so each graph is drawn the same way every run.
struct Random(u64);

impl Random {
	fn below(&mut self, n: u64) -> u64 {
		self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
		let mut z = self.0;
		z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
		z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
		(z ^ (z >> 31)) % n
	}

	/// A mask with each node's bit set one time in `n`.
	fn mask(&mut self, n: u64) -> u8 {
		(0..NODES).fold(0, |mask, node| mask | u8::from(self.below(n) == 0) << node)
	}
}

impl Graph {
	pub fn new(seed: u64) -> Self {
		let mut random = Random(seed);
		let edges = (0..=random.below(EDGES))
			.map(|_| Edge {
				from: random.below(NODES.into()) as u8,
				to: random.below(NODES.into()) as u8,
				everywhere: random.below(2) == 0,
				step: random.below(8) == 0,
				transition: random.below(8) == 0,
			})
			.collect();
		Self {
			edges,
			invariant: random.mask(8),
			quiet: random.mask(2),
		}
	}

	/// The graph with no rule to break.
	pub fn lawful(&self) -> Self {
		let mut graph = self.clone();
		for edge in &mut graph.edges {
			(edge.step, edge.transition) = (false, false);
		}
		(graph.invariant, graph.quiet) = (0, 0);
		graph
	}

	/// The first rule that taking `edge` breaks, in the order a check reports them.
	pub fn breaks(&self, edge: usize) -> Option<&'static str> {
		let edge = self.edges[edge];
		match edge {
			_ if edge.step => Some("step"),
			_ if edge.transition => Some("transition"),
			_ if bit(self.invariant, edge.to) => Some("invariant"),
			_ => None,
		}
	}

	pub fn enabled(&self, node: u8) -> Option<usize> {
		self.edges.iter().position(|edge| edge.from == node)
	}
}

/// A node of a [`Graph`], each event an edge's index.
#[derive(Clone)]
pub struct At {
	pub node: u8,
	pub graph: Arc<Graph>,
}

impl At {
	pub fn new(graph: Graph) -> Self {
		Self {
			node: 0,
			graph: Arc::new(graph),
		}
	}
}

impl fmt::Debug for At {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		write!(f, "{}", self.node)
	}
}

impl PartialEq for At {
	fn eq(&self, other: &Self) -> bool {
		self.node == other.node
	}
}

impl Eq for At {}

impl Hash for At {
	fn hash<H: Hasher>(&self, hasher: &mut H) {
		self.node.hash(hasher);
	}
}

impl Machine for At {
	type Event = usize;

	fn events(&self, out: &mut Vec<usize>) {
		let offered = |edge: &Edge| edge.everywhere || edge.from == self.node;
		out.extend((0..self.graph.edges.len()).filter(|&index| offered(&self.graph.edges[index])));
	}

	fn step(&self, index: &usize, cx: Step<'_, Self>) -> klaw::Transition {
		let edge = self.graph.edges[*index];
		if edge.everywhere && edge.from != self.node {
			return cx.refuse();
		}
		let mut commit = match *index % 3 {
			// A step that stays put by changing nothing.
			0 if edge.to == self.node => cx.stay(),
			1 => cx.replace(Self {
				node: edge.to,
				graph: self.graph.clone(),
			}),
			_ => {
				let (next, commit) = cx.mutate();
				next.node = edge.to;
				commit
			}
		};
		commit.emit(|| index);
		commit.emit(|| "sent");
		commit.require(!edge.step, "step");
		commit.done()
	}

	fn transition(&self, &index: &usize, next: &Self) -> Result<(), &'static str> {
		let edge = self.graph.edges[index];
		assert_eq!((self.node, next.node), (edge.from, edge.to));
		if edge.transition { Err("transition") } else { Ok(()) }
	}

	fn invariant(&self) -> Result<(), &'static str> {
		match bit(self.graph.invariant, self.node) {
			true => Err("invariant"),
			false => Ok(()),
		}
	}

	fn quiet(&self) -> Result<(), &'static str> {
		match bit(self.graph.quiet, self.node) {
			true => Err("quiet"),
			false => Ok(()),
		}
	}
}

pub fn walk_of(graph: &Graph) -> Walk<At> {
	walk(At::new(graph.clone()))
}

/// Counts up to 2, discovering refusals only after changing the scratch state.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Count {
	pub n: u8,
}

impl Machine for Count {
	type Event = u8;

	fn events(&self, out: &mut Vec<u8>) {
		out.extend([1, 2]);
	}

	fn step(&self, by: &u8, cx: Step<'_, Self>) -> klaw::Transition {
		let (_, count, mut commit) = match cx.try_mutate(|next| {
			next.n += by;
			(next.n <= 2).then_some(next.n)
		}) {
			Ok(taken) => taken,
			Err(refused) => return refused,
		};
		commit.emit(|| count);
		commit.done()
	}
}
