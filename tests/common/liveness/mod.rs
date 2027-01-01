//! Walks along random graphs, and what brute force says of their fair behaviors.
#![allow(dead_code, reason = "each suite that shares this uses its own part of it")]

pub mod deadline;
pub mod nine;
pub mod past;
pub mod quotient;
pub mod recover;

use std::collections::VecDeque;
use std::fmt;
use std::hash::Hash;
use std::sync::Arc;

use klaw::{Counterexample, Error, Fair, Fairness, Graph, Machine, Property, Report, Step, Trace, Violation, checker};

type Outcome = Result<Report<Trace<Walk>>, Error<Trace<Walk>>>;

/// Run the same property with and without fairness, in each matching and audit mode.
pub fn every_mode(
	init: &Walk,
	graph: Property<'static, Walk, Graph>,
	live: Property<'static, Walk>,
) -> [(Outcome, Outcome); 4] {
	let (graph, live) = ([graph], [live]);
	let plain = || checker(init.clone());
	let hashed = || plain().fingerprint().assume_sound();
	let audited = || plain().audit();
	let both = || audited().fingerprint();
	[
		(
			plain().with_properties(graph.iter()).properties(),
			plain().with_properties(live.iter()).live(),
		),
		(
			hashed().with_properties(graph.iter()).properties(),
			hashed().with_properties(live.iter()).live(),
		),
		(
			audited().with_properties(graph.iter()).properties(),
			audited().with_properties(live.iter()).live(),
		),
		(
			both().with_properties(graph.iter()).properties(),
			both().with_properties(live.iter()).live(),
		),
	]
}

/// What a [`Walk`] step is promised, by numbered class.
pub type Promise = Fairness<u16>;

/// What a [`Walk`] step pushes, repeats and all.
#[derive(Clone, Copy, Debug)]
pub struct Promises(pub [Promise; 3]);

impl Promises {
	/// Each class promised, once, in order, and whether strongly.
	pub fn classes(self) -> Vec<(u16, bool)> {
		let mut classes: Vec<_> = (self.0.into_iter())
			.filter_map(|promise| match promise {
				Promise::Unfair => None,
				Promise::Weak(class) => Some((class, false)),
				Promise::Strong(class) => Some((class, true)),
			})
			.collect();
		classes.sort_unstable();
		classes.dedup();
		classes
	}

	pub fn has(self, promise: Promise) -> bool {
		self.0.contains(&promise)
	}

	/// Up to three of `one`, which may repeat.
	pub fn random(
		next: &mut impl FnMut(u64) -> u64,
		mut one: impl FnMut(&mut dyn FnMut(u64) -> u64) -> Promise,
	) -> Self {
		let mut promises = [N; 3];
		// Anywhere among the three, so some follow an unfair one.
		for promise in &mut promises {
			if next(3) == 0 {
				*promise = one(next);
			}
		}
		Self(promises)
	}
}

impl From<Promise> for Promises {
	fn from(promise: Promise) -> Self {
		Self([promise, N, N])
	}
}

pub type WalkStep<P = Promises> = (u8, u8, P);

/// A directed graph whose events are its steps, each with the promise it carries.
pub struct Spec {
	pub nodes: u8,
	pub steps: Vec<WalkStep>,
}

/// A walk along a [`Spec`]; only the node is the state.
#[derive(Clone)]
pub struct Walk {
	pub at: u8,
	pub spec: Arc<Spec>,
}

impl fmt::Debug for Walk {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		write!(f, "{}", self.at)
	}
}

impl PartialEq for Walk {
	fn eq(&self, other: &Self) -> bool {
		self.at == other.at
	}
}

impl Eq for Walk {}

impl Hash for Walk {
	fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
		self.at.hash(state);
	}
}

impl Machine for Walk {
	/// The step's index in the spec.
	type Event = usize;

	fn step(&self, step: &usize, cx: Step<'_, Self>) -> klaw::Transition {
		let (from, to, _) = self.spec.steps[*step];
		if from != self.at {
			return cx.refuse();
		}
		// A stutter by an even step leaves the state alone, and by an odd one rewrites it.
		if from != to || *step % 2 == 1 {
			cx.update(|next| next.at = to)
		} else {
			cx.stay().done()
		}
	}

	fn events(&self, out: &mut Vec<usize>) {
		out.extend(0..self.spec.steps.len());
	}

	fn quiet(&self) -> Result<(), &'static str> {
		Ok(())
	}
}

impl Fair for Walk {
	type Class = u16;

	fn fairness(&self, step: &usize, next: &Self, out: &mut Vec<Promise>) {
		let (from, to, promises) = self.spec.steps[*step];
		assert_eq!((self.at, next.at), (from, to), "asked about another step");
		assert_ne!(from, to, "asked about a stutter");
		assert!(out.is_empty(), "asked with promises left");
		out.extend(promises.0);
	}
}

pub fn walk<P: Copy + Into<Promises>>(nodes: u8, steps: &[WalkStep<P>]) -> Walk {
	Walk {
		at: 0,
		spec: Arc::new(Spec {
			nodes,
			steps: steps
				.iter()
				.map(|&(from, to, promises)| (from, to, promises.into()))
				.collect(),
		}),
	}
}

/// Whether `bit` is in the set `mask`.
pub fn has(mask: u64, bit: u8) -> bool {
	mask >> bit & 1 == 1
}

/// A property over node sets: the nodes each predicate holds at, or for `StepsSettle` the
/// steps `from * 8 + to` it fails on.
#[derive(Clone, Copy, Debug)]
pub enum Prop {
	Eventually(u64),
	Settles(u64),
	LeadsTo(u64, u64),
	StepsSettle(u64),
}

impl Prop {
	pub fn property(self) -> Property<'static, Walk, klaw::Liveness> {
		self.named("prop")
	}

	pub fn named(self, name: &'static str) -> Property<'static, Walk, klaw::Liveness> {
		self.strict(name).allow_vacuous()
	}

	/// As [`named`](Self::named), but one that never applies is an error.
	pub fn strict(self, name: &'static str) -> Property<'static, Walk, klaw::Liveness> {
		match self {
			Prop::Eventually(p) => Property::eventually(name, move |w: &Walk| has(p, w.at)),
			Prop::Settles(p) => Property::settles(name, move |w: &Walk| has(p, w.at)),
			Prop::LeadsTo(p, q) => Property::leads_to(name, move |w: &Walk| has(p, w.at), move |w: &Walk| has(q, w.at)),
			Prop::StepsSettle(bad) => {
				Property::steps_settle(name, move |a: &Walk, b: &Walk| !has(bad, a.at * 8 + b.at))
			}
		}
	}

	/// The nodes it applies at, unless it always does.
	pub fn trigger(self) -> Option<u64> {
		match self {
			Prop::LeadsTo(from, _) => Some(from),
			_ => None,
		}
	}

	pub fn random(next: &mut impl FnMut(u64) -> u64, nodes: u8) -> Self {
		match next(4) {
			0 => Prop::Eventually(next(1 << nodes)),
			1 => Prop::Settles(next(1 << nodes)),
			2 => Prop::LeadsTo(next(1 << nodes), next(1 << nodes)),
			_ => Prop::StepsSettle(next(1 << 48)),
		}
	}
}

/// The steps that change the node; the rest stutter.
pub fn moves(spec: &Spec) -> impl Iterator<Item = &WalkStep> {
	spec.steps.iter().filter(|(from, to, _)| from != to)
}

/// The nodes reachable from `from` through nodes in `within`, with their distances.
pub fn distances(spec: &Spec, from: u8, within: u64) -> Vec<Option<usize>> {
	let mut dist = vec![None; spec.nodes as usize];
	if !has(within, from) {
		return dist;
	}
	dist[from as usize] = Some(0);
	let mut queue = VecDeque::from([from]);
	while let Some(u) = queue.pop_front() {
		for &(a, b, _) in moves(spec) {
			if a == u && has(within, b) && dist[b as usize].is_none() {
				dist[b as usize] = Some(dist[u as usize].expect("queued") + 1);
				queue.push_back(b);
			}
		}
	}
	dist
}

/// Every promise some moving step carries.
pub fn promised(spec: &Spec) -> impl Iterator<Item = Promise> {
	moves(spec).flat_map(|(_, _, promises)| promises.0)
}

/// Whether `class` is owed a step by a behavior visiting `nodes` infinitely often.
pub fn owed(spec: &Spec, class: Promise, nodes: &[u8]) -> bool {
	let mut enabled = nodes
		.iter()
		.map(|&s| moves(spec).any(|&(a, _, c)| a == s && c.has(class)));
	match class {
		Promise::Unfair => false,
		Promise::Weak(_) => enabled.all(|e| e),
		Promise::Strong(_) => enabled.any(|e| e),
	}
}

/// The shortest stem of a lasso breaking `prop`, by trying every set of nodes a behavior
/// could visit forever, taking every step among them, or `None` if every fair behavior
/// keeps it.
pub fn oracle(spec: &Spec, prop: Prop) -> Option<usize> {
	let all = (1u64 << spec.nodes) - 1;
	let (region, starts): (u64, Vec<(u8, usize)>) = match prop {
		Prop::Eventually(p) => (all & !p, vec![(0, 0)]),
		Prop::Settles(_) | Prop::StepsSettle(_) => (all, vec![(0, 0)]),
		Prop::LeadsTo(p, q) => {
			let depth = distances(spec, 0, all);
			let starts = (0..spec.nodes)
				.filter(|&s| has(p, s) && !has(q, s))
				.filter_map(|s| depth[s as usize].map(|d| (s, d)))
				.collect();
			(all & !q, starts)
		}
	};
	let mut best: Option<usize> = None;
	for set in 1..=all {
		if set & !region != 0 {
			continue;
		}
		let nodes: Vec<u8> = (0..spec.nodes).filter(|&s| has(set, s)).collect();
		let inside = |&&(a, b, _): &&WalkStep| has(set, a) && has(set, b);
		let fair = promised(spec)
			.all(|class| !owed(spec, class, &nodes) || moves(spec).filter(inside).any(|&(_, _, c)| c.has(class)));
		let connected = nodes.iter().all(|&s| {
			let dist = distances(spec, s, set);
			nodes.iter().all(|&t| dist[t as usize].is_some())
		});
		let breaks = match prop {
			Prop::Eventually(_) | Prop::LeadsTo(..) => true,
			Prop::Settles(p) => set & !p != 0,
			Prop::StepsSettle(bad) => moves(spec).filter(inside).any(|&(a, b, _)| has(bad, a * 8 + b)),
		};
		if !fair || !connected || !breaks {
			continue;
		}
		let mut stems: Vec<usize> = starts
			.iter()
			.filter_map(|&(start, depth)| {
				let dist = distances(spec, start, region);
				nodes.iter().filter_map(|&s| dist[s as usize]).min().map(|d| depth + d)
			})
			.collect();
		// A trigger the behavior keeps visiting is never answered, however it got there.
		if let Prop::LeadsTo(p, _) = prop
			&& set & p != 0
		{
			let depth = distances(spec, 0, all);
			stems.extend(nodes.iter().filter_map(|&s| depth[s as usize]));
		}
		best = stems.into_iter().chain(best).min();
	}
	best
}

/// Check a lasso against the machine alone: it replays, its cycle closes, its cycle is
/// fair, and it breaks `prop`.
pub fn validate(init: &Walk, prop: Prop, violation: &Violation<Trace<Walk>>) {
	let spec = &init.spec;
	let cycle = violation.cycle().expect("a lasso");
	assert_eq!(violation.trace().init, *init);
	let mut path = vec![init.at];
	path.extend(violation.replay().steps().iter().map(|step| step.state.at));
	let stem = violation.trace().events.len();
	assert_eq!(path.len() - 1, stem + cycle.len(), "every event replays");
	assert_eq!(path[path.len() - 1], path[stem], "the cycle closes");
	let Counterexample::Lasso { cycle: closed, .. } = &violation.path else {
		panic!("a lasso");
	};
	assert_eq!(closed.init.at, path[stem], "the cycle starts where the stem ends");
	assert_eq!(closed.replay().finish().at, path[stem], "the cycle replays alone");

	let looped = &path[stem..];
	let taken: Vec<&WalkStep> = cycle
		.iter()
		.map(|&event| &spec.steps[event])
		.filter(|(a, b, _)| a != b)
		.collect();
	for class in promised(spec) {
		let starved = owed(spec, class, looped) && !taken.iter().any(|&&(_, _, c)| c.has(class));
		assert!(!starved, "{class:?} starved");
	}

	match prop {
		Prop::Eventually(p) => assert!(path.iter().all(|&s| !has(p, s))),
		Prop::Settles(p) => assert!(looped.iter().any(|&s| !has(p, s))),
		Prop::LeadsTo(p, q) => {
			assert!(looped.iter().all(|&s| !has(q, s)));
			let answered = path.iter().rposition(|&s| has(q, s)).map_or(0, |i| i + 1);
			assert!(path[answered..].iter().any(|&s| has(p, s)), "a trigger left unanswered");
		}
		Prop::StepsSettle(bad) => assert!(taken.iter().any(|(a, b, _)| has(bad, a * 8 + b))),
	}
}

/// Check that `violation` says of each class a reachable step promises why its cycle owes it none:
/// the cycle takes it, never enables it, or disables it now and then, by the graph alone.
pub fn explains(init: &Walk, violation: &Violation<Trace<Walk>>) {
	let steps = &init.spec.steps;
	let stem = &violation.trace().events;
	let cycle = violation.cycle().expect("a lasso");
	// The node before each of the cycle's steps, or the one it stutters at.
	let mut nodes = vec![stem.last().map_or(init.at, |&event| steps[event].1)];
	nodes.extend(cycle.iter().map(|&event| steps[event].1));
	nodes.truncate(cycle.len().max(1));
	let reached = distances(&init.spec, init.at, u64::MAX);
	let mut classes: Vec<_> = moves(&init.spec)
		.filter(|step| reached[step.0 as usize].is_some())
		.flat_map(|step| step.2.classes())
		.collect();
	classes.sort_unstable();
	classes.dedup();

	let (mut taken, mut disabled, mut never) = (Vec::new(), Vec::new(), Vec::new());
	for (class, strong) in classes {
		let promise = if strong {
			Promise::Strong(class)
		} else {
			Promise::Weak(class)
		};
		let name = format!("{class:?}");
		let enabled = |&node: &u8| moves(&init.spec).any(|step| step.0 == node && step.2.has(promise));
		if let Some(at) = cycle.iter().position(|&event| steps[event].2.has(promise)) {
			taken.push((stem.len() + at + 1, name, strong));
		} else if !nodes.iter().any(enabled) {
			never.push((name, strong));
		} else {
			assert!(!strong, "starves strong class {class}");
			let at = nodes
				.iter()
				.position(|node| !enabled(node))
				.expect("a weak class starves");
			disabled.push((stem.len() + at, name));
		}
	}
	taken.sort_unstable();
	disabled.sort_unstable();
	never.sort_unstable();
	let said = violation.lasso_fairness().expect("a lasso explains its cycle");
	let said_taken = said.taken.iter().map(|one| (one.step, one.class.clone(), one.strong));
	let said_disabled = said.disabled_weak.iter().map(|one| (one.step, one.class.clone()));
	let said_never = said.never_enabled.iter().map(|one| (one.class.clone(), one.strong));
	assert_eq!(said_taken.collect::<Vec<_>>(), taken, "taken");
	assert_eq!(said_disabled.collect::<Vec<_>>(), disabled, "disabled");
	assert_eq!(said_never.collect::<Vec<_>>(), never, "never enabled");
}

pub const N: Promise = Promise::Unfair;
pub const W: Promise = Promise::Weak(0);
pub const S: Promise = Promise::Strong(0);

/// A pseudorandom number below its argument each call.
pub fn random(mut seed: u64) -> impl FnMut(u64) -> u64 {
	move |bound| {
		seed ^= seed << 13;
		seed ^= seed >> 7;
		seed ^= seed << 17;
		seed % bound
	}
}

pub const GRAPHS: usize = 10_000;

/// Generate a reproducible sequence of graphs and temporal properties.
pub fn graphs() -> impl Iterator<Item = (Walk, Prop)> {
	let mut next = random(0x9e37_79b9_7f4a_7c15);
	(0..GRAPHS).map(move |_| {
		let nodes = 1 + next(6) as u8;
		let steps: Vec<_> = (0..next(11))
			.map(|_| {
				let promises = quotient::promises(&mut next);
				(next(nodes.into()) as u8, next(nodes.into()) as u8, promises)
			})
			.collect();
		(walk(nodes, &steps), Prop::random(&mut next, nodes))
	})
}
