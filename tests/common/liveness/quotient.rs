//! Graphs whose nodes are copies of a smaller graph's, to search by which node each copies.

use klaw::builder::{AuditReady, Full, Quotient, Unaudited};
use klaw::{Checker, Counterexample, Error, Property, Report, Trace, Violation, checker};

use super::super::support::violation;
use super::deadline::Deadline;
use super::past::Rule;
use super::recover::{self, Reach};
use super::{Promise, Promises, Prop, Walk, WalkStep, has, validate, walk};

/// A walk whose nodes are copies of a smaller graph's, `key` mapping each to the one it copies.
pub struct Copies {
	pub init: Walk,
	pub key: [u8; 8],
	pub prop: Prop,
}

/// Which node each copy copies, `copies[u]` of each `u`.
pub fn keys(copies: &[u8]) -> [u8; 8] {
	let mut key = [0; 8];
	let nodes = (0..).zip(copies).flat_map(|(u, &n)| (0..n).map(move |_| u));
	for (slot, u) in key.iter_mut().zip(nodes) {
		*slot = u;
	}
	key
}

/// The mask over copies whose nodes are in `mask`.
pub fn spread(mask: u64, nodes: u8, key: &[u8; 8]) -> u64 {
	(0..nodes)
		.filter(|&s| has(mask, key[s as usize]))
		.fold(0, |set, s| set | 1 << s)
}

pub fn promises(next: &mut impl FnMut(u64) -> u64) -> Promises {
	Promises::random(next, |next| match next(3) {
		0 => Promise::Weak(next(2) as u16),
		1 => Promise::Strong(2 + next(2) as u16),
		_ => Promise::Weak(9),
	})
}

/// A step of the smaller graph, whose copies lead from copy `i` to copy `i + shift`, and whether
/// the step predicate fails on them.
pub type Edge = (u8, u8, u8, Promises, bool);

/// `copies` copies of each of `nodes` nodes, every one alike: renumbering the copies by any shift
/// maps the graph to itself. So each copy has a fair cycle through it where any has, and the
/// quotient's stems are as long as the graph's.
pub fn lift(nodes: u8, copies: u8, edges: &[Edge], prop: Prop) -> Copies {
	let key = keys(&vec![copies; nodes as usize]);
	let total = nodes * copies;
	let mut steps = Vec::new();
	let mut bad = 0;
	for &(u, v, shift, class, fails) in edges {
		for i in 0..copies {
			let (from, to) = (u * copies + i, v * copies + (i + shift) % copies);
			steps.push((from, to, class));
			bad |= u64::from(fails) << (from * 8 + to);
		}
	}
	let prop = match prop {
		Prop::Eventually(p) => Prop::Eventually(spread(p, total, &key)),
		Prop::Settles(p) => Prop::Settles(spread(p, total, &key)),
		Prop::LeadsTo(p, q) => Prop::LeadsTo(spread(p, total, &key), spread(q, total, &key)),
		Prop::StepsSettle(_) => Prop::StepsSettle(bad),
	};
	Copies {
		init: walk(total, &steps),
		key,
		prop,
	}
}

pub fn edges(next: &mut impl FnMut(u64) -> u64, nodes: u8, copies: u8) -> Vec<Edge> {
	(0..next(8))
		.map(|_| {
			(
				next(u64::from(nodes)) as u8,
				next(u64::from(nodes)) as u8,
				next(u64::from(copies)) as u8,
				promises(next),
				next(3) == 0,
			)
		})
		.collect()
}

/// The key a step leads to, the classes it takes, and whether the step predicate fails on it.
pub type Shape = (u8, Vec<(u16, bool)>, bool);

impl Copies {
	pub fn checker(&self) -> Checker<'static, Walk, Full, Quotient<impl Fn(&Walk) -> u8 + use<>>, Unaudited> {
		let key = self.key;
		checker(self.init.clone()).quotient(move |w: &Walk| key[w.at as usize])
	}

	pub fn live<'a>(
		&self,
		checker: Checker<'a, Walk, Full, Quotient<impl Fn(&Walk) -> u8 + 'a>, impl AuditReady>,
	) -> Result<Report<Trace<Walk>>, Error<Trace<Walk>>> {
		checker.property(self.prop.property()).live()
	}

	pub fn key(&self, node: u8) -> u8 {
		self.key[node as usize]
	}

	/// What a quotient must preserve of a step, or `None` of a stutter.
	pub fn shape(&self, &(from, to, promises): &WalkStep) -> Option<Shape> {
		let bad = matches!(self.prop, Prop::StepsSettle(bad) if has(bad, from * 8 + to));
		(from != to).then(|| (self.key(to), promises.classes(), bad))
	}

	/// Repeat the cycle, by the steps each lap that match the first's, until it returns to a
	/// state it began a lap in, then check that lasso against the machine alone.
	pub fn validate(&self, mut violation: Violation<Trace<Walk>>) {
		let steps = &self.init.spec.steps;
		let Counterexample::Lasso { stem, cycle } = &mut violation.path else {
			panic!("a lasso");
		};
		let lap = std::mem::take(&mut cycle.events);
		let mut at = 0;
		for &event in &stem.events {
			assert_eq!(steps[event].0, at, "the stem replays");
			at = steps[event].1;
		}
		let shapes: Vec<_> = lap.iter().map(|&event| self.shape(&steps[event])).collect();
		assert!(shapes.iter().all(Option::is_some), "a stutter in a cycle");
		let mut starts = vec![at];
		let mut events = lap;
		let mut laps = Vec::new();
		let first = loop {
			for &event in &events {
				assert_eq!(steps[event].0, at, "the cycle replays");
				at = steps[event].1;
			}
			assert_eq!(self.key(at), self.key(starts[0]), "the cycle returns to its key");
			laps.push(events);
			if let Some(first) = starts.iter().position(|&s| s == at) {
				break first;
			}
			starts.push(at);
			let mut from = at;
			events = shapes
				.iter()
				.map(|shape| {
					let event = steps
						.iter()
						.position(|step| step.0 == from && self.shape(step) == *shape)
						.expect("a state sharing the key takes the same step");
					from = steps[event].1;
					event
				})
				.collect();
		};
		cycle.events = laps.split_off(first).concat();
		cycle.init.at = at;
		stem.events.extend(laps.concat());
		validate(&self.init, self.prop, &violation);
	}

	/// The stem's length, if the property breaks, which each way to match states agrees on, and
	/// whether the cycle steps within a key.
	pub fn run(&self) -> Option<(usize, bool)> {
		let context = || format!("{:?} on {:?} by {:?}", self.prop, self.init.spec.steps, self.key);
		let mut found = Vec::new();
		for result in [
			self.live(self.checker().assume_sound()),
			self.live(self.checker().fingerprint().assume_sound()),
			self.live(self.checker().audit()),
			self.live(self.checker().fingerprint().audit()),
		] {
			if result.is_ok() {
				found.push(None);
				continue;
			}
			let violation = violation(result);
			let steps = &self.init.spec.steps;
			let within = violation.cycle().expect("a lasso").iter().any(|&event| {
				let (from, to, _) = steps[event];
				self.key(from) == self.key(to)
			});
			found.push(Some((violation.trace().events.len(), within)));
			self.validate(violation);
		}
		assert!(found.iter().all(|got| *got == found[0]), "{found:?}: {}", context());
		found[0]
	}
}

/// A property of each kind a `live` search takes.
#[derive(Clone, Copy, Debug)]
pub enum Mixed {
	/// The one a [`Copies`] holds.
	Fair,
	Past(Rule),
	Deadline(Deadline),
	Recover(Reach),
}

pub const NAMES: [&str; 4] = ["0", "1", "2", "3"];

impl Mixed {
	/// The property as either scope takes it, unless it needs fairness.
	pub fn graph(self, name: &'static str, nodes: u8) -> Option<Property<'static, Walk, klaw::Graph>> {
		match self {
			Self::Fair => None,
			Self::Past(rule) => Some(rule.property(name)),
			Self::Deadline(deadline) => Some(deadline.named(name)),
			Self::Recover(reach) => Some(reach.property(name, nodes)),
		}
	}
}

/// A random lift, with a property of each kind over it in any order.
pub fn mixed(next: &mut impl FnMut(u64) -> u64) -> (Copies, [Mixed; 4]) {
	let (nodes, copies) = [(1, 2), (2, 2), (2, 3), (3, 2), (4, 2)][next(5) as usize];
	let total = nodes * copies;
	let edges = edges(next, nodes, copies);
	let prop = match next(2) {
		0 => Prop::random(next, nodes),
		_ => Prop::Settles(u64::MAX),
	};
	let lifted = lift(nodes, copies, &edges, prop);
	let over = |set| spread(set, total, &lifted.key);

	let small = Deadline::random(next, nodes);
	let reach = recover::reach(next, nodes);
	let mut mixed = [
		Mixed::Fair,
		Mixed::Past(Rule::random(next, nodes).map(over)),
		Mixed::Deadline(Deadline {
			from: small.from.map(over),
			target: over(small.target),
			..small
		}),
		Mixed::Recover(Reach {
			from: over(reach.from),
			target: over(reach.target),
			..reach
		}),
	];
	for i in (1..mixed.len()).rev() {
		mixed.swap(i, next(i as u64 + 1) as usize);
	}
	(lifted, mixed)
}

/// Each of `mixed`, for a `live` search of `lifted`.
pub fn named(lifted: &Copies, mixed: &[Mixed; 4]) -> Vec<Property<'static, Walk, klaw::Liveness>> {
	(mixed.iter().zip(NAMES))
		.map(|(kind, name)| {
			let nodes = lifted.init.spec.nodes;
			kind.graph(name, nodes)
				.map(Into::into)
				.unwrap_or_else(|| lifted.prop.named(name))
		})
		.collect()
}

pub const LIFTS: usize = 6_000;

pub fn lifts() -> impl Iterator<Item = Copies> {
	let mut next = super::random(0x510e_527f_ade6_82d1);
	(0..LIFTS).map(move |_| {
		let (nodes, copies) = [(1, 2), (1, 3), (1, 6), (2, 2), (2, 3), (3, 2)][next(6) as usize];
		let edges = edges(&mut next, nodes, copies);
		lift(nodes, copies, &edges, Prop::random(&mut next, nodes))
	})
}
