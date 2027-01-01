//! The graph models, seeded cases and counterexample checks used by the TLC suite.
#![allow(dead_code, reason = "each suite that shares this uses its own part of it")]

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

	/// The fewest steps that break a safety rule, by the nodes at each distance. A step rule breaks
	/// one step past the node it leaves, so what breaks at a node itself comes first.
	pub fn shortest(&self) -> Option<usize> {
		let mut reached = 1;
		let mut level = 1;
		for depth in 0.. {
			let at = |node| has(level, node);
			let stuck = (0..self.nodes).any(|node| at(node) && self.edges.iter().all(|edge| edge.from != node));
			if level & self.broken != 0 || self.deadlock && stuck {
				return Some(depth);
			}
			if self.banned.iter().any(|&(from, to)| from != to && at(from)) {
				return Some(depth + 1);
			}
			let out = self.edges.iter().filter(|edge| at(edge.from));
			level = out.fold(0, |set, edge| set | 1 << edge.to) & !reached;
			reached |= level;
			if level == 0 {
				return None;
			}
		}
		unreachable!("a level is empty once every node is reached")
	}

	/// Panic unless `violation` breaks its rule on this graph, reading only the edges.
	pub fn validate(&self, violation: &Violation<Trace<At<'_>>>) {
		let events = &violation.trace().events;
		let last = *self.walk(0, events).last().unwrap();
		assert_eq!(
			violation.replay().finish().node,
			violation
				.cycle()
				.map_or(last, |cycle| *self.walk(last, cycle).last().unwrap())
		);
		self.confirm(&violation.rule, events, violation.cycle());
	}

	/// Panic unless `events`, then `cycle` forever if any, break `rule`, reading only the edges.
	pub fn confirm(&self, rule: &str, events: &[usize], cycle: Option<&[usize]>) {
		let stem = self.walk(0, events);
		let last = *stem.last().unwrap();
		let Some(taken) = cycle else {
			assert!(match rule {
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
		assert!(match rule {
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
	// TLC stops at the banned step out of 1 before it expands 2, whose deadlock is a step shorter.
	let sooner = Graph {
		nodes: 4,
		edges: vec![edge(0, 1, 0), edge(0, 2, 0), edge(1, 3, 0), edge(3, 3, 0)],
		banned: vec![(1, 3)],
		deadlock: true,
		..Graph::default()
	};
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
		("deadlock a step before a broken action", sooner, None, false),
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

/// A step of a [`Lift`] from every copy of one key to the copy `shift` on of another.
#[derive(Clone, Copy, Debug)]
pub struct Turn {
	pub from: u8,
	pub to: u8,
	pub shift: u8,
	pub classes: u8,
	/// Whether it breaks the action rule, and whether it must stop for `StepsSettle` to hold.
	/// Turns alike in all but their classes are one step to TLC, so they share both.
	pub banned: bool,
	pub busy: bool,
}

impl Turn {
	/// Whether it leads back to the state it leaves. One that only keeps its key does not.
	pub fn stutters(&self) -> bool {
		self.from == self.to && self.shift == 0
	}
}

/// States that pair a key with an inner state, which no rule or property reads alone, so matching
/// them by key is sound though a step may keep the key and still move.
#[derive(Clone, Debug)]
pub struct Lift {
	pub keys: u8,
	/// How many inner states each key has.
	pub copies: u8,
	pub turns: Vec<Turn>,
	/// The keys that break the invariant, and those `p` and `q` hold at.
	pub broken: u8,
	pub p: u8,
	pub q: u8,
	/// The same states as plain nodes, `key * copies + inner`, each turn an edge from each inner
	/// state in order.
	pub flat: Graph,
}

impl Lift {
	pub fn random(seed: u64) -> Self {
		let mut random = Random(seed ^ 0x6c69_6674);
		let (keys, copies) = [(1, 2), (1, 3), (2, 2), (2, 3), (2, 4), (3, 2), (4, 2)][random.below(7) as usize];
		let mut turns: Vec<Turn> = Vec::new();
		for _ in 0..1 + random.below(u64::from(keys) * 2 + 2) {
			let from = random.below(keys.into()) as u8;
			// A quarter keep the key, moving only the inner state if at all.
			let to = match random.below(4) {
				0 => from,
				_ => random.below(keys.into()) as u8,
			};
			let mut turn = Turn {
				from,
				to,
				shift: random.below(copies.into()) as u8,
				classes: random.below(1 << CLASSES) as u8,
				banned: random.below(6) == 0,
				busy: random.below(3) == 0,
			};
			let alike = |other: &&Turn| (other.from, other.to, other.shift) == (from, to, turn.shift);
			if let Some(&Turn { banned, busy, .. }) = turns.iter().find(alike) {
				(turn.banned, turn.busy) = (banned, busy);
			}
			turns.push(turn);
		}
		let rules = seed % 4;
		if !matches!(rules, 1 | 3) {
			turns.iter_mut().for_each(|turn| turn.banned = false);
		}
		let broken = if matches!(rules, 0 | 3) {
			random.mask(keys, 4)
		} else {
			0
		};
		let (p, q) = (random.mask(keys, 2), random.mask(keys, 3));
		// Every node whose key is in `mask`, and the edges of a turn.
		let spread = |mask| {
			let nodes = (0..keys * copies).filter(|node| has(mask, node / copies));
			nodes.fold(0, |set, node| set | 1 << node)
		};
		let edges = |turn: &Turn| {
			let Turn {
				from,
				to,
				shift,
				classes,
				..
			} = *turn;
			(0..copies).map(move |inner| Edge {
				from: from * copies + inner,
				to: to * copies + (inner + shift) % copies,
				classes,
			})
		};
		let steps = |picked: fn(&&Turn) -> bool| {
			let picked = turns.iter().filter(picked).flat_map(edges);
			picked.map(|edge| (edge.from, edge.to)).collect()
		};
		let flat = Graph {
			nodes: keys * copies,
			edges: turns.iter().flat_map(edges).collect(),
			strong: std::array::from_fn(|_| random.below(2) == 0),
			broken: spread(broken),
			banned: steps(|turn| turn.banned),
			deadlock: matches!(rules, 2 | 3),
			p: spread(p),
			q: spread(q),
			busy: steps(|turn| turn.busy),
			..Graph::default()
		};
		Self {
			keys,
			copies,
			turns,
			broken,
			p,
			q,
			flat,
		}
	}

	/// As [`Graph::validate`], for a search by key: its cycle returns to the key it left, so repeat
	/// it by the same turns until the inner state returns too.
	pub fn validate(&self, violation: &Violation<Trace<At<'_>>>) {
		let events = &violation.trace().events;
		let stem = self.flat.walk(0, events);
		let last = *stem.last().unwrap();
		let Some(lap) = violation.cycle() else {
			return self.flat.validate(violation);
		};
		assert_eq!(
			violation.replay().finish().node,
			*self.flat.walk(last, lap).last().unwrap()
		);
		let mut node = last;
		let mut cycle = Vec::new();
		for _ in 0..self.copies {
			for &event in lap {
				let copies = usize::from(self.copies);
				let event = event / copies * copies + usize::from(node % self.copies);
				cycle.push(event);
				node = self.flat.edges[event].to;
			}
			assert_eq!(node / self.copies, last / self.copies, "the cycle leaves its key");
		}
		assert_eq!(cycle[..lap.len()], *lap);
		self.flat.confirm(&violation.rule, events, Some(&cycle));
	}
}

pub const REFINEMENT: [&str; 3] = ["RefinementInit", "RefinementStep", "RefinementQuiet"];

/// A concrete graph held to an abstract one, `map` taking each of its nodes to the node it stands for.
#[derive(Clone, Debug)]
pub struct Simulation {
	/// Without rules of its own.
	pub concrete: Graph,
	/// Whose invariant, action and deadlock rules apply to the projection.
	pub specification: Graph,
	pub map: Vec<u8>,
	/// The node the specification starts at.
	pub start: u8,
}

impl Simulation {
	pub fn random(seed: u64) -> Self {
		let mut random = Random(seed ^ 0x7265_6669);
		let mut concrete = Graph::random(random.next()).lawful();
		let nodes = 2 + random.below(3) as u8;
		let map: Vec<_> = (0..concrete.nodes).map(|_| random.below(nodes.into()) as u8).collect();
		let edge = |from, to| Edge { from, to, classes: 0 };
		let mut edges: Vec<_> = (0..random.below(2))
			.map(|_| edge(random.below(nodes.into()) as u8, random.below(nodes.into()) as u8))
			.collect();
		// Most steps are ones the specification takes, or few graphs would pass.
		for step in &concrete.edges {
			let (from, to) = (map[step.from as usize], map[step.to as usize]);
			if from != to && random.below(6) != 0 {
				edges.push(edge(from, to));
			}
		}
		// Most nodes lead on, or nearly every graph would stop early.
		for node in 0..concrete.nodes {
			if random.below(3) != 0 {
				concrete.edges.push(edge(node, node));
			}
		}
		let start = if random.below(6) == 0 {
			random.below(nodes.into()) as u8
		} else {
			map[0]
		};
		let banned = if random.below(2) == 0 {
			random.steps(&edges, 6)
		} else {
			Vec::new()
		};
		let broken = if random.below(4) == 0 { random.mask(nodes, 4) } else { 0 };
		let specification = Graph {
			nodes,
			broken,
			banned,
			deadlock: random.below(4) != 0,
			edges,
			..Graph::default()
		};
		Self {
			concrete,
			specification,
			map,
			start,
		}
	}

	/// The node `node` stands for.
	pub fn project(&self, node: u8) -> u8 {
		self.map[node as usize]
	}

	/// Whether `rule` breaks at `node`, `depth` steps in.
	fn breaks_at(&self, rule: &str, node: u8, depth: usize) -> bool {
		let at = self.project(node);
		let stuck = |graph: &Graph, node| graph.edges.iter().all(|edge| edge.from != node);
		let stops = stuck(&self.concrete, node);
		match rule {
			"RefinementInit" => depth == 0 && at != self.start,
			"RefinementQuiet" => stops && !stuck(&self.specification, at),
			INVARIANT => has(self.specification.broken, at),
			DEADLOCK => stops && stuck(&self.specification, at) && self.specification.deadlock,
			_ => false,
		}
	}

	/// Whether `rule` breaks by a step between two nodes.
	fn breaks_by(&self, rule: &str, from: u8, to: u8) -> bool {
		let step = (self.project(from), self.project(to));
		let edges = &self.specification.edges;
		step.0 != step.1
			&& match rule {
				"RefinementStep" => edges.iter().all(|edge| (edge.from, edge.to) != step),
				ACTION => self.specification.banned.contains(&step),
				_ => false,
			}
	}

	/// The fewest steps that break a rule, and every rule some reachable node or step breaks.
	pub fn broken(&self) -> (Option<usize>, Vec<&'static str>) {
		let rules = [REFINEMENT.as_slice(), &[INVARIANT, ACTION, DEADLOCK]].concat();
		let mut depths = [None; 8];
		depths[0] = Some(0);
		for depth in 0..8 {
			for edge in &self.concrete.edges {
				if depths[edge.from as usize] == Some(depth) {
					depths[edge.to as usize].get_or_insert(depth + 1);
				}
			}
		}
		let depth = |node: u8| depths[node as usize];
		let found = rules.into_iter().filter_map(|rule| {
			let at = (0..self.concrete.nodes).filter_map(|node| Some((node, depth(node)?)));
			let at = at.filter(|&(node, depth)| self.breaks_at(rule, node, depth));
			let by = self.concrete.edges.iter();
			let by = by.filter_map(|edge| Some((edge, depth(edge.from)? + 1)));
			let by = by.filter(|(edge, _)| self.breaks_by(rule, edge.from, edge.to));
			let shortest = at.map(|(_, depth)| depth).chain(by.map(|(_, depth)| depth)).min()?;
			Some((shortest, rule))
		});
		let found: Vec<_> = found.collect();
		let shortest = found.iter().map(|&(depth, _)| depth).min();
		(shortest, found.into_iter().map(|(_, rule)| rule).collect())
	}

	/// Panic unless the end of `events` breaks `rule`.
	pub fn confirm(&self, rule: &str, events: &[usize]) {
		let path = self.concrete.walk(0, events);
		let last = path[path.len() - 1];
		let by = path.len() > 1 && self.breaks_by(rule, path[path.len() - 2], last);
		assert!(by || self.breaks_at(rule, last, events.len()), "{path:?} keeps {rule}");
	}
}
