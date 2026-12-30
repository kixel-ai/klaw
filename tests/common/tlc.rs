//! The graph model, seeded cases and counterexample checks used by the TLC suite.
use klaw::{Fair, Fairness, Machine, Property, Step, Trace, Violation};
use std::hash::{Hash, Hasher};

/// How many random graphs to check, besides the [`controls`].
pub const CASES: u64 = 160;
pub const CLASSES: usize = 3;

pub const INVARIANT: &str = "Invariant";
pub const ACTION: &str = "Action";
pub const DEADLOCK: &str = "Deadlock";
/// The temporal properties, each named as in the TLA+ module.
pub const PROPERTIES: [&str; 4] = ["Eventually", "Settles", "LeadsTo", "StepsSettle"];

#[derive(Clone, Copy, Debug)]
pub struct Edge {
	pub from: u8,
	pub to: u8,
	/// The fairness classes it belongs to wherever it leads, a bit each.
	pub classes: u8,
}

/// A graph explored from node 0, and what to check of it. A set of nodes is a mask with a bit each.
#[derive(Clone, Debug, Default)]
pub struct Graph {
	pub nodes: u8,
	pub edges: Vec<Edge>,
	/// Whether each class is strongly fair, rather than weakly.
	pub strong: [bool; CLASSES],
	/// The nodes each class also covers every step into, whichever edge takes it.
	pub into: [u8; CLASSES],
	/// The nodes that break the invariant.
	pub broken: u8,
	/// The steps that break the action rule.
	pub banned: Vec<(u8, u8)>,
	/// Whether a node with no edge out breaks a rule.
	pub deadlock: bool,
	pub p: u8,
	pub q: u8,
	/// The steps that must stop for `StepsSettle` to hold.
	pub busy: Vec<(u8, u8)>,
}

/// Whether a mask has the bit of a node or a class.
pub fn has(mask: u8, bit: u8) -> bool {
	mask >> bit & 1 == 1
}

/// Only the graph is constant across a search and omitted from equality and hashing.
#[derive(Clone, Debug)]
pub struct At<'g> {
	pub node: u8,
	pub graph: &'g Graph,
	/// `None` is the direct TLC model. Tests may enable the finite parity stamp to
	/// exercise a concrete state merge through `Checker::quotient`.
	pub parity: Option<bool>,
}

impl PartialEq for At<'_> {
	fn eq(&self, other: &Self) -> bool {
		(self.node, self.parity) == (other.node, other.parity)
	}
}

impl Eq for At<'_> {}

impl Hash for At<'_> {
	fn hash<H: Hasher>(&self, state: &mut H) {
		(self.node, self.parity).hash(state);
	}
}

impl Machine for At<'_> {
	/// An edge's index.
	type Event = usize;

	/// Every edge of the graph, so that most are refused.
	fn events(&self, out: &mut Vec<usize>) {
		out.extend(0..self.graph.edges.len());
	}

	fn step(&self, event: &usize, cx: Step<'_, Self>) -> klaw::Transition {
		let edge = self.graph.edges[*event];
		if edge.from != self.node {
			return cx.refuse();
		}
		cx.update(|next| {
			next.node = edge.to;
			if edge.from != edge.to {
				next.parity = next.parity.map(|odd| !odd);
			}
		})
	}

	fn invariant(&self) -> Result<(), &'static str> {
		if has(self.graph.broken, self.node) {
			Err(INVARIANT)
		} else {
			Ok(())
		}
	}

	/// `[][Action]_s`, which a stutter never breaks.
	fn transition(&self, _: &usize, next: &Self) -> Result<(), &'static str> {
		let step = (self.node, next.node);
		if self.node != next.node && self.graph.banned.contains(&step) {
			Err(ACTION)
		} else {
			Ok(())
		}
	}

	fn quiet(&self) -> Result<(), &'static str> {
		if self.graph.deadlock { Err(DEADLOCK) } else { Ok(()) }
	}
}

impl Fair for At<'_> {
	type Class = usize;

	fn fairness(&self, event: &usize, next: &Self, out: &mut Vec<Fairness<usize>>) {
		let edge = self.graph.edges[*event];
		assert_eq!((self.node, next.node), (edge.from, edge.to), "asked about another step");
		for (class, strong) in self.graph.strong.into_iter().enumerate() {
			// Read off `next` rather than the edge, as a machine whose fairness depends on the outcome does.
			if has(edge.classes, class as u8) || has(self.graph.into[class], next.node) {
				out.push(if strong {
					Fairness::Strong(class)
				} else {
					Fairness::Weak(class)
				});
			}
		}
	}
}

/// SplitMix64, for the same graphs on every run.
struct Random(u64);

impl Random {
	fn next(&mut self) -> u64 {
		self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
		let mut z = self.0;
		z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
		z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
		z ^ (z >> 31)
	}

	fn below(&mut self, n: u64) -> u64 {
		self.next() % n
	}

	/// Each node with a chance of one in `n`.
	fn mask(&mut self, nodes: u8, n: u64) -> u8 {
		(0..nodes)
			.filter(|_| self.below(n) == 0)
			.fold(0, |mask, node| mask | 1 << node)
	}

	/// Each edge's step with a chance of one in `n`.
	fn steps(&mut self, edges: &[Edge], n: u64) -> Vec<(u8, u8)> {
		let picked = edges.iter().filter(|_| self.below(n) == 0);
		picked.map(|edge| (edge.from, edge.to)).collect()
	}
}

impl Graph {
	/// Reachability by repeated union, independent of search order and state matching.
	pub fn closure(&self, mut reached: u8) -> u8 {
		loop {
			let before = reached;
			for edge in &self.edges {
				if has(reached, edge.from) {
					reached |= 1 << edge.to;
				}
			}
			if reached == before {
				return reached;
			}
		}
	}

	pub fn random(seed: u64) -> Self {
		let mut random = Random(seed);
		let nodes = 4 + random.below(3) as u8;
		// A quarter of the cases have class 0 as `WF_s(Next)`, which covers whatever the others do.
		let coarse = random.below(4) == 0;
		let mut edges: Vec<Edge> = Vec::new();
		for _ in 0..nodes as u64 - 1 + random.below(nodes as u64 * 2) {
			let classes = random.below(1 << CLASSES) as u8 | u8::from(coarse);
			let (from, to) = match edges.last() {
				// A parallel edge, often of other classes.
				Some(last) if random.below(8) == 0 => (last.from, last.to),
				_ => (random.below(nodes.into()) as u8, random.below(nodes.into()) as u8),
			};
			edges.push(Edge { from, to, classes });
		}
		// A quarter of the cases check each safety rule alone, to compare which breaks and how soon.
		let rules = seed % 4;
		Self {
			nodes,
			strong: std::array::from_fn(|class| random.below(2) == 0 && !(coarse && class == 0)),
			into: std::array::from_fn(|_| if random.below(4) == 0 { random.mask(nodes, 4) } else { 0 }),
			broken: if matches!(rules, 0 | 3) {
				random.mask(nodes, 6)
			} else {
				0
			},
			banned: if matches!(rules, 1 | 3) {
				random.steps(&edges, 6)
			} else {
				Vec::new()
			},
			deadlock: matches!(rules, 2 | 3),
			p: random.mask(nodes, 2),
			q: random.mask(nodes, 3),
			busy: random.steps(&edges, 3),
			edges,
		}
	}

	/// The safety rules this graph checks.
	pub fn rules(&self) -> usize {
		usize::from(self.broken != 0) + usize::from(!self.banned.is_empty()) + usize::from(self.deadlock)
	}

	/// Whether a class covers `edge`.
	pub fn covers(&self, class: usize, edge: &Edge) -> bool {
		has(edge.classes, class as u8) || has(self.into[class], edge.to)
	}

	/// Whether some step is covered by both a weakly and a strongly fair class.
	pub fn mixes(&self) -> bool {
		self.edges.iter().any(|edge| {
			let covered = |strong| (0..CLASSES).any(|class| self.strong[class] == strong && self.covers(class, edge));
			edge.from != edge.to && covered(false) && covered(true)
		})
	}

	/// Whether `node` enables a class, which a step back into the same node never does.
	fn enables(&self, class: usize, node: u8) -> bool {
		let mut edges = self.edges.iter();
		edges.any(|edge| self.covers(class, edge) && edge.from == node && edge.to != node)
	}

	/// The nodes `events` pass from `node`, which must be the edges of one path.
	pub fn walk(&self, mut node: u8, events: &[usize]) -> Vec<u8> {
		let mut path = vec![node];
		for &event in events {
			assert_eq!(self.edges[event].from, node, "edge {event} does not leave node {node}");
			node = self.edges[event].to;
			path.push(node);
		}
		path
	}

	/// Panic unless `violation` breaks its rule on this graph, reading only the edges.
	pub fn validate(&self, violation: &Violation<Trace<At<'_>>>) {
		let events = &violation.trace().events;
		let stem = self.walk(0, events);
		let last = *stem.last().unwrap();
		assert_eq!(
			violation.replay().finish().node,
			violation
				.cycle()
				.map_or(last, |cycle| *self.walk(last, cycle).last().unwrap())
		);
		let Some(taken) = violation.cycle() else {
			assert!(match violation.rule.as_ref() {
				INVARIANT => has(self.broken, last),
				ACTION => stem[stem.len() - 2] != last && self.banned.contains(&(stem[stem.len() - 2], last)),
				DEADLOCK => self.deadlock && self.edges.iter().all(|edge| edge.from != last),
				rule => panic!("{rule} broken by a trace"),
			});
			return;
		};
		// The nodes repeated forever, from the stem's last back to it, or that one alone if it stutters.
		let cycle = self.walk(last, taken);
		assert_eq!(cycle.last(), Some(&last), "the cycle does not close");
		for class in 0..CLASSES {
			// By the edges klaw took, as a parallel edge of other classes is another event.
			let mut taken = taken.iter().map(|&event| self.edges[event]);
			let taken = taken.any(|edge| self.covers(class, &edge) && edge.from != edge.to);
			let mut enabled = cycle.iter().map(|&node| self.enables(class, node));
			let owed = if self.strong[class] {
				enabled.any(|on| on)
			} else {
				enabled.all(|on| on)
			};
			assert!(taken || !owed, "class {class} is starved");
		}
		let path = [&stem[..], &cycle[1..]].concat();
		assert!(match violation.rule.as_ref() {
			"Eventually" => path.iter().all(|&node| !has(self.p, node)),
			"Settles" => cycle.iter().any(|&node| !has(self.p, node)),
			"LeadsTo" => {
				cycle.iter().all(|&node| !has(self.q, node))
					&& (0..path.len()).any(|i| has(self.p, path[i]) && path[i..].iter().all(|&node| !has(self.q, node)))
			}
			"StepsSettle" => {
				let mut steps = cycle.windows(2).map(|step| (step[0], step[1]));
				steps.any(|(from, to)| from != to && self.busy.contains(&(from, to)))
			}
			rule => panic!("{rule} broken by a lasso"),
		});
	}
}

/// Hand-written cases, with the rule or property to check and whether it holds.
pub fn controls() -> Vec<(&'static str, Graph, Option<&'static str>, bool)> {
	let edge = |from, to, classes| Edge { from, to, classes };
	let safe = Graph {
		nodes: 4,
		edges: vec![edge(0, 1, 0), edge(1, 2, 0), edge(2, 0, 0), edge(1, 1, 0)],
		deadlock: true,
		..Graph::default()
	};
	let invariant = Graph {
		broken: 0b0100,
		..safe.clone()
	};
	let action = Graph {
		banned: vec![(2, 0)],
		..safe.clone()
	};
	let mut deadlock = safe.clone();
	deadlock.edges.push(edge(2, 3, 0));
	// Class 1 leaves the loop between 0 and 1 for 2, but is enabled only in 1.
	let weak = Graph {
		nodes: 4,
		edges: vec![edge(0, 1, 0b001), edge(1, 0, 0), edge(1, 2, 0b010)],
		p: 0b0100,
		..Graph::default()
	};
	let strong = Graph {
		strong: [false, true, false],
		..weak.clone()
	};
	// `WF_s(Next) /\ SF_s(Loop)`: going around between 0 and 1 takes both, so nothing owes the exit to 2.
	let overlap = Graph {
		nodes: 3,
		edges: vec![
			edge(0, 1, 0b011),
			edge(1, 0, 0b011),
			edge(0, 2, 0b001),
			edge(1, 2, 0b001),
		],
		strong: [false, true, false],
		p: 0b0100,
		..Graph::default()
	};
	// `WF_s(Next) /\ SF_s(Next /\ s' = 2)`, whose strong class depends only on where a step leads.
	let outcome = Graph {
		edges: vec![edge(0, 1, 0b001), edge(1, 0, 0b001), edge(1, 2, 0b001)],
		into: [0, 0b0100, 0],
		..overlap.clone()
	};
	let weak_outcome = Graph {
		strong: [false; CLASSES],
		..outcome.clone()
	};
	vec![
		("no broken rule", safe.clone(), None, true),
		(
			"unreachable trigger",
			Graph {
				p: 0b1000,
				..safe.clone()
			},
			Some("LeadsTo"),
			true,
		),
		(
			"unanswered on an odd cycle",
			Graph { p: 1, ..safe },
			Some("LeadsTo"),
			false,
		),
		("broken invariant", invariant, None, false),
		("broken action", action, None, false),
		("deadlock", deadlock, None, false),
		("weakly fair exit", weak, Some("Eventually"), false),
		("strongly fair exit", strong, Some("Eventually"), true),
		("strong loop within weak next", overlap, Some("Eventually"), false),
		("strongly fair outcome", outcome, Some("Eventually"), true),
		("weakly fair outcome", weak_outcome, Some("Eventually"), false),
	]
}

impl Graph {
	pub fn lawful(&self) -> Self {
		Self {
			broken: 0,
			banned: Vec::new(),
			deadlock: false,
			..self.clone()
		}
	}
}

pub fn property<'g>(name: &'static str) -> Property<'static, At<'g>> {
	let p = |at: &At<'_>| has(at.graph.p, at.node);
	match name {
		"Eventually" => Property::eventually(name, p),
		"Settles" => Property::settles(name, p),
		"LeadsTo" => Property::leads_to(name, p, |at: &At<'_>| has(at.graph.q, at.node)),
		"StepsSettle" => Property::steps_settle(name, |at: &At<'_>, next: &At<'_>| {
			!at.graph.busy.contains(&(at.node, next.node))
		}),
		_ => unreachable!("{name}"),
	}
}
