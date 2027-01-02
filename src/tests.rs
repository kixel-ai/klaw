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

/// States that feed `Hash` the same input are taken to be one, so a search passes a broken model,
/// which an audit refuses.
#[test]
fn a_hash_that_skips_a_field_needs_an_audit() {
	let exit = Colliding { at: 0, exit: true };
	let back = Colliding { at: 0, exit: false };
	// 2 is merged into 1, so never expanded, and the step from it that breaks the rule never taken.
	let stats = checker(exit.clone()).check().unwrap().stats;
	assert_eq!((stats.distinct, stats.generated), (2, 2));
	assert!(checker(back.clone()).find(|c| c.at == 2).unwrap().is_none());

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
			&mut Visited::<()>::default(),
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
		&mut Visited::<()>::default(),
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
		let mut checker = checker(init.clone());
		checker.bounds = bounds;
		let got = outcome(checker.check().map(|report| report.stats));
		let expected = direct(&init, bounds);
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
