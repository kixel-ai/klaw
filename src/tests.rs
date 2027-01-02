//! Safety searches checked through their internals, and what the other unit tests share.

#[path = "../tests/common/relay.rs"]
mod relay;
#[path = "../tests/common/shards.rs"]
mod sharding;
#[path = "../tests/common/support.rs"]
pub(crate) mod support;

use std::collections::{HashMap, HashSet};
use std::panic::AssertUnwindSafe;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::ThreadId;
use std::time::{Duration, Instant};

use relay::{Bug, Relay, cancels};
pub(crate) use sharding::{SHARDS, shards};
pub(crate) use support::violation;

use super::*;
use crate::coverage::Offer;
use crate::search::{Names, Search};

/// Size a deterministic corpus for each runner. TSan still checks the ordinary coverage thresholds.
pub(crate) fn test_size<T>(normal: T, tsan: T, miri: T) -> T {
	if cfg!(miri) {
		miri
	} else if cfg!(klaw_tsan) {
		tsan
	} else {
		normal
	}
}

/// A walk from 0 to 1 or 2, then from 2 back to 0 or, if `exit`, on to 3, which breaks the
/// invariant. 1 and 2 feed `Hash` the same input, which breaks its contract with [`Machine`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Colliding {
	pub(crate) at: u8,
	pub(crate) exit: bool,
}

impl Hash for Colliding {
	fn hash<H: std::hash::Hasher>(&self, hasher: &mut H) {
		self.at.min(1).hash(hasher);
	}
}

impl Machine for Colliding {
	type Event = u8;

	fn step(&self, to: &u8, cx: Step<'_, Self>) -> crate::Transition {
		cx.update(|next| next.at = *to)
	}

	fn invariant(&self) -> Result<(), &'static str> {
		if self.at == 3 { Err("NoThree") } else { Ok(()) }
	}

	fn events(&self, out: &mut Vec<u8>) {
		match self.at {
			0 => out.extend([1, 2]),
			2 if self.exit => out.push(3),
			2 => out.push(0),
			_ => {}
		}
	}

	fn quiet(&self) -> Result<(), &'static str> {
		Ok(())
	}
}

/// What of a [`Chain`] panics, and at which node.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Boom {
	Never,
	Hash(u8),
	Eq(u8),
	Fairness(u8),
}

/// A chain of `nodes` nodes, each stepping to every one before it and itself, then to the next.
#[derive(Clone, Debug)]
pub(crate) struct Chain {
	pub(crate) at: u8,
	pub(crate) nodes: u8,
	pub(crate) boom: Boom,
}

impl PartialEq for Chain {
	fn eq(&self, other: &Self) -> bool {
		assert!(self.boom != Boom::Eq(self.at), "eq boom");
		self.at == other.at
	}
}

impl Eq for Chain {}

impl Hash for Chain {
	fn hash<H: std::hash::Hasher>(&self, hasher: &mut H) {
		assert!(self.boom != Boom::Hash(self.at), "hash boom");
		self.at.hash(hasher);
	}
}

impl Machine for Chain {
	/// The node to go to.
	type Event = u8;

	fn events(&self, out: &mut Vec<u8>) {
		out.extend((0..=self.at + 1).filter(|&to| to < self.nodes));
	}

	fn step(&self, to: &u8, cx: Step<'_, Self>) -> crate::Transition {
		cx.update(|next| next.at = *to)
	}
}

impl Fair for Chain {
	type Class = ();

	fn fairness(&self, _: &u8, next: &Self, out: &mut Vec<Fairness>) {
		assert!(self.boom != Boom::Fairness(next.at), "fairness boom");
		out.push(Fairness::Weak(()));
	}
}

/// What `run` panics with.
pub(crate) fn message<T>(run: impl FnOnce() -> T) -> String {
	let Err(payload) = std::panic::catch_unwind(AssertUnwindSafe(run)) else {
		panic!("did not panic");
	};
	match payload.downcast::<String>() {
		Ok(message) => *message,
		Err(payload) => payload.downcast_ref::<&str>().expect("a string payload").to_string(),
	}
}

/// Both prefix matching and the audit reject these unequal states. An
/// explicit projection can still merge them, hiding the broken rule.
#[test]
fn a_hash_that_skips_a_field_needs_an_audit() {
	let exit = Colliding { at: 0, exit: true };
	let back = Colliding { at: 0, exit: false };
	// 2 is merged into 1, so never expanded, and the step from it that breaks the rule never taken.
	let merge = |c: &Colliding| c.at.min(1);
	let stats = checker(exit.clone())
		.quotient(merge)
		.assume_sound()
		.check()
		.unwrap()
		.stats;
	assert_eq!((stats.distinct, stats.generated), (2, 2));
	assert!(
		checker(back.clone())
			.quotient(merge)
			.assume_sound()
			.find(|c| c.at == 2)
			.unwrap()
			.is_none()
	);
	assert!(message(|| checker(back.clone()).find(|c| c.at == 2)).contains("Hash collision"));

	let refused = |run: &dyn Fn()| message(run);
	for search in [
		refused(&|| drop(checker(exit.clone()).audit().check())),
		refused(&|| drop(checker(exit.clone()).audit_limit(3).check())),
		refused(&|| drop(checker(back.clone()).audit().find(|c| c.at == 2))),
	] {
		assert!(
			search.contains("Hash collision for unequal states after [1] and [2]"),
			"{search}"
		);
	}

	// A key that hashes well hides the states' own `Hash` from the search, but not from its audit,
	// as a search without the key would read it.
	let whole = |c: &Colliding| (c.at, c.exit);
	checker(back.clone()).quotient(whole).assume_sound().check().unwrap();
	for audited in [
		refused(&|| drop(checker(back.clone()).canonical(whole).audit().check())),
		refused(&|| drop(checker(back.clone()).quotient(whole).audit().check())),
		refused(&|| drop(checker(back.clone()).quotient(whole).audit_merges().check())),
	] {
		assert!(
			audited.contains("Hash collision for unequal states after [1] and [2]"),
			"{audited}"
		);
	}

	// A reduced search fingerprints the key, even during a merge audit.
	let reduced = message(|| drop(checker(back).quotient(Clone::clone).audit_merges().check()));
	assert!(
		reduced.contains("Hash collision for unequal quotient keys after [1] and [2]"),
		"{reduced}"
	);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Rule {
	Invariant,
	/// A step into the node, by the step itself.
	Step,
	/// A step into the node.
	Transition,
	Quiet,
}

/// A walk along a random graph whose events are its edges, whose rules break at chosen
/// nodes, and whose `Hash` may merge nodes, breaking its contract with [`Machine`].
#[derive(Clone)]
pub(crate) struct Net {
	pub(crate) at: u8,
	pub(crate) spec: Arc<Spec>,
}

pub(crate) struct Spec {
	pub(crate) edges: Vec<(u8, u8)>,
	pub(crate) broken: Vec<(Rule, u8)>,
	/// Nodes `Hash` reads as one, the rest by themselves.
	pub(crate) merged: u8,
}

impl fmt::Debug for Net {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		write!(f, "{}", self.at)
	}
}

impl PartialEq for Net {
	fn eq(&self, other: &Self) -> bool {
		self.at == other.at
	}
}

impl Eq for Net {}

impl Hash for Net {
	fn hash<H: std::hash::Hasher>(&self, hasher: &mut H) {
		self.at.min(self.spec.merged).hash(hasher);
	}
}

impl Net {
	fn breaks(&self, rule: Rule) -> bool {
		self.spec.broken.contains(&(rule, self.at))
	}
}

impl Machine for Net {
	/// The edge's index.
	type Event = usize;

	fn step(&self, edge: &usize, cx: Step<'_, Self>) -> crate::Transition {
		let (from, to) = self.spec.edges[*edge];
		if from != self.at {
			return cx.refuse();
		}
		let (next, mut commit) = cx.mutate();
		next.at = to;
		commit.emit(|| to);
		commit.require(!self.spec.broken.contains(&(Rule::Step, to)), "step");
		commit.done()
	}

	fn invariant(&self) -> Result<(), &'static str> {
		if self.breaks(Rule::Invariant) {
			Err("invariant")
		} else {
			Ok(())
		}
	}

	fn events(&self, out: &mut Vec<usize>) {
		out.extend(0..self.spec.edges.len());
	}

	fn transition(&self, _: &usize, next: &Self) -> Result<(), &'static str> {
		if next.breaks(Rule::Transition) {
			Err("transition")
		} else {
			Ok(())
		}
	}

	fn quiet(&self) -> Result<(), &'static str> {
		if self.breaks(Rule::Quiet) {
			Err("Deadlock")
		} else {
			Ok(())
		}
	}
}

#[test]
fn steps_a_state_once_past_a_deeper_failure_for_its_quietness() {
	// Node 1 steps into 3, breaking a rule; 2, later in the level, is not quiet, so its quiet
	// rule never applies, and one accepted step, into 4, shows it.
	const FORK: [(u8, u8); 5] = [(0, 1), (0, 2), (1, 3), (2, 4), (2, 5)];
	for (broken, rule) in [
		(&[(Rule::Invariant, 3), (Rule::Quiet, 2)], "invariant"),
		(&[(Rule::Step, 3), (Rule::Quiet, 2)], "step"),
		(&[(Rule::Transition, 3), (Rule::Quiet, 2)], "transition"),
	] {
		let init = Net {
			at: 0,
			spec: Arc::new(Spec {
				edges: FORK.to_vec(),
				broken: broken.to_vec(),
				merged: u8::MAX,
			}),
		};
		let violation = violation(checker(init.clone()).check());
		let nodes: Vec<u8> = violation.replay().steps().iter().map(|step| step.state.at).collect();
		assert_eq!((violation.rule.as_ref(), nodes), (rule, vec![1, 3]));

		let search = checker(init).run(Check).search(
			Some(|_: &Offer<'_, _>, _, _, _: Option<&At>| false),
			Names::NONE,
			&mut (),
			&mut (),
			&mut Hook::default(),
		);
		let Search::Hit(_, stats, _) = search else {
			panic!("passed instead of breaking a rule");
		};
		// 0 into 1 and 2, 1 into 3, and 2 into 4 but not 5.
		assert_eq!(stats.generated, 4);
	}
}

/// A verdict with every trace step's event, state, and outputs.
fn outcome(result: Result<Stats, Error<Trace<Net>>>) -> String {
	let steps = |trace: &Trace<Net>| -> Vec<(usize, u8, Vec<String>)> {
		assert_eq!(trace.init.at, 0);
		trace
			.replay()
			.steps()
			.into_iter()
			.map(|step| (step.event, step.state.at, step.outputs))
			.collect()
	};
	match result {
		Ok(stats) => format!("pass {stats:?}"),
		Err(Error::Violation(violation)) => {
			let kind = match violation.rule.as_ref() {
				"invariant" => ViolationKind::Invariant,
				"step" => ViolationKind::StepRule,
				"transition" => ViolationKind::Transition,
				"Deadlock" => ViolationKind::Quiet,
				rule => unreachable!("{rule}"),
			};
			assert_eq!(violation.kind, kind);
			let stats = violation.stats.expect("a search counts");
			format!("{} {:?} {stats:?}", violation.rule, steps(violation.trace()))
		}
		Err(Error::Uncovered(_) | Error::Vacuous(_)) => unreachable!(),
		Err(Error::Exceeded(exceeded)) => {
			format!(
				"{:?} {:?} {:?} {:?}",
				exceeded.bound,
				exceeded.stats,
				exceeded.levels,
				steps(&exceeded.trace)
			)
		}
	}
}

/// What a search keeping each state's way in from the start reports.
fn direct(init: &Net, bounds: Bounds) -> String {
	let mut nodes = Vec::new();
	let run = Run {
		init,
		bounds,
		canonical: &Identity,
		mode: Check,
	};
	let done = run.search(
		Some(|_: &Offer<'_, _>, _, _, _: Option<&At>| false),
		Names::NONE,
		&mut (),
		&mut nodes,
		&mut Hook::default(),
	);
	outcome(run.verdict(&nodes, done))
}

/// Random graphs, rules, and bounds: `check`, which keeps no way into any state until it
/// stops, reports exactly what a search keeping them from the start does.
#[test]
fn check_replays_what_a_search_keeping_parents_reports() {
	let mut seed = 0x2545_f491_4f6c_dd1du64;
	let mut next = move |bound: u64| {
		seed ^= seed << 13;
		seed ^= seed >> 7;
		seed ^= seed << 17;
		seed % bound
	};
	let mut seen = HashMap::<String, usize>::new();
	for _ in 0..if cfg!(miri) { 40 } else { 10_000 } {
		let nodes = 1 + next(8);
		let edges = (0..next(16)).map(|_| (next(nodes) as u8, next(nodes) as u8)).collect();
		let rules = [Rule::Invariant, Rule::Step, Rule::Transition, Rule::Quiet];
		let broken = (0..next(5))
			.map(|_| (rules[next(4) as usize], next(nodes) as u8))
			.collect();
		let merged = if next(2) == 0 { u8::MAX } else { next(nodes) as u8 };
		let spec = Spec { edges, broken, merged };
		let init = Net {
			at: 0,
			spec: Arc::new(spec),
		};
		let bounds = Bounds {
			states: (next(3) == 0).then(|| next(nodes + 1) as usize),
			depth: (next(3) == 0).then(|| next(4) as usize),
			replay: None,
		};
		let observed = |run: &dyn Fn() -> String| {
			std::panic::catch_unwind(AssertUnwindSafe(run)).unwrap_or_else(|panic| {
				let text = *panic.downcast::<String>().unwrap();
				assert!(merged < u8::MAX && text.contains("Hash collision"), "{text}");
				format!("collision {text}")
			})
		};
		let got = observed(&|| {
			let mut checker = checker(init.clone());
			checker.bounds = bounds;
			outcome(checker.check().map(|report| report.stats))
		});
		let expected = observed(&|| direct(&init, bounds));
		assert_eq!(got, expected, "{:?} {:?}", init.spec.edges, init.spec.broken);
		let kind = match got.split_once(' ') {
			Some(("invariant", rest)) if rest.starts_with("[] ") => "initial invariant",
			Some((kind, _)) if kind.starts_with("States") => "States",
			Some((kind, _)) if kind.starts_with("Depth") => "Depth",
			Some((kind, _)) => kind,
			None => unreachable!(),
		};
		*seen.entry(kind.to_string()).or_default() += 1;
	}
	// Every verdict is well represented.
	for kind in [
		"pass",
		"initial invariant",
		"invariant",
		"step",
		"transition",
		"Deadlock",
		"States",
		"Depth",
	] {
		assert!(
			cfg!(miri) || seen.get(kind).is_some_and(|&n| n >= 200),
			"{kind}: {seen:?}"
		);
	}
}

/// A verdict as [`outcome`] gives it, leaving out a passing search's queue, which counts
/// the largest level on several threads.
fn parity(result: Result<Report<Trace<Net>>, Error<Trace<Net>>>) -> String {
	match result.map(|report| report.stats) {
		Ok(stats) => format!(
			"pass {} {} {} {} {}",
			stats.distinct, stats.generated, stats.depth, stats.refused, stats.quiet
		),
		Err(Error::Violation(broken)) => {
			let at = broken.trace().replay().finish();
			let rule = match broken.rule.as_ref() {
				"invariant" => Rule::Invariant,
				"transition" => Rule::Transition,
				"step" => Rule::Step,
				"Deadlock" => Rule::Quiet,
				_ => unreachable!(),
			};
			assert!(at.breaks(rule));
			format!("broken {}", broken.trace().events.len())
		}
		Err(Error::Exceeded(e)) => bound(&e),
		Err(Error::Uncovered(_) | Error::Vacuous(_)) => unreachable!(),
	}
}

/// `checker` on `threads` threads, each level spread over all of them.
pub(crate) fn spread<M: Machine + Send + Sync, C, A, G, P>(
	checker: Checker<'_, M, Full, C, A, G, P>,
	threads: usize,
) -> Checker<'_, M, Parallel, C, A, G, P> {
	let mut many = checker.threads(threads);
	many.searches.spread = 1;
	many
}

/// The threads that answered a search's callbacks. A small level is over before a second thread
/// wakes to share it, so [`spread`] alone leaves most tiny graphs to the calling thread. A callback
/// that calls [`note`](Workers::note) holds its thread up until another joins it.
#[derive(Default)]
pub(crate) struct Workers {
	seen: Mutex<HashSet<ThreadId>>,
	/// How many calls come before two threads can be at work.
	early: AtomicUsize,
	/// Whether to go on without another thread, as none came in time.
	alone: AtomicBool,
}

impl Workers {
	/// Long enough to wake a thread many times over. A level of one state only costs this once.
	const PATIENCE: Duration = Duration::from_micros(200);

	/// A search on several threads begins, `early` of whose calls the calling thread makes by itself.
	pub(crate) fn begin(&self, early: usize) {
		self.seen.lock().unwrap().clear();
		self.early.store(early, Ordering::Relaxed);
		self.alone.store(false, Ordering::Relaxed);
	}

	/// A search on one thread begins.
	pub(crate) fn begin_alone(&self) {
		self.begin(0);
		self.alone.store(true, Ordering::Relaxed);
	}

	pub(crate) fn note(&self) {
		self.seen.lock().unwrap().insert(std::thread::current().id());
		let early = self
			.early
			.try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_sub(1));
		if early.is_ok() || self.alone.load(Ordering::Relaxed) {
			return;
		}
		let start = Instant::now();
		while !self.met() {
			if start.elapsed() > Self::PATIENCE {
				self.alone.store(true, Ordering::Relaxed);
				return;
			}
			std::thread::yield_now();
		}
	}

	/// Whether several threads answered.
	pub(crate) fn met(&self) -> bool {
		self.seen.lock().unwrap().len() > 1
	}
}

fn bound(e: &Exceeded<Trace<Net>>) -> String {
	e.trace.replay().finish();
	format!(
		"{:?} {:?} {:?} {}",
		e.bound,
		Stats { queue: 0, ..e.stats },
		e.levels,
		e.trace.events.len()
	)
}

fn witness(result: Result<Option<Trace<Net>>, Box<Exceeded<Trace<Net>>>>) -> String {
	match result {
		Ok(Some(trace)) => {
			trace.replay().finish();
			format!("found {}", trace.events.len())
		}
		Ok(None) => "none".to_string(),
		Err(exceeded) => bound(&exceeded),
	}
}

/// Random graphs, rules, goals, and bounds: on 1 to 8 threads, each level spread over all
/// of them, `check` and `find` report exactly what one thread does.
fn threads_report_what_one_thread_does(shard: usize) {
	let mut seed = 0x9e37_79b9_7f4a_7c15u64;
	let mut next = move |bound: u64| {
		seed ^= seed << 13;
		seed ^= seed >> 7;
		seed ^= seed << 17;
		seed % bound
	};
	let mut seen = HashMap::<String, usize>::new();
	for round in 0..if cfg!(miri) { 2 * SHARDS } else { 1_200 } {
		let nodes = 1 + next(48);
		let edges = (0..next(2 * nodes))
			.map(|_| (next(nodes) as u8, next(nodes) as u8))
			.collect();
		// Quiet twice as likely, since only a node with no edge out breaks it.
		let rules = [Rule::Invariant, Rule::Step, Rule::Transition, Rule::Quiet, Rule::Quiet];
		let broken = (0..next(4))
			.map(|_| (rules[next(5) as usize], next(nodes) as u8))
			.collect();
		// Threads keep whichever of two states that `Hash` alike they reach first, so none do here.
		let merged = u8::MAX;
		let spec = Spec { edges, broken, merged };
		let init = Net {
			at: 0,
			spec: Arc::new(spec),
		};
		let bounds = Bounds {
			states: (next(3) == 0).then(|| next(nodes + 1) as usize),
			depth: (next(3) == 0).then(|| next(6) as usize),
			replay: None,
		};
		let goal = next(nodes) as u8;
		// Each shard draws every round, so the shards together run the same ones.
		if round % SHARDS != shard {
			continue;
		}
		let at = move |net: &Net| net.at == goal;
		// The first edge into the node may be missed, but any later one counts too.
		let into = move |_: &Net, edge: &usize, net: &Net| net.at == goal && edge.is_multiple_of(2);
		let one = || {
			let mut one = checker(init.clone());
			one.bounds = bounds;
			one
		};
		let checked = one().check();
		let rule = checked.as_ref().err().and_then(Error::rule).map(str::to_owned);
		let expected = parity(checked);
		let expected_find = [
			witness(one().find(at)),
			witness(one().find_quiet(at)),
			witness(one().find_step(into)),
		];
		for threads in [1, 3, 8] {
			let context = || format!("{threads:?} {:?} {:?} {bounds:?}", init.spec.edges, init.spec.broken);
			let many = || spread(one(), threads);
			assert_eq!(parity(many().check()), expected, "{}", context());
			let found = [
				witness(many().find(at)),
				witness(many().find_quiet(at)),
				witness(many().find_step(into)),
			];
			assert_eq!(found, expected_find, "{}", context());
		}
		for kind in [&expected].into_iter().chain(&expected_find) {
			let kind = kind.split([' ', '(']).next().unwrap();
			let kind = if kind == "broken" {
				rule.as_deref().unwrap()
			} else {
				kind
			};
			*seen.entry(kind.to_string()).or_default() += 1;
		}
	}
	// Every verdict is well represented.
	for kind in [
		"pass",
		"invariant",
		"step",
		"transition",
		"Deadlock",
		"States",
		"Depth",
		"found",
		"none",
	] {
		assert!(
			cfg!(miri) || seen.get(kind).is_some_and(|&n| n >= 20 / SHARDS),
			"{kind}: {seen:?}"
		);
	}
}

shards!(threads_report_what_one_thread_does);

/// A fan from 0 out to 1 through 8, where 5 panics and 1 is a deadlock if `deadlock`.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Fan {
	at: u8,
	deadlock: bool,
}

impl Machine for Fan {
	type Event = u8;

	fn step(&self, to: &u8, cx: Step<'_, Self>) -> crate::Transition {
		match self.at {
			0 => cx.update(|next| next.at = *to),
			5 => panic!("step at five"),
			_ => cx.refuse(),
		}
	}

	fn events(&self, out: &mut Vec<u8>) {
		out.extend(1..=8);
	}

	fn quiet(&self) -> Result<(), &'static str> {
		if self.deadlock && self.at == 1 {
			Err("Deadlock")
		} else {
			Ok(())
		}
	}
}

fn fan(deadlock: bool) -> Checker<'static, Fan, Parallel> {
	spread(checker(Fan { at: 0, deadlock }), 4)
}

#[test]
#[should_panic(expected = "step at five")]
fn threads_report_a_thread_s_own_panic() {
	let _ = fan(false).check();
}

#[test]
fn threads_report_a_verdict_one_thread_reaches_before_a_panic() {
	// Whichever order the threads take them in, one thread stops at 1's deadlock before 5.
	assert_eq!(violation(fan(true).check()).rule, "Deadlock");
}

/// On several threads, which state of a key a level keeps depends on which thread reaches
/// it first, yet the counts are one thread's, and each shortest trace replays.
fn canonical_threads_report_what_one_thread_does(shard: usize) {
	let threads = [1, 2, 3, 8][shard];
	let events = |trace: &Trace<Relay>| {
		trace.replay().finish();
		trace.events.len()
	};
	let all_live = |relay: &Relay| relay.subs.iter().all(|sub| sub.live);
	let one = |bug| checker(Relay::new(bug)).canonical(Relay::canonical).assume_sound();
	let many = |bug, threads| spread(one(bug), threads);
	let expected = one(Bug::None).check().unwrap().stats;
	let expected_finds = [
		one(Bug::None).find(all_live),
		one(Bug::None).find_quiet(|_| true),
		one(Bug::None).find_step(cancels),
	]
	.map(|found| events(&found.unwrap().unwrap()));
	let stats = many(Bug::None, threads).check().unwrap().stats;
	assert_eq!(
		(stats.distinct, stats.generated, stats.depth),
		(expected.distinct, expected.generated, expected.depth)
	);
	let report = many(Bug::None, threads)
		.cover("live", all_live)
		.cover_quiet("quiet", |_| true)
		.cover_step("cancel", cancels)
		.check()
		.unwrap();
	let got = report.witnesses().iter().map(|witness| events(&witness.path));
	assert_eq!(got.collect::<Vec<_>>(), expected_finds);
	let found = [
		many(Bug::None, threads).find(all_live),
		many(Bug::None, threads).find_quiet(|_| true),
		many(Bug::None, threads).find_step(cancels),
	];
	assert_eq!(found.map(|found| events(&found.unwrap().unwrap())), expected_finds);
	for bug in [Bug::Invariant, Bug::Transition, Bug::Quiet] {
		let expected = violation(one(bug).check());
		let got = violation(many(bug, threads).check());
		assert_eq!(
			(got.rule.as_ref(), events(got.trace())),
			(expected.rule.as_ref(), events(expected.trace()))
		);
	}
}

shards!(canonical_threads_report_what_one_thread_does);

#[test]
fn errors_debug_as_they_display() {
	fn same<M: Machine>(error: Error<Trace<M>>, start: &str) {
		let text = error.to_string();
		assert!(text.starts_with(start), "{text}");
		assert_eq!(format!("{error:?}"), text);
		let payload = match &error {
			Error::Violation(violation) => format!("{violation:?}"),
			Error::Exceeded(exceeded) => format!("{exceeded:?}"),
			Error::Uncovered(uncovered) => format!("{uncovered:?}"),
			Error::Vacuous(vacuous) => format!("{vacuous:?}"),
		};
		assert_eq!(payload, text);
	}
	// Out to 1 or 2, then from 2 on to `last`.
	let net = |last, broken| {
		checker(Net {
			at: 0,
			spec: Arc::new(Spec {
				edges: vec![(0, 1), (0, 2), (2, last)],
				broken,
				merged: u8::MAX,
			}),
		})
	};
	let exit = || net(3, vec![(Rule::Invariant, 3)]);
	let back = || net(0, vec![]);
	same(exit().check().unwrap_err(), "invariant broken after 2 steps:\n0: ");
	same(exit().max_states(1).check().unwrap_err(), "States(1) exceeded after 1 ");
	same(
		back().cover("never", |_| false).check().unwrap_err(),
		"uncovered goals [\"never\"]",
	);
	let one = Property::eventually("AtOne", |c: &Net| c.at == 1);
	same(
		back().property(one).live().unwrap_err(),
		"AtOne broken by a lasso of 0 steps that then",
	);
}

#[test]
fn panic_reconstruction_stops_at_the_panicking_level() {
	static ATTEMPTS: AtomicUsize = AtomicUsize::new(0);

	#[derive(Clone, Debug, Eq, PartialEq, Hash)]
	struct Chain(u8);

	impl Machine for Chain {
		type Event = ();

		fn events(&self, out: &mut Vec<()>) {
			if self.0 == 2 && ATTEMPTS.fetch_add(1, Ordering::Relaxed) == 0 {
				panic!("original panic");
			}
			assert!(self.0 <= 2, "replay expanded a deeper level");
			out.push(());
		}

		fn step(&self, (): &(), cx: Step<'_, Self>) -> Transition {
			cx.update(|next| next.0 += 1)
		}
	}

	let panic = std::panic::catch_unwind(|| checker(Chain(0)).check()).unwrap_err();
	assert_eq!(ATTEMPTS.load(Ordering::Relaxed), 2);
	assert_eq!(panic.downcast_ref::<&str>(), Some(&"original panic"));
}

#[test]
fn exact_prefix_guards_repeated_states_even_at_a_bound() {
	let start = || checker(Colliding { at: 0, exit: true });
	let check = |run: &dyn Fn()| {
		let text = message(run);
		assert!(text.contains("Hash collision") && text.contains("Eq"), "{text}");
	};
	check(&|| drop(start().check()));
	check(&|| drop(start().max_states(2).check()));
	check(&|| drop(start().quotient(Clone::clone).assume_sound().check()));
	check(&|| {
		drop(
			start()
				.canonical(|c| std::rc::Rc::new(c.clone()))
				.assume_sound()
				.threads(2)
				.check(),
		)
	});
	check(&|| drop(spread(start(), 2).check()));
	check(&|| drop(spread(start().max_states(2), 2).check()));
	let prop = || Property::eventually("at one", |c: &Colliding| c.at == 1);
	check(&|| drop(start().property(prop()).live()));
	check(&|| drop(spread(start(), 2).property(prop()).live()));
}

#[derive(Debug, Clone, Eq, PartialEq)]
struct Last(usize, usize);

impl Hash for Last {
	fn hash<H: std::hash::Hasher>(&self, h: &mut H) {
		self.0.min(self.1 - 1).hash(h);
	}
}

impl Machine for Last {
	type Event = ();
	fn events(&self, out: &mut Vec<()>) {
		out.push(());
	}
	fn step(&self, _: &(), cx: Step<'_, Self>) -> Transition {
		cx.update(|s| s.0 += 1)
	}
}

#[test]
fn exact_prefix_guards_the_hit_at_split() {
	let n = matching::SPLIT;
	for length in [n - 1, n] {
		let root = || checker(Last(0, length));
		assert!(message(|| root().check()).contains("Hash collision"));
		assert!(message(|| root().max_states(length).check()).contains("Hash collision"));
		assert!(message(|| spread(root(), 2).check()).contains("Hash collision"));
	}
	// One more distinct key switches the representation. No retained copy even
	// for a key that was inserted during the prefix.
	assert_eq!(checker(Last(0, n + 1)).check().unwrap().stats.distinct, n + 1);
}

/// The state admitted at index [`matching::SPLIT`] switches the serial search to the sharded table
/// partway through its parent's events. Widths 2, 3 and 5 make it the last, first and a middle
/// child. Every breadth-first index, parent and count of a complete tree has a closed form.
#[test]
fn the_state_that_splits_the_prefix_keeps_its_verdict_trace_and_siblings() {
	#[derive(Clone, Debug, PartialEq, Eq, Hash)]
	struct Tree<N> {
		at: N,
		width: usize,
		end: usize,
		bad: usize,
	}
	impl<N> Machine for Tree<N>
	where
		N: Clone + std::fmt::Debug + Eq + Hash + From<usize> + std::borrow::Borrow<usize>,
	{
		type Event = usize;
		fn events(&self, out: &mut Vec<usize>) {
			let first = self.at.borrow() * self.width + 1;
			out.extend((first..first + self.width).filter(|&child| child < self.end));
		}
		fn step(&self, to: &usize, cx: Step<'_, Self>) -> Transition {
			cx.update(|next| next.at = N::from(*to))
		}
		fn invariant(&self) -> Result<(), &'static str> {
			if *self.at.borrow() == self.bad {
				Err("Bad")
			} else {
				Ok(())
			}
		}
		fn quiet(&self) -> Result<(), &'static str> {
			Ok(())
		}
	}

	fn check<N>()
	where
		N: Clone + std::fmt::Debug + Eq + Hash + From<usize> + std::borrow::Borrow<usize>,
	{
		let split = matching::SPLIT;
		let mut ranks = HashSet::new();
		for width in [2, 3, 5] {
			ranks.insert(match (split - 1) % width {
				0 => "first",
				rank if rank == width - 1 => "last",
				_ => "middle",
			});
			let end = split + 2 * width;
			let tree = |bad| {
				checker(Tree {
					at: N::from(0),
					width,
					end,
					bad,
				})
			};
			for bad in test_size(split - 1..=split + width, split - 1..=split + width, split..=split) {
				let mut path = vec![bad];
				while path[path.len() - 1] > width {
					path.push((path[path.len() - 1] - 1) / width);
				}
				path.reverse();
				let broken = violation(tree(bad).check());
				assert_eq!(broken.rule, "Bad");
				assert_eq!(broken.trace().events, path, "width {width}, state {bad}");
				assert_eq!(broken.stats.unwrap().distinct, bad + 1, "width {width}, state {bad}");
			}
			let stats = tree(usize::MAX).check().unwrap().stats;
			assert_eq!(stats.distinct, end);
			assert_eq!(stats.generated, end - 1);
			assert_eq!(stats.quiet, end - (end - 1).div_ceil(width));
		}
		assert_eq!(ranks, HashSet::from(["first", "middle", "last"]));
	}

	if !cfg!(miri) {
		check::<usize>();
	}
	check::<Box<usize>>();
}

/// A width of two forces the first deal, then a singleton makes worker
/// zero expand alone again. Neither the old nor a new key is guarded then.
#[test]
fn exact_prefix_ends_at_the_first_deal_even_if_the_level_contracts() {
	#[derive(Clone)]
	struct Key<'a>(u8, &'a AtomicBool, bool);

	impl Eq for Key<'_> {}
	impl PartialEq for Key<'_> {
		fn eq(&self, other: &Self) -> bool {
			self.0 == other.0
		}
	}
	impl Hash for Key<'_> {
		fn hash<H: std::hash::Hasher>(&self, h: &mut H) {
			// 4 collides with 3, 5 with 0.
			(if self.0 == 5 { 0 } else { self.0.min(3) }).hash(h);
		}
	}
	impl Drop for Key<'_> {
		fn drop(&mut self) {
			if self.0 == 0 {
				self.1.store(true, Ordering::SeqCst);
				assert!(!self.2, "drop at deal");
			}
		}
	}
	let run = |fail| {
		let dropped = AtomicBool::new(false);
		let root = Net {
			at: 0,
			spec: Arc::new(Spec {
				edges: vec![(0, 1), (0, 2), (1, 3), (2, 3), (3, 4), (3, 5)],
				broken: vec![],
				merged: u8::MAX,
			}),
		};
		let search = checker(root)
			.canonical(|state| {
				assert_eq!(dropped.load(Ordering::SeqCst), state.at >= 3, "at {}", state.at);
				Key(state.at, &dropped, fail)
			})
			.assume_sound();
		spread(search, 2).check().unwrap().stats.distinct
	};
	assert_eq!(run(false), 4);
	assert!(message(|| run(true)).contains("drop at deal"));
	assert_eq!(run(false), 4);
}

/// Long heap-backed paths must check hits without retaining a growing
/// snapshot at every depth. This closure returns a non-Send key.
#[test]
fn exact_prefix_replays_deep_keys_through_the_last_slot() {
	struct Key<'a>(usize, &'a AtomicUsize, std::marker::PhantomData<std::rc::Rc<()>>);
	impl Clone for Key<'_> {
		fn clone(&self) -> Self {
			self.1.fetch_add(1, Ordering::Relaxed);
			Self(self.0, self.1, self.2)
		}
	}
	impl Drop for Key<'_> {
		fn drop(&mut self) {
			self.1.fetch_sub(1, Ordering::Relaxed);
		}
	}
	impl Eq for Key<'_> {}
	impl PartialEq for Key<'_> {
		fn eq(&self, other: &Self) -> bool {
			self.0 == other.0
		}
	}
	impl Hash for Key<'_> {
		fn hash<H: std::hash::Hasher>(&self, h: &mut H) {
			self.0.min(matching::SPLIT - 1).hash(h);
		}
	}

	let held = AtomicUsize::new(0);
	let run = || {
		checker(Last(0, matching::SPLIT + 1))
			.canonical(|state| {
				assert!(
					held.fetch_add(1, Ordering::Relaxed) <= matching::SPLIT.isqrt() + 1,
					"held a key per step"
				);
				Key(state.0, &held, std::marker::PhantomData)
			})
			.assume_sound()
			.max_states(matching::SPLIT)
	};
	for text in [message(|| run().check()), message(|| spread(run(), 2).check())] {
		assert!(text.contains("Hash collision"), "{text}");
	}
	assert_eq!(held.load(Ordering::Relaxed), 0);
}

/// A heap state repeats one level back and at two much older indices. A
/// successful plain parallel check must use the real global parent index.
#[test]
fn deep_repeats_use_bounded_replay_and_global_parents() {
	#[derive(Clone, Debug)]
	struct Count(Box<usize>, Arc<AtomicUsize>);
	impl Eq for Count {}
	impl PartialEq for Count {
		fn eq(&self, other: &Self) -> bool {
			self.0 == other.0
		}
	}
	impl Hash for Count {
		fn hash<H: std::hash::Hasher>(&self, h: &mut H) {
			self.0.hash(h)
		}
	}
	const STRIDE: usize = matching::SPLIT.isqrt();
	// The widest checkpoint gap. Jump to its final slot outside the cache.
	const GAP: usize = if cfg!(miri) { 4 } else { 512 };
	impl Machine for Count {
		type Event = usize;
		fn events(&self, out: &mut Vec<usize>) {
			let n = *self.0;
			if n < matching::SPLIT - 1 {
				out.push(n + 1);
			}
			if n > 0 {
				out.push(n - 1);
			}
			if n == 4 * STRIDE {
				out.push(2 * STRIDE + 3);
			}
			if n == matching::SPLIT - 1 {
				out.push(n - GAP);
			}
		}
		fn step(&self, event: &usize, cx: Step<'_, Self>) -> crate::Transition {
			self.1.fetch_add(1, Ordering::Relaxed);
			cx.update(|s| *s.0 = *event)
		}
	}
	for parallel in [true, false] {
		let steps = Arc::new(AtomicUsize::new(0));
		let run = checker(Count(Box::new(0), steps.clone()));
		let report = if parallel { spread(run, 2).check() } else { run.check() }.unwrap();
		assert_eq!(report.stats.distinct, matching::SPLIT);
		// Recent hits take no replay. The two old ones take three steps
		// and the maximum possible replay from a checkpoint.
		assert_eq!(steps.load(Ordering::Relaxed), report.stats.generated + 3 + GAP - 1);
	}
}

/// Repeated back edges to the same older deep state must hit the restored-key
/// LRU cache rather than replaying up to 511 steps on every probe.
#[test]
fn deep_back_edges_hit_restored_cache_without_quadratic_replay() {
	#[derive(Clone, Debug)]
	struct BackEdges(Box<usize>, Arc<AtomicUsize>);
	impl Eq for BackEdges {}
	impl PartialEq for BackEdges {
		fn eq(&self, other: &Self) -> bool {
			self.0 == other.0
		}
	}
	impl Hash for BackEdges {
		fn hash<H: std::hash::Hasher>(&self, h: &mut H) {
			self.0.hash(h)
		}
	}
	const GAP: usize = if cfg!(miri) { 4 } else { 512 };
	const BACKS: usize = if cfg!(miri) { 6 } else { 40 };
	const TARGET: usize = matching::SPLIT - 1 - GAP;
	impl Machine for BackEdges {
		type Event = usize;
		fn events(&self, out: &mut Vec<usize>) {
			let n = *self.0;
			if n < matching::SPLIT - 1 {
				out.push(n + 1);
			}
			if n + BACKS >= matching::SPLIT {
				out.push(TARGET);
			}
		}
		fn step(&self, event: &usize, cx: Step<'_, Self>) -> crate::Transition {
			self.1.fetch_add(1, Ordering::Relaxed);
			cx.update(|s| *s.0 = *event)
		}
		fn quiet(&self) -> Result<(), &'static str> {
			Ok(())
		}
	}
	for parallel in [false, true] {
		let steps = Arc::new(AtomicUsize::new(0));
		let run = checker(BackEdges(Box::new(0), steps.clone()));
		let report = if parallel { spread(run, 2).check() } else { run.check() }.unwrap();
		assert_eq!(report.stats.distinct, matching::SPLIT);
		// Exactly one replay of `GAP - 1` steps across all `BACKS` repeated hits.
		assert_eq!(steps.load(Ordering::Relaxed), report.stats.generated + GAP - 1);
	}
}

/// Deep heap-backed models crossing `SPLIT` (or dealing onto multiple workers
/// after reaching `depth >= SHALLOW`) must migrate every shallow and deep
/// frame into `Visited<()>`, `Visited<Number>`, and `Index` intact.
#[test]
fn prefix_split_with_deep_frames_in_serial_and_parallel_liveness_and_properties() {
	#[derive(Clone, Debug, PartialEq, Eq, Hash)]
	struct Deep {
		at: Box<usize>,
		end: usize,
		fork_at: Option<usize>,
	}
	impl Machine for Deep {
		type Event = usize;
		fn events(&self, out: &mut Vec<usize>) {
			let n = *self.at;
			if n < self.end {
				out.push(n + 1);
				if self.fork_at == Some(n) {
					out.push(self.end + 1);
				}
			} else if n == self.end + 1 {
				// Merge back into the chain after forcing width 2 past SHALLOW.
				out.push(self.fork_at.unwrap() + 2);
			}
		}
		fn step(&self, event: &usize, cx: Step<'_, Self>) -> crate::Transition {
			cx.update(|s| *s.at = *event)
		}
		fn quiet(&self) -> Result<(), &'static str> {
			Ok(())
		}
	}
	impl Fair for Deep {
		type Class = ();
		fn fairness(&self, _: &usize, _: &Self, out: &mut Vec<Fairness>) {
			out.push(Fairness::Weak(()));
		}
	}

	let shallow = matching::SPLIT.isqrt() / 2;
	// Case 1: crosses `SPLIT` directly with non-empty `deep` frames (serial and parallel).
	// Case 2: forks to width 2 past `SHALLOW` so `spread(..., 2)` deals and calls `own.shard()` with non-empty `deep`.
	for (end, fork_at, expected) in [
		(matching::SPLIT + 4, None, matching::SPLIT + 5),
		(shallow + 12, Some(shallow + 4), shallow + 14),
	] {
		let init = Deep {
			at: Box::new(0),
			end,
			fork_at,
		};
		let reaches = || Property::eventually("end", move |d: &Deep| *d.at == end);
		let recovers = || Property::recoverable("end", move |d: &Deep| *d.at == end);

		let serial_check = checker(init.clone()).check().unwrap();
		let par_check = spread(checker(init.clone()), 2).check().unwrap();
		assert_eq!(serial_check.stats.distinct, expected);
		assert_eq!(par_check.stats.distinct, expected);

		let serial_live = checker(init.clone()).property(reaches()).live().unwrap();
		let par_live = spread(checker(init.clone()), 2).property(reaches()).live().unwrap();
		assert_eq!(serial_live.stats.distinct, expected);
		assert_eq!(par_live.stats.distinct, expected);

		let serial_props = checker(init.clone()).property(recovers()).properties().unwrap();
		let par_props = spread(checker(init.clone()), 2)
			.property(recovers())
			.properties()
			.unwrap();
		assert_eq!(serial_props.stats.distinct, expected);
		assert_eq!(par_props.stats.distinct, expected);
	}
}

/// Panics or non-determinism inside `events()`, `step()`, or `Hash` during
/// `Prefix` deep replay must blame the replayed step rather than `` `Hash` or `Eq` ``
/// on the current back-edge.
#[test]
fn deep_prefix_replay_blames_events_step_and_nondeterminism() {
	#[derive(Clone, Copy, Debug, PartialEq, Eq)]
	enum Fault {
		EventsPanic,
		StepPanic,
		FewerEvents,
		RefusedStep,
		HashChanged,
	}

	#[derive(Clone, Debug)]
	struct ReplayFault {
		at: Box<usize>,
		end: usize,
		target: usize,
		fault_at: usize,
		fault: Fault,
		hits: Arc<AtomicUsize>,
	}
	impl PartialEq for ReplayFault {
		fn eq(&self, other: &Self) -> bool {
			self.at == other.at
		}
	}
	impl Eq for ReplayFault {}
	impl Hash for ReplayFault {
		fn hash<H: std::hash::Hasher>(&self, h: &mut H) {
			let n = *self.at;
			if self.fault == Fault::HashChanged && n == self.target && self.hits.fetch_add(1, Ordering::Relaxed) >= 2 {
				(n + 10_000).hash(h);
			} else {
				n.hash(h);
			}
		}
	}
	impl Machine for ReplayFault {
		type Event = usize;
		fn events(&self, out: &mut Vec<usize>) {
			let n = *self.at;
			if n == self.fault_at
				&& matches!(self.fault, Fault::EventsPanic | Fault::FewerEvents)
				&& self.hits.fetch_add(1, Ordering::Relaxed) >= 1
			{
				match self.fault {
					Fault::EventsPanic => panic!("replay events boom"),
					Fault::FewerEvents => return,
					_ => {}
				}
			}
			if n < self.end {
				out.push(n + 1);
			} else if n == self.end {
				// Back edge to the evicted deep state, triggering checkpoint replay.
				out.push(self.target);
			}
		}
		fn step(&self, event: &usize, cx: Step<'_, Self>) -> crate::Transition {
			let n = *self.at;
			if n == self.fault_at
				&& matches!(self.fault, Fault::StepPanic | Fault::RefusedStep)
				&& self.hits.fetch_add(1, Ordering::Relaxed) >= 1
			{
				match self.fault {
					Fault::StepPanic => panic!("replay step boom"),
					Fault::RefusedStep => return cx.refuse(),
					_ => {}
				}
			}
			cx.update(|s| *s.at = *event)
		}
		fn quiet(&self) -> Result<(), &'static str> {
			Ok(())
		}
	}
	impl Fair for ReplayFault {
		type Class = ();
		fn fairness(&self, _: &usize, _: &Self, out: &mut Vec<Fairness>) {
			out.push(Fairness::Weak(()));
		}
	}

	let shallow = matching::SPLIT.isqrt() / 2;
	// Checkpoint at `shallow`; `target` is 2 steps past it, and `end` evicts `target` from `recent`.
	let target = shallow + 2;
	let fault_at = shallow + 1;
	let end = target + if cfg!(miri) { 8 } else { 24 };
	let expected_path: Vec<usize> = (1..=fault_at).collect();
	let path_str = format!("{expected_path:?}");

	for fault in [
		Fault::EventsPanic,
		Fault::StepPanic,
		Fault::FewerEvents,
		Fault::RefusedStep,
		Fault::HashChanged,
	] {
		let make = || ReplayFault {
			at: Box::new(0),
			end,
			target,
			fault_at,
			fault,
			hits: Arc::new(AtomicUsize::new(0)),
		};
		// Test cover (keeps nodes on pass 1), live, and parallel prefix check.
		let cover_msg = message(|| {
			let _ = checker(make()).cover("any", |_| true).check();
		});
		let live_msg = message(|| {
			let _ = checker(make())
				.property(Property::eventually("end", move |s: &ReplayFault| *s.at == end))
				.live();
		});
		let parallel_msg = message(|| {
			let _ = checker(make()).threads(2).cover("any", |_| true).check();
		});
		for (label, text) in [("cover", cover_msg), ("live", live_msg), ("parallel", parallel_msg)] {
			assert!(
				!text.contains("`Hash` or `Eq`"),
				"{fault:?} in {label} was misattributed to Hash/Eq: {text}"
			);
			match fault {
				Fault::EventsPanic => {
					assert_eq!(
						text,
						format!("klaw: `events` panicked after events {path_str}: replay events boom"),
						"{label}"
					);
				}
				Fault::StepPanic => {
					assert_eq!(
						text,
						format!(
							"klaw: `step` panicked on {} after events {path_str}: replay step boom",
							fault_at + 1
						),
						"{label}"
					);
				}
				Fault::FewerEvents => assert!(text.contains("fewer events on prefix replay"), "{label}: {text}"),
				Fault::RefusedStep => {
					assert!(
						text.contains("a recorded step did not replay on prefix replay"),
						"{label}: {text}"
					)
				}
				Fault::HashChanged => assert!(text.contains("Hash changed on prefix replay"), "{label}: {text}"),
			}
		}
		// Plain check (without goals) also blames events/step accurately via its replay pass.
		if matches!(fault, Fault::FewerEvents | Fault::RefusedStep | Fault::HashChanged) {
			let plain = message(|| {
				let _ = checker(make()).check();
			});
			assert!(!plain.contains("`Hash` or `Eq`"), "{fault:?} plain: {plain}");
		}
	}
}
