mod deadline;
mod past;
mod quotient;
mod recover;
mod threads;

use std::cell::Cell;
use std::collections::VecDeque;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use super::fair::{self, SEARCHED};
use super::store::{Chunks, Id, Offsets, Packed, Tag};
use super::*;
use crate::tests::{Colliding, SHARDS, shards, spread, violation};
use crate::{Disabled, Step, checker, step};

/// What a [`Walk`] step is promised, by numbered class.
type Promise = Fairness<u16>;

/// What a [`Walk`] step pushes, repeats and all.
#[derive(Clone, Copy, Debug)]
struct Promises([Promise; 3]);

impl Promises {
	/// Each class promised, once, in order, and whether strongly.
	fn classes(self) -> Vec<(u16, bool)> {
		let mut classes: Vec<_> = self.0.into_iter().filter_map(Fairness::promise).collect();
		classes.sort_unstable();
		classes.dedup();
		classes
	}

	fn has(self, promise: Promise) -> bool {
		self.0.contains(&promise)
	}

	/// Up to three of `one`, which may repeat.
	fn random(next: &mut impl FnMut(u64) -> u64, mut one: impl FnMut(&mut dyn FnMut(u64) -> u64) -> Promise) -> Self {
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

type WalkStep<P = Promises> = (u8, u8, P);

/// A directed graph whose events are its steps, each with the promise it carries.
struct Spec {
	nodes: u8,
	steps: Vec<WalkStep>,
}

/// A walk along a [`Spec`]; only the node is the state.
#[derive(Clone)]
struct Walk {
	at: u8,
	spec: Arc<Spec>,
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

	fn step(&self, step: usize, cx: &mut Step<'_, Self>) -> Result<(), Disabled> {
		let (from, to, _) = self.spec.steps[step];
		if from != self.at {
			return Err(Disabled);
		}
		// A stutter by an even step leaves the state alone, and by an odd one rewrites it.
		if from != to || step % 2 == 1 {
			cx.mutate().at = to;
		}
		Ok(())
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

impl Fair for Colliding {
	type Class = ();

	fn fairness(&self, _: &u8, _: &Self, out: &mut Vec<Fairness>) {
		out.push(Fairness::Weak(()));
	}
}

fn walk<P: Copy + Into<Promises>>(nodes: u8, steps: &[WalkStep<P>]) -> Walk {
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
fn has(mask: u64, bit: u8) -> bool {
	mask >> bit & 1 == 1
}

/// A property over node sets: the nodes each predicate holds at, or for `StepsSettle` the
/// steps `from * 8 + to` it fails on.
#[derive(Clone, Copy, Debug)]
enum Prop {
	Eventually(u64),
	Settles(u64),
	LeadsTo(u64, u64),
	StepsSettle(u64),
}

impl Prop {
	fn property(self) -> Property<'static, Walk> {
		self.named("prop")
	}

	fn named(self, name: &'static str) -> Property<'static, Walk> {
		match self {
			Prop::Eventually(p) => Property::eventually(name, move |w: &Walk| has(p, w.at)),
			Prop::Settles(p) => Property::settles(name, move |w: &Walk| has(p, w.at)),
			Prop::LeadsTo(p, q) => Property::leads_to(name, move |w: &Walk| has(p, w.at), move |w: &Walk| has(q, w.at)),
			Prop::StepsSettle(bad) => {
				Property::steps_settle(name, move |a: &Walk, b: &Walk| !has(bad, a.at * 8 + b.at))
			}
		}
	}

	fn random(next: &mut impl FnMut(u64) -> u64, nodes: u8) -> Self {
		match next(4) {
			0 => Prop::Eventually(next(1 << nodes)),
			1 => Prop::Settles(next(1 << nodes)),
			2 => Prop::LeadsTo(next(1 << nodes), next(1 << nodes)),
			_ => Prop::StepsSettle(next(1 << 48)),
		}
	}
}

/// The steps that change the node; the rest stutter.
fn moves(spec: &Spec) -> impl Iterator<Item = &WalkStep> {
	spec.steps.iter().filter(|(from, to, _)| from != to)
}

/// The nodes reachable from `from` through nodes in `within`, with their distances.
fn distances(spec: &Spec, from: u8, within: u64) -> Vec<Option<usize>> {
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
fn promised(spec: &Spec) -> impl Iterator<Item = Promise> {
	moves(spec).flat_map(|(_, _, promises)| promises.0)
}

/// Whether `class` is owed a step by a behavior visiting `nodes` infinitely often.
fn owed(spec: &Spec, class: Promise, nodes: &[u8]) -> bool {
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
fn oracle(spec: &Spec, prop: Prop) -> Option<usize> {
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
fn validate(init: &Walk, prop: Prop, violation: &Violation<Trace<Walk>>) {
	let spec = &init.spec;
	let cycle = violation.cycle().expect("a lasso");
	let mut at = init.clone();
	assert_eq!(violation.trace().init, at);
	let mut path = vec![at.at];
	for &event in violation.trace().events.iter().chain(cycle) {
		step::advance(&mut at, &event, &mut None, None).expect("replays");
		path.push(at.at);
	}
	let stem = violation.trace().events.len();
	assert_eq!(at.at, path[stem], "the cycle closes");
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

/// Check `prop` on `init` with both fingerprint and exact matching, which must agree,
/// validating any lasso, and return its stem and cycle as nodes.
fn run(init: &Walk, prop: Prop) -> Option<(Vec<u8>, Vec<u8>)> {
	let fingerprint = lasso(checker(init.clone()).fingerprint(), init, prop);
	let exact = lasso(checker(init.clone()), init, prop);
	assert_eq!(exact, fingerprint, "exact matching disagrees on {prop:?}");
	for audited in [
		checker(init.clone()).audit(),
		checker(init.clone()).fingerprint().audit(),
		checker(init.clone()).audit_limit(2),
	] {
		assert_eq!(
			lasso(audited, init, prop),
			fingerprint,
			"an audit disagrees on {prop:?}"
		);
	}
	fingerprint
}

fn lasso(checker: Checker<Walk>, init: &Walk, prop: Prop) -> Option<(Vec<u8>, Vec<u8>)> {
	let result = checker.live(&[prop.property()]);
	if result.is_ok() {
		return None;
	}
	let violation = violation(result);
	validate(init, prop, &violation);
	// The stem's states, then the cycle's, as one replay through both reaches them.
	let mut nodes: Vec<u8> = violation.replay().steps().iter().map(|step| step.state.at).collect();
	let cycle = nodes.split_off(violation.trace().events.len());
	Some((nodes, cycle))
}

const N: Promise = Promise::Unfair;
const W: Promise = Promise::Weak(0);
const S: Promise = Promise::Strong(0);

#[test]
fn weak_fairness_forbids_stopping() {
	let at_one = Prop::Eventually(0b10);
	// Unpromised, the walk may stop at 0 forever.
	assert_eq!(run(&walk(2, &[(0, 1, N)]), at_one), Some((vec![], vec![])));
	assert_eq!(run(&walk(2, &[(0, 1, W)]), at_one), None);
}

#[test]
fn strong_fairness_outlasts_flapping_where_weak_starves() {
	// 0 and 1 flap; only 1 may step to 2, so the step is enabled every other state.
	let flap = |fair| walk(3, &[(0, 1, Promise::Weak(1)), (1, 0, N), (1, 2, fair)]);
	let at_two = Prop::Eventually(0b100);
	assert_eq!(run(&flap(W), at_two), Some((vec![], vec![1, 0])));
	assert_eq!(run(&flap(S), at_two), None);
}

#[test]
fn strong_fairness_keeps_the_subcycle_that_never_enables_it() {
	// 1 enables the strongly fair exit to 2; 0 and 3 cycle on a weakly fair class without
	// ever enabling it, so that livelock survives once 1 is pruned.
	let init = walk(
		4,
		&[
			(0, 1, N),
			(1, 0, N),
			(1, 2, S),
			(0, 3, Promise::Weak(1)),
			(3, 0, Promise::Weak(1)),
		],
	);
	assert_eq!(run(&init, Prop::Eventually(0b100)), Some((vec![], vec![3, 0])));
}

#[test]
fn overlapping_classes_keep_a_behavior_disjoint_ones_forbid() {
	// 0 and 1 loop, and either exits to 2.
	let pc = |loops: Promises, exits: Promise| {
		let exits = exits.into();
		walk(3, &[(0, 1, loops), (1, 0, loops), (0, 2, exits), (1, 2, exits)])
	};
	let at_two = Prop::Eventually(0b100);
	let (next, exit) = (Promise::Weak(0), Promise::Weak(1));
	let loops = Promise::Strong(2);
	// `WF_pc(Next) /\ SF_pc(Loop)`: looping forever takes both.
	let livelock = Some((vec![], vec![1, 0]));
	assert_eq!(run(&pc(Promises([next, loops, N]), next), at_two), livelock);
	// In any order, and promised again.
	assert_eq!(run(&pc(Promises([loops, next, loops]), next), at_two), livelock);
	assert_eq!(run(&pc(Promises([N, loops, next]), next), at_two), livelock);
	// `WF_pc(Exit)` promises more: the exit is always enabled and never taken.
	assert_eq!(run(&pc(loops.into(), exit), at_two), None);
	// So does `WF_pc(Next) /\ SF_pc(Loop) /\ WF_pc(Exit)`.
	let both = walk(
		3,
		&[
			(0, 1, Promises([next, loops, N])),
			(1, 0, Promises([next, loops, N])),
			(0, 2, Promises([next, exit, N])),
			(1, 2, Promises([next, exit, N])),
		],
	);
	assert_eq!(run(&both, at_two), None);
}

#[test]
fn fairness_reads_where_a_step_leads() {
	/// Receiving drops the message at 0 and delivers it at 1, reaching 2, unless it is sent again.
	#[derive(Clone, Debug, PartialEq, Eq, Hash)]
	struct Link {
		at: u8,
		/// Whether only a receive that delivers takes the class.
		outcome: bool,
	}

	#[derive(Clone, Copy, Debug, PartialEq)]
	enum Event {
		Recv,
		Send,
	}

	impl Machine for Link {
		type Event = Event;

		fn step(&self, event: Event, cx: &mut Step<'_, Self>) -> Result<(), Disabled> {
			cx.mutate().at = match (self.at, event) {
				(0 | 1, Event::Recv) => self.at + 1,
				(1, Event::Send) => 0,
				_ => return Err(Disabled),
			};
			Ok(())
		}

		fn events(&self, out: &mut Vec<Event>) {
			out.extend([Event::Recv, Event::Send]);
		}

		fn quiet(&self) -> Result<(), &'static str> {
			Ok(())
		}
	}

	impl Fair for Link {
		type Class = &'static str;

		fn fairness(&self, event: &Event, next: &Self, out: &mut Vec<Fairness<&'static str>>) {
			out.push(Fairness::Weak("next"));
			if *event == Event::Recv && (next.at == 2 || !self.outcome) {
				out.push(Fairness::Strong("deliver"));
			}
		}
	}

	let delivers = || [Property::eventually("Delivers", |l: &Link| l.at == 2)];
	for run in [
		|c: Checker<'static, Link>| c,
		|c: Checker<'static, Link>| c.fingerprint().audit(),
	] {
		assert!(run(checker(Link { at: 0, outcome: true })).live(&delivers()).is_ok());
		// Promised by the event alone, a drop takes the class too, so drops may go on forever.
		let violation = violation(run(checker(Link { at: 0, outcome: false })).live(&delivers()));
		assert_eq!(violation.cycle(), Some(&[Event::Recv, Event::Send][..]));
	}
}

#[test]
fn a_class_keeps_one_strength_on_a_step_and_across_them() {
	let steps = [
		walk(2, &[(0, 1, Promises([W, S, N]))]),
		walk(2, &[(0, 1, Promises([S, Promise::Weak(1), W]))]),
		walk(
			3,
			&[(0, 1, Promises([Promise::Weak(1), W, N])), (1, 2, Promises([S, N, N]))],
		),
	];
	for init in steps {
		for audited in [false, true] {
			let mut checker = checker(init.clone());
			if audited {
				checker = checker.audit();
			}
			let live = std::panic::AssertUnwindSafe(|| drop(checker.live(&[Prop::Eventually(0).property()])));
			let panic = std::panic::catch_unwind(live).unwrap_err();
			let message = panic.downcast_ref::<String>().expect("a message");
			assert!(
				message.contains("promises class 0 both weak and strong fairness"),
				"{message}"
			);
		}
	}
}

#[test]
fn the_order_and_repeats_of_promises_say_nothing() {
	/// Two states stepping to each other, promised the same classes another way each call.
	#[derive(Clone, Debug)]
	struct Shuffled(bool, Rc<Cell<usize>>);

	impl PartialEq for Shuffled {
		fn eq(&self, other: &Self) -> bool {
			self.0 == other.0
		}
	}

	impl Eq for Shuffled {}

	impl Hash for Shuffled {
		fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
			self.0.hash(state);
		}
	}

	impl Machine for Shuffled {
		type Event = ();

		fn step(&self, (): (), cx: &mut Step<'_, Self>) -> Result<(), Disabled> {
			cx.mutate().0 = !self.0;
			Ok(())
		}

		fn events(&self, out: &mut Vec<()>) {
			out.push(());
		}
	}

	impl Fair for Shuffled {
		type Class = u16;

		fn fairness(&self, (): &(), _: &Self, out: &mut Vec<Promise>) {
			let call = self.1.replace(self.1.get() + 1);
			out.extend([W, Promise::Strong(1), Promise::Weak(2)]);
			out.rotate_left(call % 3);
			out.push([N, W][call % 2]);
		}
	}

	let init = || checker(Shuffled(false, Rc::default()));
	let never = [Property::eventually("Never", |_: &Shuffled| false)];
	for result in [
		init().live(&never),
		init().audit().live(&never),
		init().quotient(|s: &Shuffled| s.0).audit().live(&never),
	] {
		assert_eq!(violation(result).cycle().map(<[_]>::len), Some(2));
	}
}

#[test]
fn reports_a_flapping_choice_that_never_settles() {
	// A relay fed through 0 or 2 keeps switching, unfed at 1 and 3, as WarmSettle's
	// `Pick` livelock does; both steps are the system's own, so weakly fair.
	let react = Promise::Weak(0);
	let deliver = Promise::Weak(1);
	let flap = walk(4, &[(0, 1, react), (1, 2, deliver), (2, 3, react), (3, 0, deliver)]);
	let fed = Prop::Settles(0b0101);
	assert_eq!(run(&flap, fed), Some((vec![], vec![1, 2, 3, 0])));
	// Each switch changes the route, so the routes never settle either.
	let switch = Prop::StepsSettle(1 << 1 | 1 << (2 * 8 + 3));
	assert_eq!(run(&flap, switch), Some((vec![], vec![1, 2, 3, 0])));

	// Once fed through 2 the relay stays.
	let settled = walk(4, &[(0, 1, Promise::Weak(0)), (1, 2, Promise::Weak(1))]);
	assert_eq!(run(&settled, fed), None);
	assert_eq!(run(&settled, switch), None);
}

#[test]
fn leads_to_reports_a_shortest_stem_to_the_trigger() {
	// 1 and 3 trigger, and 2 answers.
	let answered = walk(4, &[(0, 1, W), (1, 2, Promise::Weak(1)), (2, 3, W), (3, 2, W)]);
	assert_eq!(run(&answered, Prop::LeadsTo(0b1010, 0b100)), None);
	// An unpromised step to the dead end 3 leaves 1 unanswered; stopping at 1 is unfair.
	let detour = walk(4, &[(0, 1, W), (1, 2, Promise::Weak(1)), (1, 3, N)]);
	assert_eq!(run(&detour, Prop::LeadsTo(0b10, 0b100)), Some((vec![1, 3], vec![])));
	// `[]<>Q`, no livelock away from 2: the answer keeps coming back, unless the walk
	// may stop at 3.
	assert_eq!(run(&answered, Prop::LeadsTo(0b1111, 0b100)), None);
	assert_eq!(run(&detour, Prop::LeadsTo(0b1111, 0b100)), Some((vec![1, 3], vec![])));
}

#[test]
fn leads_to_finds_a_trigger_inside_the_cycle() {
	// Repeating the ring from 0 visits the trigger 1 forever, unanswered, with no stem;
	// reaching 1 first takes a step.
	let ring = walk(2, &[(0, 1, W), (1, 0, W)]);
	assert_eq!(run(&ring, Prop::LeadsTo(0b10, 0)), Some((vec![], vec![1, 0])));
	// Two steps reach either the dead end 2 through the trigger 1, or the ring of 4 and the
	// trigger 5; on a tie the stem passes the trigger, so the cycle needs nothing more.
	let fork = walk(6, &[(0, 1, W), (1, 2, W), (0, 3, W), (3, 4, W), (4, 5, W), (5, 4, W)]);
	assert_eq!(run(&fork, Prop::LeadsTo(0b100010, 0)), Some((vec![1, 2], vec![])));
}

#[test]
fn checks_rules_before_properties() {
	#[derive(Clone, Debug, PartialEq, Eq, Hash)]
	struct Capped(u8);

	impl Machine for Capped {
		type Event = ();

		fn step(&self, (): (), cx: &mut Step<'_, Self>) -> Result<(), Disabled> {
			cx.mutate().0 += 1;
			Ok(())
		}

		fn invariant(&self) -> Result<(), &'static str> {
			if self.0 > 2 { Err("cap") } else { Ok(()) }
		}

		fn events(&self, out: &mut Vec<()>) {
			out.push(());
		}
	}

	impl Fair for Capped {
		type Class = ();

		fn fairness(&self, (): &(), _: &Self, out: &mut Vec<Fairness>) {
			out.push(Fairness::Unfair);
		}
	}

	// The predicates assume the invariant, as a property may, so they never see 3.
	let within = |c: &Capped| {
		assert!(c.0 <= 2, "saw a state breaking the invariant");
		false
	};
	let properties = [
		Property::eventually("never", within),
		Property::steps_settle("still", move |a, b| within(a) || within(b)),
	];
	for run in [checker(Capped(0)), checker(Capped(0)).audit()] {
		let violation = violation(run.live(&properties));
		assert_eq!(violation.rule, "cap");
		assert!(!violation.is_lasso());
	}
}

#[test]
fn replay_names_fairness_that_changed() {
	thread_local!(static CALLS: Cell<u32> = const { Cell::new(0) });

	/// Two states stepping to each other, whose every step takes a class of its own.
	#[derive(Clone, Debug, PartialEq, Eq, Hash)]
	struct Drift(bool);

	impl Machine for Drift {
		type Event = ();

		fn step(&self, (): (), cx: &mut Step<'_, Self>) -> Result<(), Disabled> {
			cx.mutate().0 = !self.0;
			Ok(())
		}

		fn events(&self, out: &mut Vec<()>) {
			out.push(());
		}
	}

	impl Fair for Drift {
		type Class = u32;

		fn fairness(&self, (): &(), _: &Self, out: &mut Vec<Fairness<u32>>) {
			out.push(Fairness::Weak(CALLS.replace(CALLS.get() + 1)));
		}
	}

	let panic =
		std::panic::catch_unwind(|| drop(checker(Drift(false)).live(&[Property::eventually("never", |_| false)])))
			.unwrap_err();
	let message = panic.downcast_ref::<String>().unwrap();
	assert!(
		message.contains("takes class 2, which the search never saw"),
		"{message}"
	);
}

#[test]
fn exact_matching_finds_a_cycle_through_a_hash_collision() {
	let init = Colliding { at: 0, exit: false };
	let at_one = [Property::eventually("AtOne", |c: &Colliding| c.at == 1)];
	let violation = violation(checker(init.clone()).live(&at_one));
	assert_eq!(violation.rule, "AtOne");
	assert!(violation.trace().events.is_empty());
	let states = violation
		.replay()
		.steps()
		.iter()
		.map(|step| step.state.at)
		.collect::<Vec<_>>();
	assert_eq!(states, [2, 0]);

	// A fingerprint merges 2 into 1, so the cycle through 2 goes unseen.
	let stats = checker(init).fingerprint().live(&at_one).unwrap().stats;
	assert_eq!(stats.distinct, 2);
}

#[test]
fn live_stops_at_a_bound() {
	let ring = walk(3, &[(0, 1, W), (1, 2, W), (2, 0, W)]);
	let Err(Error::Exceeded(exceeded)) = checker(ring).max_states(2).live(&[Prop::Eventually(0b100).property()]) else {
		panic!("expected the bound exceeded");
	};
	assert_eq!(exceeded.bound, crate::Bound::States(2));
	assert_eq!(exceeded.trace.events.len(), 2);
	// Nodes 0 and 1, each offered all three steps and taking its own alone.
	assert_eq!((exceeded.stats.refused, &exceeded.levels[..]), (2 * 2, &[1, 1][..]));
}

/// A pseudorandom number below its argument each call.
fn random(mut seed: u64) -> impl FnMut(u64) -> u64 {
	move |bound| {
		seed ^= seed << 13;
		seed ^= seed >> 7;
		seed ^= seed << 17;
		seed % bound
	}
}

/// Random graphs of up to six nodes, every property kind, against [`oracle`].
#[test]
fn matches_brute_force_on_random_graphs() {
	let mut next = random(0x9e37_79b9_7f4a_7c15);
	let mut broken = 0;
	// How many steps are promised under each number of classes.
	let mut overlaps = [0; 4];
	let cases = 10_000;
	for _ in 0..cases {
		let nodes = 1 + next(6) as u8;
		let steps: Vec<WalkStep> = (0..next(11))
			.map(|_| {
				let promises = Promises::random(&mut next, |next| match next(3) {
					0 => Promise::Weak(next(2) as u16),
					1 => Promise::Strong(2 + next(2) as u16),
					_ => Promise::Weak(9),
				});
				overlaps[promises.classes().len()] += 1;
				(next(u64::from(nodes)) as u8, next(u64::from(nodes)) as u8, promises)
			})
			.collect();
		let init = walk(nodes, &steps);
		let prop = Prop::random(&mut next, nodes);
		let expected = oracle(&init.spec, prop);
		let got = run(&init, prop).map(|(stem, _)| stem.len());
		assert_eq!(got, expected, "{prop:?} on {steps:?}");
		broken += usize::from(got.is_some());
	}
	// Both outcomes are well represented.
	assert!(
		(cases / 4..cases * 3 / 4).contains(&broken),
		"{broken} of {cases} broken"
	);
	assert!(overlaps.iter().all(|&n| n > 500), "{overlaps:?}");
}

/// The index of the first of `props` that [`oracle`] finds broken, and the length of its stem.
fn first_broken(init: &Walk, props: &[Prop]) -> Option<(usize, usize)> {
	(props.iter().enumerate()).find_map(|(i, &prop)| oracle(&init.spec, prop).map(|stem| (i, stem)))
}

/// Check `props` together on `init`, both ways to match states, on one thread and several: the
/// [`first_broken`] is reported, with a lasso as short as when checked alone.
fn matches_oracle_together(init: &Walk, props: &[Prop], expected: Option<(usize, usize)>) {
	const NAMES: [&str; 5] = ["0", "1", "2", "3", "4"];
	for (exact, threads) in [(false, None), (true, None), (false, Some(2)), (true, Some(3))] {
		let properties: Vec<_> = props.iter().zip(NAMES).map(|(prop, name)| prop.named(name)).collect();
		let mut checker = checker(init.clone());
		checker.fingerprint = !exact;
		let result = match threads {
			None => checker.live(&properties),
			Some(threads) => spread(checker, threads).live(&properties),
		};
		let Some((i, stem)) = expected else {
			assert!(result.is_ok(), "{props:?} on {:?}", init.spec.steps);
			continue;
		};
		let violation = violation(result);
		assert_eq!(
			(violation.rule, violation.trace().events.len()),
			(NAMES[i], stem),
			"{props:?} on {:?}",
			init.spec.steps
		);
		validate(init, props[i], &violation);
	}
}

/// Several properties sharing one graph, on graphs with and without cycles.
fn matches_brute_force_with_several_properties(shard: usize) {
	let mut next = random(0x6a09_e667_f3bc_c908);
	// How often each position was the first broken, and how often none was.
	let mut first = [0; 6];
	for case in 0..6_000 {
		let nodes = 2 + next(5) as u8;
		let steps: Vec<WalkStep> = (0..next(12))
			.map(|_| {
				let promises = Promises::random(&mut next, |next| match next(3) {
					0 | 1 => Promise::Weak(next(3) as u16),
					_ => Promise::Strong(3 + next(2) as u16),
				});
				let (from, to) = (next(u64::from(nodes)) as u8, next(u64::from(nodes)) as u8);
				// Every other graph is acyclic but for stutters.
				let (from, to) = if case % 2 == 0 {
					(from.min(to), from.max(to))
				} else {
					(from, to)
				};
				(from, to, promises)
			})
			.collect();
		let init = walk(nodes, &steps);
		// Some trivially true, so later ones are often reached.
		let props: Vec<Prop> = (0..1 + next(5))
			.map(|_| match next(8) {
				0 => Prop::Settles(u64::MAX),
				1 => Prop::StepsSettle(0),
				2 => Prop::LeadsTo(0, 0),
				3 => Prop::Eventually(1),
				_ => Prop::random(&mut next, nodes),
			})
			.collect();
		let expected = first_broken(&init, &props);
		first[expected.map_or(5, |(i, _)| i)] += 1;
		// Every shard tallies every graph, and checks only its own, by pairs so that each has
		// graphs with and without cycles.
		if case / 2 % SHARDS == shard {
			matches_oracle_together(&init, &props, expected);
		}
	}
	assert!(first.iter().all(|&n| n >= 50), "{first:?}");
}

shards!(matches_brute_force_with_several_properties);

/// As many classes as each width a packed label takes, up to past a byte, alone and overlapping.
#[test]
fn matches_brute_force_with_many_classes() {
	let mut next = random(0xbb67_ae85_84ca_a73b);
	let mut broken = 0;
	// Fewer of the large ones, whose brute force takes time quadratic in the classes.
	for (classes, cases) in [
		(0u64, 60),
		(1, 60),
		(2, 60),
		(3, 60),
		(4, 60),
		(15, 60),
		(16, 60),
		(255, 8),
		(256, 8),
		(300, 8),
	] {
		for case in 0..cases {
			let nodes = 2 + next(3) as u8;
			// Each class at least once, then some unfair steps, or none for one class alone.
			let unfair = if case % 2 == 0 { 0 } else { 1 + next(4) };
			let class = |i| match i {
				_ if i >= classes => Promise::Unfair,
				0..256 => Promise::Weak(i as u16),
				_ => Promise::Strong(i as u16),
			};
			let steps: Vec<WalkStep> = (0..classes + unfair)
				.map(|i| {
					// Every fourth graph overlaps its later classes with earlier ones.
					let overlaps = case % 4 > 1 && i > classes / 2;
					let other = if overlaps { class(next(i)) } else { N };
					let promises = Promises([class(i), other, N]);
					(next(u64::from(nodes)) as u8, next(u64::from(nodes)) as u8, promises)
				})
				.collect();
			let props = [Prop::random(&mut next, nodes), Prop::random(&mut next, nodes)];
			let init = walk(nodes, &steps);
			let expected = first_broken(&init, &props);
			matches_oracle_together(&init, &props, expected);
			broken += usize::from(expected.is_some());
		}
	}
	assert!((100..350).contains(&broken), "{broken} broken");
}

/// The states of the fair components left of `within`, by repeatedly closing reachability
/// over what is left and dropping what cannot be on a fair cycle: each state's component.
fn components(edges: &[Vec<(u32, Vec<usize>)>], strong: &[bool], within: u64) -> Vec<u64> {
	let n = edges.len();
	let mut left = within;
	loop {
		let inside = |s: usize| left >> s & 1 == 1;
		let mut reach: Vec<u64> = (0..n).map(|s| if inside(s) { 1 << s } else { 0 }).collect();
		loop {
			let before = reach.clone();
			for s in (0..n).filter(|&s| inside(s)) {
				for (to, _) in &edges[s] {
					reach[s] |= reach[*to as usize];
				}
			}
			if reach == before {
				break;
			}
		}
		let component: Vec<u64> = (0..n)
			.map(|s| {
				(0..n)
					.filter(|&t| reach[s] >> t & 1 == 1 && reach[t] >> s & 1 == 1)
					.fold(0, |set, t| set | 1 << t)
			})
			.collect();
		let fair = |s: usize| {
			let members = || (0..n).filter(|&t| component[s] >> t & 1 == 1);
			let enables = |t: usize, class| edges[t].iter().any(|(_, c)| c.contains(&class));
			(0..strong.len()).all(|class| {
				let taken = members().any(|t| {
					edges[t]
						.iter()
						.any(|(to, c)| c.contains(&class) && component[s] >> to & 1 == 1)
				});
				taken
					|| if strong[class] {
						!enables(s, class)
					} else {
						!members().all(|t| enables(t, class))
					}
			})
		};
		let keep = (0..n).filter(|&s| inside(s) && fair(s)).fold(0, |set, s| set | 1 << s);
		if keep == left {
			return component;
		}
		left = keep;
	}
}

/// Splitting parts of random graphs of up to 40 states, sparse to dense, into fair components
/// against [`components`], on one thread and several.
fn splits_into_the_fair_components(shard: usize) {
	let mut next = random(0x3c6e_f372_fe94_f82b);
	let mut kept = [0; 2];
	let mut overlapping = 0;
	for case in 0..3_000 {
		let n = 1 + next(40);
		let degree = 1 + next(3);
		let strong: Vec<bool> = (0..next(5)).map(|_| next(2) == 0).collect();
		// Most steps lead on, so tails, bridges, and small components are common.
		let back = 1 + next(8);
		// Whether a step may take several classes.
		let overlap = next(3) > 0;
		let edges: Vec<Vec<(u32, Vec<usize>)>> = (0..n)
			.map(|s| {
				(0..next(degree + 1))
					.filter_map(|_| {
						let to = if next(back) == 0 { next(n) } else { s + 1 + next(6) };
						let classes = strong.len() as u64;
						let mut taken: Vec<usize> = (0..if overlap { 3 } else { 1 })
							.map(|_| next(3 * classes + 1))
							.filter(|&c| c < classes)
							.map(|c| c as usize)
							.collect();
						canonical(&mut taken);
						(to < n && to != s).then_some((to as u32, taken))
					})
					.collect()
			})
			.collect();
		let mut graph = StateGraph::new(0);
		graph.strong.clone_from(&strong);
		for out in &edges {
			graph.state();
			for (to, classes) in out {
				graph.edge(*to, classes);
			}
		}
		graph.end();
		let flat = || edges.iter().flatten().enumerate();
		assert!(flat().all(|(e, (_, classes))| graph.classes(e).eq(classes.iter().copied())));
		assert!(flat().all(|(e, (_, classes))| graph.has_classes(e) == !classes.is_empty()));
		// Only an edge taking several classes costs the graph any sets.
		let overlaps = flat().any(|(_, (_, classes))| classes.len() > 1);
		assert_eq!(graph.sets.len() > 0, overlaps);
		overlapping += usize::from(overlaps);
		let within = if next(2) == 0 { u64::MAX } else { next(u64::MAX) } & ((1 << n) - 1);
		let expected = components(&edges, &strong, within);
		for &set in &expected {
			kept[usize::from(set.count_ones() > 1)] += usize::from(set != 0);
		}
		// Every shard tallies every graph, and splits only its own.
		if case % SHARDS != shard {
			continue;
		}
		for threads in [1, 4] {
			let mut groups: fair::Groups = (0..n)
				.map(|s| (within >> s & 1 == 1).then(|| Id::new(SEARCHED)))
				.collect();
			fair::split(&graph, &mut groups, threads);
			let got: Vec<u64> = groups
				.iter()
				.map(|group| {
					let same = |t: &u64| group.is_some() && groups[*t as usize] == *group;
					(0..n).filter(same).fold(0, |set, t| set | 1 << t)
				})
				.collect();
			assert_eq!(got, expected, "{threads} threads on {edges:?} {strong:?} {within:#b}");
		}
	}
	assert!(kept.iter().all(|&n| n > 1_000), "{kept:?}");
	assert!((500..2_500).contains(&overlapping), "{overlapping} overlapping");
}

shards!(splits_into_the_fair_components);

/// A line of states into a ring, long enough to split the index into shards and fill chunks.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Line(u32);

impl Line {
	const RING: u32 = 270_000;
	const LEN: u32 = Self::RING + 10;
}

impl Machine for Line {
	type Event = ();

	fn step(&self, (): (), cx: &mut Step<'_, Self>) -> Result<(), Disabled> {
		cx.mutate().0 = if self.0 + 1 == Self::LEN {
			Self::RING
		} else {
			self.0 + 1
		};
		Ok(())
	}

	fn events(&self, out: &mut Vec<()>) {
		out.push(());
	}
}

impl Fair for Line {
	type Class = bool;

	fn fairness(&self, (): &(), _: &Self, out: &mut Vec<Fairness<bool>>) {
		out.push(Fairness::Strong(self.0 >= Self::RING));
	}
}

#[test]
fn finds_a_ring_past_a_long_line() {
	for exact in [false, true] {
		let mut checker = checker(Line(0));
		checker.fingerprint = !exact;
		let violation = violation(checker.live(&[
			Property::eventually("Ring", |l: &Line| l.0 == Line::RING),
			Property::settles("Last", |l: &Line| l.0 + 1 == Line::LEN),
		]));
		assert_eq!(violation.rule, "Last");
		assert_eq!(violation.trace().events.len(), Line::RING as usize);
		assert_eq!(violation.cycle().unwrap().len(), 10);
	}
}

/// A ring of three whose steps go elsewhere once `calls` of them were taken.
#[derive(Clone)]
struct Drifting {
	at: u8,
	calls: Arc<AtomicUsize>,
}

impl fmt::Debug for Drifting {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		write!(f, "{}", self.at)
	}
}

impl PartialEq for Drifting {
	fn eq(&self, other: &Self) -> bool {
		self.at == other.at
	}
}

impl Eq for Drifting {}

impl Hash for Drifting {
	fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
		self.at.hash(state);
	}
}

impl Machine for Drifting {
	type Event = ();

	fn step(&self, (): (), cx: &mut Step<'_, Self>) -> Result<(), Disabled> {
		let left = self.calls.load(Ordering::Relaxed).checked_sub(1);
		self.calls.store(left.unwrap_or(0), Ordering::Relaxed);
		cx.mutate().at = (self.at + 1) % 3 + if left.is_some() { 0 } else { 3 };
		Ok(())
	}

	fn events(&self, out: &mut Vec<()>) {
		out.push(());
	}
}

impl Fair for Drifting {
	type Class = ();

	fn fairness(&self, (): &(), _: &Self, out: &mut Vec<Fairness>) {
		out.push(Fairness::Weak(()));
	}
}

#[test]
fn detects_a_machine_that_drifts_before_the_replay() {
	// The recording search takes three steps, and on several threads takes them again to settle
	// them, a second search three more, and the replay the cycle's three.
	let cases = [
		(false, 3, Some("a second search visited different states")),
		(false, 6, Some("a recorded step did not replay")),
		(false, 9, None),
		(true, 3, Some("a recorded step did not replay")),
		(true, 6, None),
	];
	for ((exact, calls, message), threaded) in cases.into_iter().flat_map(|case| [(case, false), (case, true)]) {
		let result = std::panic::catch_unwind(|| {
			let mut checker = checker(Drifting {
				at: 0,
				calls: Arc::new(AtomicUsize::new(calls + if threaded { 3 } else { 0 })),
			});
			// No audit, whose own steps would count.
			checker.fingerprint = !exact;
			let never = [Property::eventually("Never", |_: &Drifting| false)];
			let result = if threaded {
				spread(checker, 2).live(&never)
			} else {
				checker.live(&never)
			};
			violation(result).cycle().map(<[_]>::len)
		});
		match (result, message) {
			(Ok(cycle), None) => assert_eq!(cycle, Some(3)),
			(Err(panic), Some(message)) => {
				let text = panic
					.downcast_ref::<String>()
					.cloned()
					.or_else(|| panic.downcast_ref::<&str>().map(ToString::to_string));
				let text = text.expect("a message");
				assert!(text.contains(message), "{text}");
			}
			(result, message) => panic!("exact {exact} after {calls}: got {result:?}, not {message:?}"),
		}
	}
}

/// A graph takes indices short of `u32::MAX - 1`, leaving room for an [`Id`] of each and one
/// more, and refuses any past them.
#[test]
fn refuses_states_past_the_limit() {
	assert_eq!(Id::new(u32::MAX - 1).get(), u32::MAX - 1);
	assert!(std::panic::catch_unwind(|| Id::new(u32::MAX)).is_err());
	graph::admit(graph::MOST - 1);
	assert!(std::panic::catch_unwind(|| graph::admit(graph::MOST)).is_err());
}

#[test]
fn an_optional_id_takes_four_bytes() {
	assert_eq!(size_of::<Option<Id>>(), 4);
}

#[test]
fn packs_values_as_they_widen() {
	let mut next = random(0xa54f_f53a_5f1d_36f1);
	// Each run draws from more bits than the last, from a constant to a full word.
	let mut packed = Packed::new();
	let mut plain = Vec::new();
	for (bits, width) in [(0, 0), (1, 1), (2, 2), (3, 4), (7, 8), (9, 16), (31, 32), (32, 32)] {
		let most = u32::try_from((1u64 << bits) - 1).unwrap();
		for i in 0..1_000 + next(64) {
			let value = if i == 0 { most } else { next(1 << bits) as u32 };
			packed.push(value);
			plain.push(value);
		}
		assert_eq!(packed.width(), width);
		assert!((0..plain.len()).all(|i| packed.get(i) == plain[i]), "{bits} bits");
	}
	// A constant other than zero costs nothing, and widens straight to what follows it needs.
	let mut packed = Packed::new();
	for _ in 0..100 {
		packed.push(5);
	}
	assert_eq!((packed.width(), packed.get(99)), (0, 5));
	packed.push(0);
	assert_eq!((packed.width(), packed.get(99), packed.get(100)), (4, 5, 0));
}

/// Arrays gathered on several threads hold what pushing each value would, in as few bits, whatever
/// is left over in the last chunk, block, or word.
#[test]
fn gathers_what_pushing_would() {
	for len in [0, 1, 63, 64, 65, 262_144, 300_001] {
		let chunks = Chunks::gather(len, 3, |range| range.map(|i| i as u32));
		assert_eq!(chunks.len(), len);
		assert!((0..len).all(|i| *chunks.get(i) == i as u32));
		for most in [1u32, 2, 7, 200, 70_000, u32::MAX] {
			let value = |i: usize| (i as u32).wrapping_mul(0x9e37_79b9) % most.saturating_add(1).max(2);
			let value = |i| if i == 0 { most } else { value(i).min(most) };
			let packed = Packed::gather(len, most, 3, |range| range.map(value));
			let mut pushed = Packed::new();
			(0..len).for_each(|i| pushed.push(value(i)));
			assert_eq!(packed.len(), len);
			assert!((0..len).all(|i| packed.get(i) == value(i)), "{len} up to {most}");
			assert!(len < 2 || packed.width() == pushed.width(), "{len} up to {most}");
		}
		assert!((0..len).all(|i| Packed::repeat(9, len).get(i) == 9));
	}
	#[cfg(target_pointer_width = "64")]
	for (step, long) in [(1, false), (u32::MAX as usize, true)] {
		let offsets = Offsets::gather(100, 99 * step, 3, |range| range.map(|i| i * step));
		assert_eq!((offsets.len(), matches!(offsets, Offsets::Long(_))), (100, long));
		assert!((0..100).all(|i| offsets.get(i) == i * step));
	}
}

#[test]
fn chunks_keep_every_value() {
	// Past two chunks of each, one of them a value a chunk.
	fn keeps<T: Clone + PartialEq + fmt::Debug>(n: usize, value: impl Fn(usize) -> T) {
		let mut chunks = Chunks::new();
		for i in 0..n {
			assert_eq!(chunks.len(), i);
			chunks.push(value(i));
		}
		assert!((0..n).all(|i| *chunks.get(i) == value(i)));
		assert!(chunks.iter().cloned().eq((0..n).map(&value)));
		assert!(chunks.into_iter().eq((0..n).map(value)));
	}
	keeps(600_000, |i| i as u32);
	keeps(5, |i| vec![i; 3]);
	keeps(5, |_| ());
	// Values this large need a larger stack than a test's.
	std::thread::Builder::new()
		.stack_size(1 << 26)
		.spawn(|| keeps(3, |i| [i as u8; (1 << 20) + 1]))
		.expect("a thread")
		.join()
		.expect("large values keep");
}

/// Edge indices past `u32::MAX` move every offset to eight bytes.
#[cfg(target_pointer_width = "64")]
#[test]
fn offsets_outgrow_four_bytes() {
	let last = u32::MAX as usize;
	let all = [0, 0, 7, last - 1, last, last + 1, last + 1, last * 5];
	let mut offsets = Offsets::new();
	for (i, &offset) in all.iter().enumerate() {
		offsets.push(offset);
		assert_eq!(matches!(offsets, Offsets::Long(_)), offset > last);
		assert_eq!(offsets.len(), i + 1);
		assert!((0..=i).all(|j| offsets.get(j) == all[j]));
	}
}

/// Numbers follow insertion order through the split into shards, for keys that collide too.
#[test]
fn numbers_keys_as_a_map_does() {
	fn numbers<H: Tag>() {
		let mut next = random(0x510e_527f_ade6_82d1);
		let mut map = HashMap::new();
		let mut index = Index::<u64, H>::new();
		// Four keys to each hash.
		let hash = |key: &u64| (key / 4).wrapping_mul(0x9e37_79b9_7f4a_7c15);
		let shard = |key: &u64| hash(key).rotate_left(32);
		for _ in 0..80_000 {
			let key = next(60_000);
			let known = map.get(&key).copied();
			assert_eq!(index.find(hash(&key), shard(&key), |k| *k == key), known);
			let number = map.len() as u32;
			let got = index.insert(hash(&key), shard(&key), |k| *k == key, hash, shard, || key);
			assert_eq!(got, known.map_or(Ok(number), Err));
			map.entry(key).or_insert(number);
		}
		assert!(map.len() > 2 << 14, "never split");
	}
	numbers::<()>();
	numbers::<u32>();
}

#[test]
fn coverage_uses_the_live_graph_after_checking_properties() {
	let ring = || checker(walk(3, &[(0, 1, W), (1, 2, W), (2, 0, W)])).cover("two", |s| s.at == 2);
	let reached = || Prop::Eventually(0b100).property();
	let report = ring().live(&[reached()]).unwrap();
	assert_eq!(report.witness("two").unwrap().events, [0, 1]);
	assert_eq!((report.stats.generated, report.stats.refused), (3, 3 * 3 - 3));
	let missing = || ring().cover("never", |_| false);
	assert!(matches!(
		missing().live(&[Prop::Eventually(0).property()]),
		Err(Error::Violation(_))
	));
	assert!(matches!(
		missing().max_states(1).live(&[reached()]),
		Err(Error::Exceeded(_))
	));
	let Err(Error::Uncovered(e)) = missing().live(&[reached()]) else {
		panic!()
	};
	assert_eq!((e.reached[0].name, e.reached[0].depth), ("two", 2));
	assert!(e.to_string().contains("never"));
	assert!(e.to_string().contains("distinct: 3"));
}

#[test]
fn threads_share_a_property_whatever_its_machine() {
	fn shared(_: &impl Sync) {}
	// An `Rc` is not, so only the predicates can make these `Sync`.
	shared(&Property::settles("States", |n: &Rc<u8>| **n == 0));
	shared(&Property::steps_settle("Steps", |a: &Rc<u8>, b| a == b));
	shared(&Property::<Rc<u8>, Graph>::recoverable("Graph", |n| **n == 0));
}

#[test]
fn a_stem_reaches_the_longest_an_id_holds() {
	assert_eq!(lasso::farther(Id::new(u32::MAX - 2)).get(), u32::MAX - 1);
}

#[test]
#[should_panic(expected = "a stem would take 2^32 - 1 steps or more")]
fn a_longer_stem_panics() {
	lasso::farther(Id::new(u32::MAX - 1));
}
