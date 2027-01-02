//! The history search on several threads against one, however few histories a level holds, and
//! what it does at each history a callback may stop it at. `tests/integration/history.rs` checks the rest.

#[path = "../../tests/common/history.rs"]
mod common;

use std::any::Any;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::panic::{AssertUnwindSafe, catch_unwind, panic_any};
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Condvar, Mutex};

use common::{
	Broken, Recorded, ReplayHistory, ReplayRules, SEEDS, Tiny, bare, broken, check, judge, kind, native_history,
	unwrap_log,
};

use super::*;
use crate::builder::Parallel;
use crate::tests::{SHARDS, shards, test_size};
use crate::{Bound, Disabled, SearchPhase};

#[test]
fn distinct_uses_equality_when_debug_differs() {
	#[derive(Eq)]
	struct Event(u8, u8);

	impl PartialEq for Event {
		fn eq(&self, other: &Self) -> bool {
			self.0 == other.0
		}
	}

	impl fmt::Debug for Event {
		fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
			self.1.fmt(formatter)
		}
	}

	let offers = [Event(1, 0), Event(1, 1), Event(2, 0), Event(1, 2), Event(2, 1)];
	let unique: Vec<_> = distinct(&offers).collect();
	assert_eq!(unique.len(), 2);
	assert_eq!((unique[0].0, unique[1].0), (1, 2));
}

/// `search` on `threads` threads, which share every level of two histories or more.
fn on<H: History, A, K>(
	search: Histories<H, DepthPolicy, Full, crate::builder::NoGoals, A, K>,
	threads: usize,
) -> Histories<H, DepthPolicy, Parallel, crate::builder::NoGoals, A, K> {
	let mut many = search.threads(threads);
	many.searches.spread = 1;
	many
}

#[test]
fn native_history_steps_consume_non_clone_state_and_walk_checks_rules() {
	struct Model;
	struct State(u8, Rc<()>);

	impl History for Model {
		type Event = u8;
		type State = State;

		fn init(&self, _: &mut Rules) -> State {
			State(0, Rc::new(()))
		}

		fn events(&self, _: &[u8], state: &State, out: &mut Vec<u8>) {
			if state.0 < 2 {
				out.push(0);
			}
		}

		fn step(&self, mut state: State, event: &u8, cx: HistoryStep<'_, State>) -> crate::Transition {
			let _ = &state.1;
			if *event != 0 || state.0 == 2 {
				return cx.refuse();
			}
			state.0 += 1;
			let (state, mut commit) = cx.commit(state);
			commit.require(state.0 <= 2, "AtMostTwo");
			commit.done()
		}

		fn quiet(&self, state: &State) -> Result<(), &'static str> {
			if state.0 == 2 { Ok(()) } else { Err("Deadlock") }
		}
	}

	let report = history(Model).up_to(2).check().unwrap();
	assert_eq!(report.stats.distinct, 3);
	let threaded = history(Model).up_to(2).threads(2).check().unwrap();
	assert_eq!(threaded.stats, report.stats);

	let mut walk = walk_history(Model);
	assert!(walk.step(1).is_err());
	assert_eq!(walk.state().0, 0);
	walk.run([0, 0]).unwrap();
	assert_eq!(walk.events(), &[0, 0]);
	walk.check_quiet().unwrap();
}

/// Eight branches, each with one distinct offer. Odd branches refuse it and
/// settle immediately. Even branches settle one level later.
#[derive(Default)]
struct Branches {
	inits: AtomicUsize,
	live: AtomicUsize,
	peak: AtomicUsize,
	fault: Option<ViolationKind>,
}

#[derive(Debug)]
struct Branch<'a> {
	live: &'a AtomicUsize,
	path: Vec<u8>,
}

impl Drop for Branch<'_> {
	fn drop(&mut self) {
		self.live.fetch_sub(1, Ordering::Relaxed);
	}
}

impl<'a> History for &'a Branches {
	type Event = u8;
	type State = Branch<'a>;

	fn init(&self, _: &mut Rules) -> Self::State {
		self.inits.fetch_add(1, Ordering::Relaxed);
		let live = self.live.fetch_add(1, Ordering::Relaxed) + 1;
		self.peak.fetch_max(live, Ordering::Relaxed);
		Branch {
			live: &self.live,
			path: vec![],
		}
	}

	fn events(&self, path: &[u8], state: &Self::State, out: &mut Vec<u8>) {
		assert_eq!(state.path, path);
		match path {
			[] => out.extend(0..8),
			[_] => out.extend([8, 8]),
			_ => {}
		}
	}

	fn step(&self, mut state: Self::State, event: &u8, cx: HistoryStep<'_, Self::State>) -> crate::Transition {
		if state.path.first().is_some_and(|b| b % 2 == 1) {
			return cx.refuse();
		}
		state.path.push(*event);
		let (next, mut commit) = cx.commit(state);
		commit.require(
			self.fault != Some(ViolationKind::StepRule) || next.path != [2, 8],
			"Step",
		);
		commit.done()
	}

	fn invariant(&self, state: &Self::State) -> Result<(), &'static str> {
		if self.fault == Some(ViolationKind::Invariant) && state.path == [2, 8] {
			Err("Invariant")
		} else {
			Ok(())
		}
	}

	fn quiet(&self, state: &Self::State) -> Result<(), &'static str> {
		assert_eq!(state.path.len(), if state.path[0] % 2 == 1 { 1 } else { 2 });
		if self.fault == Some(ViolationKind::Quiet) && state.path == [3] {
			Err("Quiet")
		} else {
			Ok(())
		}
	}
}

#[test]
fn wide_single_offer_levels_keep_only_working_states() {
	for threads in [1, 2, 4] {
		let model = Branches::default();
		let search = || history(&model).max_depth(2);
		let report = on(search(), threads).check().unwrap();
		assert_eq!(
			report.stats,
			Stats {
				distinct: 13,
				generated: 12,
				depth: 2,
				queue: 8,
				refused: 4,
				quiet: 8
			}
		);
		// Eight first steps including one on the initial state, eight second
		// attempts, and four quiet checks, as the four that offer nothing settle while live.
		assert_eq!(model.inits.load(Ordering::Relaxed), 8 + 8 + 4);
		assert_eq!(model.live.load(Ordering::Relaxed), 0);
		// The root can coexist with one sibling. Workers own one state each.
		assert!(model.peak.load(Ordering::Relaxed) <= threads.max(2));
		model.inits.store(0, Ordering::Relaxed);
		assert_eq!(on(search(), threads).find(|_, _| false), Ok(None));
		assert_eq!(model.inits.load(Ordering::Relaxed), 8 + 8);
		assert_eq!(on(search(), threads).find_quiet(|_, _| true), Ok(Some(vec![1])));
		assert_eq!(search().check(), Ok(report));
	}
}

#[test]
fn incremental_bounds_stops_and_walks_match_the_tree() {
	let model = Branches::default();
	let search = || history(&model).max_depth(2);
	let bounded = search().max_histories(10).check();
	let Err(Error::Exceeded(limit)) = &bounded else {
		panic!("{bounded:?}")
	};
	assert_eq!(limit.bound, Bound::Histories(10));
	assert_eq!(limit.levels, [1, 8, 1]);
	assert_eq!(limit.trace, [2, 8]);
	let stop = |progress: &Progress<'_>| {
		assert_eq!(progress.phase, SearchPhase::Explore);
		if progress.stats.depth == 2 {
			ControlFlow::Break(())
		} else {
			ControlFlow::Continue(())
		}
	};
	let stopped = search().on_progress(stop).check();
	let Err(Error::Exceeded(limit)) = &stopped else {
		panic!("{stopped:?}")
	};
	assert_eq!(limit.bound, Bound::Stopped);
	assert_eq!(limit.levels, [1, 8, 4]);
	assert_eq!(limit.trace, [0, 8]);
	for threads in [1, 2, 4] {
		assert_eq!(on(search().max_histories(10), threads).check(), bounded);
		assert_eq!(on(search().on_progress(stop), threads).check(), stopped);
		assert_eq!(on(search().audit(), threads).check(), search().check());
	}

	let mut walk = walk_history(&model);
	walk.step(1).unwrap();
	let refused = walk.step(8).unwrap_err();
	assert_eq!(refused.clone(), refused);
	assert_eq!(refused.refusal().unwrap().step, 2);
	assert_eq!(walk.taken(), 1);
	assert_eq!(walk.state().path, [1]);
	walk.check_quiet().unwrap();

	for kind in [ViolationKind::StepRule, ViolationKind::Invariant, ViolationKind::Quiet] {
		let model = Branches {
			fault: Some(kind),
			..Branches::default()
		};
		let search = || history(&model).max_depth(2);
		let expected = search().check().unwrap_err();
		assert_eq!(on(search(), 2).check(), Err(expected.clone()));
		let mut walk = walk_history(&model);
		let (prefix, error) = if kind == ViolationKind::Quiet {
			walk.step(3).unwrap();
			(3, walk.check_quiet().unwrap_err())
		} else {
			(2, walk.run([2, 8]).unwrap_err())
		};
		let violation = error.violation().unwrap();
		assert_eq!(violation.kind, kind);
		assert_eq!(violation.trace(), expected.violation().unwrap().trace());
		assert_eq!(walk.events(), [prefix]);
		assert_eq!(walk.state().path, [prefix]);
		assert_eq!(walk.taken(), 1);
	}
}

#[test]
fn an_unfinished_commit_cannot_enable_an_event() {
	struct Unfinished;
	impl History for Unfinished {
		type Event = ();
		type State = u8;
		fn init(&self, _: &mut Rules) -> u8 {
			0
		}
		fn events(&self, _: &[()], _: &u8, out: &mut Vec<()>) {
			out.push(());
		}
		fn step(&self, state: u8, _: &(), cx: HistoryStep<'_, u8>) -> crate::Transition {
			let (_, mut commit) = cx.commit(state + 1);
			commit.require(false, "Unfinished");
			// Simulate returning a token from some other transition.
			crate::Transition::new()
		}
		fn quiet(&self, state: &u8) -> Result<(), &'static str> {
			assert_eq!(*state, 0);
			Ok(())
		}
	}
	let stats = history(Unfinished).max_depth(1).audit().check().unwrap().stats;
	assert_eq!((stats.distinct, stats.refused, stats.quiet), (1, 1, 1));
	assert_eq!(history(Unfinished).up_to(1).find(|_, state| *state == 1), Ok(None));
	let mut walk = walk_history(Unfinished);
	assert!(walk.step(()).unwrap_err().refusal().is_some());
	assert_eq!(walk.taken(), 0);
	walk.check_quiet().unwrap();
}

#[test]
#[should_panic(expected = "`threads` must be greater than zero")]
fn history_threads_reject_zero() {
	let _ = native_history(Tiny { seed: 0 }).up_to(1).threads(0);
}

/// Every small drawn model at every depth up to four: on any count of threads, `check` returns
/// exactly what one thread does and, where that is a pass, evaluates exactly the same.
fn threads_match_the_serial_search(shard: usize) {
	let mut seen = BTreeMap::<String, usize>::new();
	// Keep the verdict counts below on every shard. The last reaches its quota at seed 670.
	let seeds = test_size(SEEDS, 704, 8);
	for seed in (0..seeds).skip(shard).step_by(SHARDS) {
		for depth in 0..=4 {
			let (one, one_log) = check(Tiny { seed }, depth);
			*seen.entry(kind(&one)).or_default() += 1;
			for threads in [1, 2, 5] {
				let context = || format!("seed {seed} depth {depth} threads {threads}");
				let (model, log) = Recorded::new(Tiny { seed });
				let many = on(native_history(model).up_to(depth), threads)
					.check()
					.map(|report| report.stats);
				assert_eq!(
					many,
					one.clone().map_err(|broken| Error::Violation(Box::new(broken))),
					"{}",
					context()
				);
				if many.is_ok() || threads == 1 {
					assert_eq!(unwrap_log(log), one_log, "{}", context());
				}
			}

			let (model, log) = Recorded::new(Tiny { seed });
			let one = native_history(model).max_depth(depth).check();
			let one_log = unwrap_log(log);
			let kind = match &one {
				Ok(_) => "bounded",
				Err(Error::Exceeded(_)) => "exceeded",
				Err(_) => "broken",
			};
			*seen.entry(kind.to_string()).or_default() += 1;
			for threads in [2, 5] {
				let context = || format!("seed {seed} max depth {depth} threads {threads}");
				let (model, log) = Recorded::new(Tiny { seed });
				let many = on(native_history(model).max_depth(depth), threads).check();
				assert_eq!(many, one, "seed {seed} max depth {depth} threads {threads}");
				// Past the bound, each thread also stops at a history's first accepted extension.
				if !matches!(many, Err(Error::Violation(_))) {
					assert_eq!(unwrap_log(log), one_log, "{}", context());
				}
			}
		}
	}
	for kind in [
		"pass", "Bad", "Odd", "Deadlock", "Stuck", "bounded", "exceeded", "broken",
	] {
		assert!(
			cfg!(miri) || seen.get(kind).is_some_and(|&n| n >= 20 / SHARDS),
			"{kind}: {seen:?}"
		);
	}
}

shards!(threads_match_the_serial_search);

/// What goes wrong at one history of a [`Script`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Fault {
	/// It breaks the invariant.
	Broken,
	/// Its replay breaks a rule.
	Midway,
	/// It is terminal, and its quiet rule holds.
	Ends,
	/// It is terminal, and breaks its quiet rule.
	Stuck,
	PanicReplay,
	PanicInvariant,
	/// As `PanicInvariant`, with a payload that is not a string.
	PanicAny,
	PanicEvents,
	/// It is terminal, and its quiet rule panics.
	PanicQuiet,
	/// Every second replay is refused, which only an audit notices.
	FlickerReplay,
	/// Every second replay breaks the invariant.
	FlickerInvariant,
	/// Every second replay offers nothing.
	FlickerEvents,
	/// It is terminal, and every second quiet rule breaks.
	FlickerQuiet,
}

const FAULTS: [Fault; 13] = [
	Fault::Broken,
	Fault::Midway,
	Fault::Ends,
	Fault::Stuck,
	Fault::PanicReplay,
	Fault::PanicInvariant,
	Fault::PanicAny,
	Fault::PanicEvents,
	Fault::PanicQuiet,
	Fault::FlickerReplay,
	Fault::FlickerInvariant,
	Fault::FlickerEvents,
	Fault::FlickerQuiet,
];

/// The history `at` waits for a replay of `until` to begin.
struct Hold {
	at: &'static [u8],
	until: &'static [u8],
}

/// Four events, then two at a time, ending after three, with the `faults` at the histories they
/// name.
#[derive(Default)]
struct Script<'a> {
	faults: &'a [(&'static [u8], Fault)],
	/// Whether a fault happens only the first time its callback asks about its history.
	once: bool,
	holds: &'a [Hold],
	/// How many times each history was replayed.
	replays: Mutex<BTreeMap<Vec<u8>, usize>>,
	replayed: Condvar,
	/// The faults that have happened.
	spent: Mutex<BTreeSet<Vec<u8>>>,
}

/// A replayed history, and how many times it was replayed before.
struct Played {
	history: Vec<u8>,
	before: usize,
}

impl Script<'_> {
	fn fault(&self, history: &[u8]) -> Option<Fault> {
		(self.faults.iter())
			.find(|(at, _)| *at == history)
			.map(|&(_, fault)| fault)
	}

	/// Whether the fault at `history` happens now, given that it is one of the caller's.
	fn happens(&self, history: &[u8]) -> bool {
		!self.once || self.spent.lock().unwrap().insert(history.to_vec())
	}
}

impl ReplayHistory for Script<'_> {
	type Event = u8;
	type Observation = Played;

	fn events(&self, history: &[u8], played: &Played, out: &mut Vec<u8>) {
		match self.fault(history) {
			Some(Fault::PanicEvents) if self.happens(history) => panic!("events"),
			Some(Fault::FlickerEvents) if played.before % 2 == 1 => return,
			_ => {}
		}
		out.extend(0..if history.is_empty() { 4 } else { 2 });
	}

	fn replay(&self, history: &[u8], cx: &mut ReplayRules) -> Result<Played, Disabled> {
		let mut replays = self.replays.lock().unwrap();
		let count = replays.entry(history.to_vec()).or_default();
		let before = *count;
		*count += 1;
		self.replayed.notify_all();
		for hold in self.holds.iter().filter(|hold| hold.at == history) {
			replays = (self.replayed)
				.wait_while(replays, |replays| !replays.contains_key(hold.until))
				.unwrap();
		}
		drop(replays);
		let ends = history.split_last().and_then(|(_, parent)| self.fault(parent));
		if let Some(Fault::Ends | Fault::Stuck | Fault::PanicQuiet | Fault::FlickerQuiet) = ends {
			return Err(Disabled);
		}
		match self.fault(history) {
			Some(Fault::PanicReplay) if self.happens(history) => panic!("replay"),
			Some(Fault::Midway) if self.happens(history) => cx.require(false, "Midway"),
			_ => {}
		}
		match self.fault(history) {
			_ if history.len() > 3 => Err(Disabled),
			Some(Fault::FlickerReplay) if before % 2 == 1 => Err(Disabled),
			_ => Ok(Played {
				history: history.to_vec(),
				before,
			}),
		}
	}

	fn invariant(&self, played: &Played) -> Result<(), &'static str> {
		match self.fault(&played.history) {
			Some(Fault::Broken) if self.happens(&played.history) => Err("Bad"),
			Some(Fault::PanicInvariant) if self.happens(&played.history) => panic!("invariant"),
			Some(Fault::PanicAny) if self.happens(&played.history) => panic_any(played.history.clone()),
			Some(Fault::FlickerInvariant) if played.before % 2 == 1 => Err("Flicker"),
			_ => Ok(()),
		}
	}

	fn quiet(&self, played: &Played) -> Result<(), &'static str> {
		match self.fault(&played.history) {
			Some(Fault::Ends) => Ok(()),
			Some(Fault::Stuck) if self.happens(&played.history) => Err("Stuck"),
			Some(Fault::PanicQuiet) if self.happens(&played.history) => panic!("quiet"),
			Some(Fault::FlickerQuiet) if played.before % 2 == 1 => Err("Flicker"),
			_ => Ok(()),
		}
	}
}

/// How a check ended: what it returned, or the message or history it panicked with.
type Ended = Result<Result<Stats, Error<Vec<u8>>>, String>;

fn ended(check: impl FnOnce() -> Result<Stats, Error<Vec<u8>>>) -> Ended {
	catch_unwind(AssertUnwindSafe(check)).map_err(|payload: Box<dyn Any + Send>| {
		(payload.downcast_ref::<String>().cloned())
			.or_else(|| payload.downcast_ref::<Vec<u8>>().map(|history| format!("{history:?}")))
			.expect("a labelled message or a history")
	})
}

/// How a check of `script`, whose histories `max_depth` bounds, ends on `threads` threads, or without any where `None`, and how many
/// times it replayed each history.
fn play(
	script: Script<'_>,
	max_depth: usize,
	audit: bool,
	threads: Option<usize>,
) -> (Ended, BTreeMap<Vec<u8>, usize>) {
	/// Lends the script to the search, so its counts outlive it.
	struct Lent<'a>(&'a Script<'a>);
	impl ReplayHistory for Lent<'_> {
		type Event = u8;
		type Observation = Played;

		fn events(&self, history: &[u8], played: &Played, out: &mut Vec<u8>) {
			ReplayHistory::events(self.0, history, played, out);
		}

		fn replay(&self, history: &[u8], cx: &mut ReplayRules) -> Result<Played, Disabled> {
			self.0.replay(history, cx)
		}

		fn invariant(&self, played: &Played) -> Result<(), &'static str> {
			ReplayHistory::invariant(self.0, played)
		}

		fn quiet(&self, played: &Played) -> Result<(), &'static str> {
			ReplayHistory::quiet(self.0, played)
		}
	}
	let ended = match (audit, threads) {
		(false, None) => ended(|| {
			native_history(Lent(&script))
				.max_depth(max_depth)
				.check()
				.map(|report| report.stats)
		}),
		(true, None) => ended(|| {
			native_history(Lent(&script))
				.max_depth(max_depth)
				.audit()
				.check()
				.map(|report| report.stats)
		}),
		(false, Some(threads)) => ended(|| {
			on(native_history(Lent(&script)).max_depth(max_depth), threads)
				.check()
				.map(|report| report.stats)
		}),
		(true, Some(threads)) => ended(|| {
			on(native_history(Lent(&script)).max_depth(max_depth).audit(), threads)
				.check()
				.map(|report| report.stats)
		}),
	};
	(ended, script.replays.into_inner().unwrap())
}

/// Two faults of every kind at histories of one or two events, in either order: whichever one
/// thread reports, or panics at, so do several, whether auditing or not. A broken child yields to
/// a shorter history's quiet rule before or after it, but not to a panic one thread never reaches.
fn threads_match_the_serial_search_past_faults(shard: usize) {
	const AT: [&[u8]; 5] = [&[0], &[1], &[0, 1], &[1, 0], &[2, 1]];
	let mut seen = BTreeMap::<String, usize>::new();
	let at = if cfg!(miri) { &AT[..2] } else { &AT[..] };
	let faults = if cfg!(miri) { &FAULTS[..9] } else { &FAULTS[..] };
	for (i, first) in at.iter().enumerate() {
		for second in &at[i + 1..] {
			for (a, b) in (0..faults.len()).flat_map(|a| (0..faults.len()).map(move |b| (a, b))) {
				// Every fault comes first and second in every shard.
				if (a + b) % SHARDS != shard {
					continue;
				}
				let (a, b) = (faults[a], faults[b]);
				let faults = [(*first, a), (*second, b)];
				for (max_depth, audit) in [(3, false), (3, true), (2, false)] {
					let flickers = |fault| FAULTS[9..].contains(&fault);
					// Without an audit, one thread cannot tell either.
					if !audit && (flickers(a) || flickers(b)) {
						continue;
					}
					let script = || Script {
						faults: &faults,
						..Script::default()
					};
					let (one, replays) = play(script(), max_depth, audit, None);
					let kind = match &one {
						Ok(Ok(_)) => "pass".to_string(),
						Ok(Err(error)) => error.rule().unwrap_or("exceeded").to_string(),
						Err(message) if message.starts_with("klaw: ") => message.split('`').nth(1).unwrap().to_string(),
						Err(message) => message.split(" after").next().unwrap().to_string(),
					};
					*seen.entry(kind).or_default() += 1;
					for threads in [2, 5] {
						let (many, again) = play(script(), max_depth, audit, Some(threads));
						assert_eq!(
							many, one,
							"{faults:?} max depth {max_depth} audit {audit} threads {threads}"
						);
						if matches!(many, Ok(Ok(_))) {
							assert_eq!(
								again, replays,
								"{faults:?} max depth {max_depth} audit {audit} threads {threads}"
							);
						}
					}
				}
			}
		}
	}
	for kind in [
		"pass",
		"exceeded",
		"Bad",
		"Midway",
		"Stuck",
		"step",
		"invariant",
		"events",
		"quiet",
		"[0]",
		"[0, 1]",
	] {
		assert!(cfg!(miri) || seen.contains_key(kind), "{kind}: {seen:?}");
	}
	for audit in ["replay", "replay/invariant", "events", "replay/quiet"] {
		let mismatch = |kind: &String| kind.contains(&format!("`: {audit}")) || kind.ends_with(audit);
		assert!(cfg!(miri) || seen.keys().any(mismatch), "{audit}: {seen:?}");
	}
}

shards!(threads_match_the_serial_search_past_faults);

/// One thread extends `[0]` and `[2]` and the other `[1]`, finishing after both, so in whatever
/// order their work is joined it is out of order: the first history still wins.
#[test]
fn threads_finishing_out_of_order_match_the_serial_search() {
	let holds = [
		Hold {
			at: &[0, 0],
			until: &[1, 0],
		},
		Hold {
			at: &[1, 1],
			until: &[2, 0],
		},
	];
	for (first, second) in [
		(Fault::Broken, Fault::Broken),
		(Fault::Broken, Fault::PanicInvariant),
		(Fault::PanicInvariant, Fault::Broken),
		(Fault::PanicReplay, Fault::PanicReplay),
	] {
		// A stuck `[2]` is shorter than a broken `[1, 1]`, though not than a panic there.
		for faults in [
			[(&[1u8, 1][..], first), (&[2, 0], second)],
			[(&[1, 1], first), (&[2], Fault::Stuck)],
		] {
			let (one, _) = play(
				Script {
					faults: &faults,
					..Script::default()
				},
				3,
				false,
				None,
			);
			let (many, _) = play(
				Script {
					faults: &faults,
					holds: &holds,
					..Script::default()
				},
				3,
				false,
				Some(2),
			);
			assert_eq!(many, one, "{faults:?}");
		}
	}
}

/// A model breaking the determinism it promises, failing only the first time it is asked: a
/// failure any thread saw is reported, never replayed into a pass.
#[test]
fn a_failure_seen_once_never_passes() {
	// The last is past the depth, replayed only to show that the history it extends ends.
	for at in [&[1][..], &[3], &[0, 1], &[1, 0], &[3, 1], &[2, 1, 0, 1]] {
		for fault in [
			Fault::Broken,
			Fault::Midway,
			Fault::Stuck,
			Fault::PanicReplay,
			Fault::PanicInvariant,
			Fault::PanicEvents,
			Fault::PanicQuiet,
		] {
			// A refused replay reaches no other callback.
			if at.len() > 3 && !matches!(fault, Fault::PanicReplay | Fault::Midway) {
				continue;
			}
			let faults = [(at, fault)];
			for threads in [1, 2, 5] {
				let script = Script {
					faults: &faults,
					once: true,
					..Script::default()
				};
				let (ended, _) = play(script, 3, false, Some(threads));
				assert!(
					!matches!(ended, Ok(Ok(_))),
					"{faults:?} on {threads} threads: {ended:?}"
				);
			}
		}
	}
	// Past the depth, nor is a panic replayed into an exceeded search.
	let script = Script {
		faults: &[(&[2, 1, 0], Fault::PanicReplay)],
		once: true,
		..Script::default()
	};
	let (ended, _) = play(script, 2, false, Some(2));
	assert!(ended.is_err(), "{ended:?}");
}

/// Why [`listed`] says a check gives no pass.
#[derive(Debug)]
enum Unpassed {
	Broken(Broken),
	Exceeded(Exceeded<Vec<u8>>),
}

/// What a check of `model` at `limit` and `histories` reports, less some counts, by listing every
/// accepted history breadth first, sharing nothing with the search.
fn listed(model: &Tiny, limit: Limit, histories: usize) -> (Result<(), Unpassed>, Stats) {
	let (depth, last) = match limit {
		Limit::MaxDepth(depth) => (depth, depth + 1),
		Limit::UpTo(depth) => (depth, depth),
	};
	let mut all: Vec<(Vec<u8>, Result<(), &'static str>)> = Vec::new();
	let mut terminals = Vec::new();
	let mut level = vec![vec![]];
	for length in 0..=last {
		let mut next = Vec::new();
		for history in &level {
			let (seen, rule) = judge(model, history).ok().unwrap();
			all.push((history.clone(), rule));
			if length == last {
				continue;
			}
			let mut offers = Vec::new();
			for event in seen.offers {
				if !offers.contains(&event) {
					offers.push(event);
				}
			}
			let children = offers.into_iter().map(|event| [&history[..], &[event]].concat());
			let children: Vec<_> = children.filter(|child| judge(model, child).is_ok()).collect();
			if children.is_empty() {
				terminals.push((history.clone(), seen.quiet));
			}
			next.extend(children);
		}
		level = next;
	}
	let within = all.iter().filter(|(history, _)| history.len() <= depth).count();
	let admitted = &all[..histories.min(within)];
	let settled = |(history, _): &&(Vec<u8>, _)| admitted.iter().any(|(kept, _)| kept == history);
	let terminals: Vec<_> = terminals.iter().filter(settled).collect();
	let broke = admitted.iter().find(|(_, rule)| rule.is_err());
	let quiet = terminals.iter().find(|(_, rule)| rule.is_err());
	let stats = Stats {
		distinct: admitted.len(),
		depth: admitted.last().unwrap().0.len(),
		quiet: terminals.len(),
		..Stats::START
	};
	let first = match (broke, quiet) {
		(Some(broke), quiet) if quiet.is_none_or(|(quiet, _)| broke.0.len() <= quiet.len()) => Some(broke),
		(_, quiet) => quiet.copied(),
	};
	let result = match (first, all.get(admitted.len())) {
		(Some((history, rule)), _) => Err(Unpassed::Broken(broken(rule.unwrap_err(), history.clone()))),
		(None, None) => Ok(()),
		(None, Some((past, _))) => Err(Unpassed::Exceeded(Exceeded {
			bound: if admitted.len() == histories {
				Bound::Histories(histories)
			} else {
				Bound::Depth(depth)
			},
			stats,
			levels: (0..=stats.depth)
				.map(|length| admitted.iter().filter(|(history, _)| history.len() == length).count())
				.collect(),
			trace: past.clone(),
		})),
	};
	(result, stats)
}

/// Every small drawn model at every depth and bound on histories: a check reports what listing them
/// says, on one thread and on several, which agree on every count.
fn max_histories_match_a_listing(shard: usize) {
	let mut seen = BTreeMap::<&str, usize>::new();
	// All shards cover all four outcomes by seed 33.
	let seeds = test_size(600, 40, 2);
	for seed in (0..seeds).skip(shard).step_by(SHARDS) {
		for limit in [Limit::UpTo(2), Limit::UpTo(3), Limit::MaxDepth(1), Limit::MaxDepth(3)] {
			for n in 1..=12 {
				let context = || format!("seed {seed} {limit:?} histories {n}");
				let search = || {
					let search = native_history(Tiny { seed }).max_histories(n);
					match limit {
						Limit::MaxDepth(depth) => search.max_depth(depth),
						Limit::UpTo(depth) => search.up_to(depth),
					}
				};
				let one = search().check();
				let (want, stats) = listed(&Tiny { seed }, limit, n);
				match (&one, &want) {
					(Ok(report), Ok(())) => {
						let got = report.stats;
						assert_eq!(
							(got.distinct, got.depth, got.quiet),
							(stats.distinct, stats.depth, stats.quiet)
						);
						*seen.entry("pass").or_default() += 1;
					}
					(Err(Error::Violation(got)), Err(Unpassed::Broken(want))) => {
						assert_eq!(bare(*got.clone()), *want, "{}", context());
						*seen.entry("broken").or_default() += 1;
					}
					(Err(Error::Exceeded(got)), Err(Unpassed::Exceeded(want))) => {
						let counts = |exceeded: &Exceeded<Vec<u8>>| {
							let Exceeded { stats, .. } = exceeded;
							(stats.distinct, stats.depth, stats.quiet)
						};
						assert_eq!(counts(got), counts(want), "{}", context());
						assert_eq!(
							(got.bound, &got.levels, &got.trace),
							(want.bound, &want.levels, &want.trace),
							"{}",
							context()
						);
						let kind = if got.bound == Bound::Histories(n) {
							"histories"
						} else {
							"depth"
						};
						*seen.entry(kind).or_default() += 1;
					}
					_ => panic!("{one:?} want {want:?}: {}", context()),
				}
				assert_eq!(search().audit().check(), one, "{}", context());
				for threads in [2, 5] {
					assert_eq!(on(search(), threads).check(), one, "{threads} threads {}", context());
				}
			}
		}
	}
	for kind in ["pass", "broken", "histories", "depth"] {
		assert!(
			cfg!(miri) || seen.get(kind).is_some_and(|&n| n >= 20),
			"{kind}: {seen:?}"
		);
	}
}

shards!(max_histories_match_a_listing);

/// Every small drawn model: a search told to go on reports what one without a callback does, and
/// one told to stop before any replay does so there, unless the level already broke a rule.
#[test]
fn a_callback_stops_a_history_search_where_told() {
	fn search<H: ReplayHistory>(model: H, limit: Limit) -> Histories<'static, common::NativeModel<H>> {
		match limit {
			Limit::MaxDepth(depth) => native_history(model).max_depth(depth),
			Limit::UpTo(depth) => native_history(model).up_to(depth),
		}
	}
	let mut seen = BTreeMap::<&str, usize>::new();
	let seeds = if cfg!(miri) { 2 } else { 150 };
	for seed in 0..seeds {
		for limit in [Limit::UpTo(3), Limit::MaxDepth(2)] {
			let expected = search(Tiny { seed }, limit).check();
			let mut calls = 0;
			let got = search(Tiny { seed }, limit).on_progress(|progress| {
				assert_eq!(progress.phase, SearchPhase::Explore);
				assert_eq!(progress.levels.len(), progress.stats.depth + 1);
				calls += 1;
				ControlFlow::Continue(())
			});
			assert_eq!(got.check(), expected, "seed {seed} {limit:?}");
			for stop in 0..calls {
				let (model, log) = Recorded::new(Tiny { seed });
				let mut asked = 0;
				let mut pending = false;
				let got = search(model, limit)
					.on_progress(|progress| {
						asked += 1;
						assert!(asked <= stop + 1, "asked again once broken off");
						if asked <= stop {
							return ControlFlow::Continue(());
						}
						let length = progress.levels.len();
						let within = !matches!(limit, Limit::MaxDepth(depth) if length > depth);
						pending = within
							&& log.lock().unwrap().replays.keys().any(|path| {
								path.len() == length && matches!(judge(&Tiny { seed }, path), Ok((_, Err(_))))
							});
						ControlFlow::Break(())
					})
					.check();
				if pending {
					assert_eq!(got, expected, "seed {seed} {limit:?} stop {stop}");
					assert!(matches!(got, Err(Error::Violation(_))));
					*seen.entry("pending").or_default() += 1;
					continue;
				}
				let Err(Error::Exceeded(exceeded)) = got else {
					panic!("{got:?} seed {seed} {limit:?} stop {stop}");
				};
				assert_eq!(exceeded.bound, Bound::Stopped);
				assert_eq!(exceeded.trace.len(), exceeded.stats.depth);
				assert_eq!(exceeded.trace.len() + 1, exceeded.levels.len());
				assert!(judge(&Tiny { seed }, &exceeded.trace).is_ok());
				*seen.entry("stopped").or_default() += 1;
			}
		}
	}
	assert!(cfg!(miri) || seen["pending"] >= 20 && seen["stopped"] >= 20, "{seen:?}");
}

#[test]
fn history_key_collapses_commuting_non_clone_states() {
	#[derive(Clone, Debug, PartialEq, Eq)]
	enum Event {
		A,
		B,
	}
	struct Model;
	struct State(u8, std::sync::Arc<()>);
	impl History for Model {
		type Event = Event;
		type State = State;
		fn init(&self, _: &mut Rules) -> State {
			State(0, std::sync::Arc::new(()))
		}
		fn events(&self, _: &[Event], state: &State, out: &mut Vec<Event>) {
			let _ = &state.1;
			if state.0 & 1 == 0 {
				out.push(Event::A);
			}
			if state.0 & 2 == 0 {
				out.push(Event::B);
			}
		}
		fn step(&self, mut state: State, event: &Event, cx: HistoryStep<'_, State>) -> crate::Transition {
			let _ = &state.1;
			state.0 |= match event {
				Event::A => 1,
				Event::B => 2,
			};
			cx.accept(state)
		}
		fn quiet(&self, state: &State) -> Result<(), &'static str> {
			(state.0 == 3).then_some(()).ok_or("Deadlock")
		}
	}

	let exact = history(Model).up_to(2).check().unwrap();
	assert_eq!(exact.stats.distinct, 5);
	let reduced = history(Model)
		.up_to(2)
		.key(|state| state.0)
		.assume_sound()
		.check()
		.unwrap();
	assert_eq!(reduced.stats.distinct, 4);
	let threaded = history(Model)
		.up_to(2)
		.key(|state| state.0)
		.assume_sound()
		.threads(3)
		.check()
		.unwrap();
	assert_eq!(threaded.stats, reduced.stats);
	let audited = history(Model).up_to(2).key(|state| state.0).audit().check().unwrap();
	assert_eq!(audited.stats, exact.stats);
	let merges = history(Model)
		.up_to(2)
		.key(|state| state.0)
		.audit_merges()
		.check()
		.unwrap();
	assert_eq!(merges.stats, reduced.stats);
}

#[test]
fn history_key_does_not_leak_offers_from_a_merged_child() {
	#[derive(Clone, Debug, PartialEq, Eq)]
	enum Event {
		A,
		B,
		C,
		X,
	}
	struct Model;
	struct State(u8);
	impl History for Model {
		type Event = Event;
		type State = State;
		fn init(&self, _: &mut Rules) -> State {
			State(0)
		}
		fn events(&self, _: &[Event], state: &State, out: &mut Vec<Event>) {
			match state.0 {
				0 => out.extend([Event::A, Event::B, Event::C]),
				1 => out.push(Event::X),
				_ => {}
			}
		}
		fn step(&self, state: State, event: &Event, cx: HistoryStep<'_, State>) -> crate::Transition {
			let next = match (state.0, event) {
				(0, Event::A | Event::B) => 1,
				(0, Event::C) => 2,
				(1, Event::X) => 3,
				_ => return cx.refuse(),
			};
			cx.accept(State(next))
		}
		fn quiet(&self, state: &State) -> Result<(), &'static str> {
			(state.0 != 2).then_some(()).ok_or("Deadlock")
		}
	}

	let Err(crate::Error::Violation(violation)) = history(Model).up_to(2).key(|state| state.0).assume_sound().check()
	else {
		panic!("merged offers hid the quiet violation")
	};
	assert_eq!(violation.trace(), &[Event::C]);
	let Err(crate::Error::Violation(violation)) = history(Model).up_to(2).key(|state| state.0).audit_merges().check()
	else {
		panic!("merged offers hid the quiet violation")
	};
	assert_eq!(violation.trace(), &[Event::C]);
}

#[test]
fn history_key_audit_rejects_different_immediate_behavior() {
	#[derive(Clone, Debug, PartialEq, Eq)]
	enum Event {
		A,
		B,
	}
	struct Model;
	struct State(u8);
	impl History for Model {
		type Event = Event;
		type State = State;
		fn init(&self, _: &mut Rules) -> State {
			State(0)
		}
		fn events(&self, _: &[Event], state: &State, out: &mut Vec<Event>) {
			if state.0 == 0 {
				out.extend([Event::A, Event::B]);
			}
		}
		fn step(&self, state: State, event: &Event, cx: HistoryStep<'_, State>) -> crate::Transition {
			match (state.0, event) {
				(0, Event::A) => cx.accept(State(1)),
				(0, Event::B) => cx.accept(State(2)),
				_ => cx.refuse(),
			}
		}
		fn quiet(&self, _: &State) -> Result<(), &'static str> {
			Ok(())
		}
	}

	let result = std::panic::catch_unwind(|| {
		let _ = history(Model).up_to(2).key(|_: &State| 0u8).audit_merges().check();
	});
	assert!(result.is_err());
}

#[test]
fn history_key_audit_rejects_different_goal_answers() {
	#[derive(Clone, Debug, PartialEq, Eq)]
	enum Event {
		A,
		B,
	}
	struct Model;
	struct State(u8);
	impl History for Model {
		type Event = Event;
		type State = State;
		fn init(&self, _: &mut Rules) -> State {
			State(0)
		}
		fn events(&self, _: &[Event], state: &State, out: &mut Vec<Event>) {
			if state.0 == 0 {
				out.extend([Event::A, Event::B]);
			}
		}
		fn step(&self, state: State, event: &Event, cx: HistoryStep<'_, State>) -> crate::Transition {
			match (state.0, event) {
				(0, Event::A) => cx.accept(State(1)),
				(0, Event::B) => cx.accept(State(2)),
				_ => cx.refuse(),
			}
		}
		fn quiet(&self, _: &State) -> Result<(), &'static str> {
			Ok(())
		}
	}

	let result = std::panic::catch_unwind(|| {
		let _ = history(Model)
			.up_to(2)
			.cover("one", |_, state| state.0 == 1)
			.key(|_: &State| 0u8)
			.audit()
			.check();
	});
	assert!(result.is_err());
}

#[test]
fn history_full_audit_find_finishes_the_bound() {
	#[derive(Clone, Debug, PartialEq, Eq)]
	struct Event;
	struct Model;
	struct State(u8);
	impl History for Model {
		type Event = Event;
		type State = State;
		fn init(&self, _: &mut Rules) -> State {
			State(0)
		}
		fn events(&self, _: &[Event], state: &State, out: &mut Vec<Event>) {
			if state.0 == 0 {
				out.push(Event);
			} else {
				panic!("full audit reached the later state");
			}
		}
		fn step(&self, state: State, _: &Event, cx: HistoryStep<'_, State>) -> crate::Transition {
			cx.accept(State(state.0 + 1))
		}
	}

	let result = std::panic::catch_unwind(|| {
		let _ = history(Model).up_to(2).key(|state| state.0).audit().find(|_, _| true);
	});
	assert!(result.is_err());
}

#[test]
fn history_key_audited_find_keeps_progress_witness() {
	use std::ops::ControlFlow;

	#[derive(Clone, Debug, PartialEq, Eq)]
	struct Event;
	struct Model;
	struct State(u8);
	impl History for Model {
		type Event = Event;
		type State = State;
		fn init(&self, _: &mut Rules) -> State {
			State(0)
		}
		fn events(&self, _: &[Event], _: &State, out: &mut Vec<Event>) {
			out.push(Event);
		}
		fn step(&self, state: State, _: &Event, cx: HistoryStep<'_, State>) -> crate::Transition {
			cx.accept(State(state.0.saturating_add(1)))
		}
	}

	let mut calls = 0;
	let found = history(Model)
		.up_to(20)
		.key(|state| state.0)
		.audit()
		.on_progress(|_| {
			calls += 1;
			if calls == 2 {
				ControlFlow::Break(())
			} else {
				ControlFlow::Continue(())
			}
		})
		.find(|_, state| state.0 == 1);
	assert_eq!(found, Ok(Some(vec![Event])));
}

#[test]
fn history_key_duplicate_at_history_cap_is_not_exceeded() {
	#[derive(Clone, Debug, PartialEq, Eq)]
	enum Event {
		A,
		B,
	}
	struct Model;
	struct State(u8);
	impl History for Model {
		type Event = Event;
		type State = State;
		fn init(&self, _: &mut Rules) -> State {
			State(0)
		}
		fn events(&self, _: &[Event], state: &State, out: &mut Vec<Event>) {
			if state.0 == 0 {
				out.extend([Event::A, Event::B]);
			}
		}
		fn step(&self, state: State, event: &Event, cx: HistoryStep<'_, State>) -> crate::Transition {
			match (state.0, event) {
				(0, Event::A | Event::B) => cx.accept(State(1)),
				_ => cx.refuse(),
			}
		}
		fn quiet(&self, _: &State) -> Result<(), &'static str> {
			Ok(())
		}
	}

	let report = history(Model)
		.up_to(1)
		.key(|_: &State| 0u8)
		.assume_sound()
		.max_histories(1)
		.check()
		.unwrap();
	assert_eq!(report.stats.distinct, 1);
}

#[test]
fn history_key_max_depth_keeps_cycle_evidence() {
	#[derive(Clone, Debug, PartialEq, Eq)]
	struct Event;
	struct Model;
	struct State;
	impl History for Model {
		type Event = Event;
		type State = State;
		fn init(&self, _: &mut Rules) -> State {
			State
		}
		fn events(&self, _: &[Event], _: &State, out: &mut Vec<Event>) {
			out.push(Event);
		}
		fn step(&self, _: State, _: &Event, cx: HistoryStep<'_, State>) -> crate::Transition {
			cx.accept(State)
		}
		fn quiet(&self, _: &State) -> Result<(), &'static str> {
			Ok(())
		}
	}

	let Err(crate::Error::Exceeded(exceeded)) = history(Model).max_depth(2).key(|_: &State| 0u8).assume_sound().check()
	else {
		panic!("cycle should exceed max depth")
	};
	assert_eq!(exceeded.bound, crate::Bound::Depth(2));
}

#[test]
fn history_full_audit_compares_keys_across_max_depths() {
	#[derive(Clone, Debug, PartialEq, Eq)]
	enum Event {
		A,
		B,
	}
	struct Model;
	struct State(u8);
	impl History for Model {
		type Event = Event;
		type State = State;
		fn init(&self, _: &mut Rules) -> State {
			State(0)
		}
		fn events(&self, _: &[Event], state: &State, out: &mut Vec<Event>) {
			match state.0 {
				0 => out.push(Event::A),
				1 => out.push(Event::B),
				_ => {}
			}
		}
		fn step(&self, state: State, event: &Event, cx: HistoryStep<'_, State>) -> crate::Transition {
			match (state.0, event) {
				(0, Event::A) => cx.accept(State(1)),
				(1, Event::B) => cx.accept(State(2)),
				_ => cx.refuse(),
			}
		}
		fn quiet(&self, _: &State) -> Result<(), &'static str> {
			Ok(())
		}
	}

	let result = std::panic::catch_unwind(|| {
		let _ = history(Model).max_depth(2).key(|_: &State| 0u8).audit().check();
	});
	assert!(result.is_err(), "full audit must compare equal keys across depths");
}

#[test]
fn history_key_audited_find_ignores_rules_in_merge_observation() {
	#[derive(Clone, Debug, PartialEq, Eq)]
	enum Event {
		A,
		B,
		C,
	}
	struct Model;
	struct State(u8);
	impl History for Model {
		type Event = Event;
		type State = State;
		fn init(&self, _: &mut Rules) -> State {
			State(0)
		}
		fn events(&self, _: &[Event], _: &State, out: &mut Vec<Event>) {
			out.extend([Event::A, Event::B, Event::C]);
		}
		fn step(&self, _state: State, event: &Event, cx: HistoryStep<'_, State>) -> crate::Transition {
			let next_value = match event {
				Event::A => 1,
				Event::B => 2,
				Event::C => 3,
			};
			let (_, mut commit) = cx.commit(State(next_value));
			if matches!(event, Event::C) {
				commit.require(false, "Step");
			}
			commit.done()
		}
		fn invariant(&self, state: &State) -> Result<(), &'static str> {
			assert_ne!(state.0, 3, "find merge observation checked an invariant");
			Ok(())
		}
	}

	let found = history(Model).up_to(2).key(|_: &State| 0u8).audit().find(|_, _| true);
	assert_eq!(found, Ok(Some(Vec::new())));
}

#[test]
fn history_key_audit_matches_random_non_clone_models() {
	use std::sync::Arc;

	struct Model {
		offers: [u8; 4],
		next: [[u8; 2]; 8],
		invariant: [bool; 4],
		step_rule: [[bool; 2]; 4],
		quiet: [bool; 4],
		goal: u8,
	}
	struct State {
		value: u8,
		_marker: Arc<()>,
	}
	impl Model {
		fn from_seed(mut seed: u32) -> Self {
			let random = |seed: &mut u32| {
				*seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
				*seed >> 16
			};
			let mut offers = [0; 4];
			let mut next_class = [[0; 2]; 4];
			let mut invariant = [true; 4];
			let mut step_rule = [[true; 2]; 4];
			let mut quiet = [true; 4];
			for class in 0..4 {
				offers[class] = (random(&mut seed) as u8) & 3;
				invariant[class] = random(&mut seed) & 1 != 0;
				quiet[class] = random(&mut seed) & 1 != 0;
				for event in 0..2 {
					next_class[class][event] = (random(&mut seed) as u8) & 3;
					step_rule[class][event] = random(&mut seed) & 1 != 0;
				}
			}
			// Keep every generated model interesting while retaining a random majority of its behavior.
			offers[0] |= 1;
			invariant[1] = false;
			step_rule[0][0] = true;
			quiet[3] = false;

			let mut next = [[0; 2]; 8];
			for (value, row) in next.iter_mut().enumerate() {
				for event in 0..2 {
					let class = value % 4;
					let high = (random(&mut seed) as u8 & 1) * 4;
					row[event] = next_class[class][event] + high;
				}
			}
			Self {
				offers,
				next,
				invariant,
				step_rule,
				quiet,
				goal: (random(&mut seed) as u8) & 3,
			}
		}
	}
	impl History for Model {
		type Event = u8;
		type State = State;
		fn init(&self, _: &mut Rules) -> State {
			State {
				value: 0,
				_marker: Arc::new(()),
			}
		}
		fn events(&self, _: &[u8], state: &State, out: &mut Vec<u8>) {
			let class = state.value as usize & 3;
			for event in 0..2 {
				if self.offers[class] & (1 << event) != 0 {
					out.push(event);
				}
			}
		}
		fn step(&self, state: State, event: &u8, cx: HistoryStep<'_, State>) -> crate::Transition {
			let class = state.value as usize & 3;
			if *event > 1 || self.offers[class] & (1 << event) == 0 {
				return cx.refuse();
			}
			let (next, mut commit) = cx.commit(State {
				value: self.next[state.value as usize][*event as usize],
				_marker: state._marker,
			});
			commit.require(self.step_rule[class][*event as usize], "Step");
			commit.require(next.value < 8, "State");
			commit.done()
		}
		fn invariant(&self, state: &State) -> Result<(), &'static str> {
			self.invariant[state.value as usize & 3]
				.then_some(())
				.ok_or("Invariant")
		}
		fn quiet(&self, state: &State) -> Result<(), &'static str> {
			self.quiet[state.value as usize & 3].then_some(()).ok_or("Quiet")
		}
	}

	#[derive(Debug, PartialEq, Eq)]
	enum Signature {
		Complete,
		Violation(Vec<u8>),
		Exceeded(crate::Bound, Vec<u8>),
	}
	fn signature(result: &Result<crate::Report<Vec<u8>>, crate::Error<Vec<u8>>>) -> Signature {
		match result {
			Ok(_) => Signature::Complete,
			Err(error) => error
				.violation()
				.map(|violation| Signature::Violation(violation.trace().to_vec()))
				.or_else(|| {
					error
						.exceeded()
						.map(|exceeded| Signature::Exceeded(exceeded.bound, exceeded.trace.clone()))
				})
				.expect("history errors have a violation or bound"),
		}
	}

	// List reachable classes directly from the transition table. Find ignores rules,
	// and a shortest path through four classes takes at most three events.
	fn capped(model: &Model, cap: usize) -> Result<Option<Vec<u8>>, Vec<u8>> {
		let mut queue = std::collections::VecDeque::from([(0u8, Vec::new())]);
		let mut seen = BTreeSet::new();
		while let Some((value, path)) = queue.pop_front() {
			let class = value & 3;
			if !seen.insert(class) {
				continue;
			}
			if seen.len() > cap {
				return Err(path);
			}
			if class == model.goal {
				return Ok(Some(path));
			}
			for event in 0..2 {
				if model.offers[class as usize] & (1 << event) != 0 {
					let mut child = path.clone();
					child.push(event);
					queue.push_back((model.next[value as usize][event as usize], child));
				}
			}
		}
		Ok(None)
	}

	let key = |state: &State| state.value & 3;
	let goal = |model: &Model, state: &State| key(state) == model.goal;
	let mut cap_exceeded = 0;
	let mut violations = 0;
	let mut witnesses = 0;
	let mut depth_exceeded = 0;
	for seed in 0..if cfg!(miri) { 4 } else { 128 } {
		let exact = history(Model::from_seed(seed)).up_to(4).check();
		let reduced = history(Model::from_seed(seed))
			.up_to(4)
			.key(|state| state.value & 3)
			.assume_sound()
			.check();
		let audited = history(Model::from_seed(seed))
			.up_to(4)
			.key(|state| state.value & 3)
			.audit()
			.check();
		let merges = history(Model::from_seed(seed))
			.up_to(4)
			.key(|state| state.value & 3)
			.audit_merges()
			.check();
		assert_eq!(signature(&reduced), signature(&exact), "reduced seed {seed}");
		assert_eq!(signature(&audited), signature(&exact), "audited seed {seed}");
		assert_eq!(signature(&merges), signature(&exact), "merge seed {seed}");
		if matches!(signature(&exact), Signature::Violation(_)) {
			violations += 1;
		}

		let exact_depth = history(Model::from_seed(seed)).max_depth(4).check();
		let reduced_depth = history(Model::from_seed(seed))
			.max_depth(4)
			.key(|state| state.value & 3)
			.assume_sound()
			.check();
		assert_eq!(signature(&reduced_depth), signature(&exact_depth), "depth seed {seed}");
		let depth = || history(Model::from_seed(seed)).max_depth(4).key(key);
		assert_eq!(depth().audit().check(), exact_depth, "full depth seed {seed}");
		assert_eq!(
			signature(&depth().audit_merges().check()),
			signature(&exact_depth),
			"merge depth seed {seed}"
		);
		if matches!(signature(&exact_depth), Signature::Exceeded(crate::Bound::Depth(4), _)) {
			depth_exceeded += 1;
		}

		let exact_find = history(Model::from_seed(seed))
			.up_to(4)
			.find(|model, state| state.value & 3 == model.goal);
		let reduced_find = history(Model::from_seed(seed))
			.up_to(4)
			.key(|state| state.value & 3)
			.assume_sound()
			.find(|model, state| state.value & 3 == model.goal);
		assert_eq!(reduced_find, exact_find, "find seed {seed}");
		let parallel = || on(history(Model::from_seed(seed)).up_to(4), 2).key(key);
		assert_eq!(parallel().audit().find(goal), exact_find, "parallel find seed {seed}");
		let exact_cover = history(Model::from_seed(seed)).up_to(4).cover("goal", goal).check();
		assert_eq!(
			parallel().audit().cover("goal", goal).check(),
			exact_cover,
			"parallel cover seed {seed}"
		);
		for cap in 1..=4 {
			let expected = capped(&Model::from_seed(seed), cap);
			cap_exceeded += usize::from(expected.is_err());
			let bounded = || parallel().max_histories(cap);
			for result in [bounded().assume_sound().find(goal), bounded().audit_merges().find(goal)] {
				let actual = result.map_err(|err| {
					assert_eq!(err.bound, Bound::Histories(cap));
					assert_eq!(err.stats.distinct, cap);
					err.trace
				});
				assert_eq!(actual, expected, "cap {cap}, seed {seed}");
			}
		}
		if matches!(&exact_find, Ok(Some(path)) if !path.is_empty()) {
			witnesses += 1;
		}
	}
	assert!(
		cfg!(miri) || cap_exceeded > 0,
		"random differential never exercised max_histories"
	);
	assert!(
		cfg!(miri) || violations > 0,
		"random differential never found a broken rule"
	);
	assert!(
		cfg!(miri) || witnesses > 0,
		"random differential never found a non-empty witness"
	);
	assert!(
		cfg!(miri) || depth_exceeded > 0,
		"random differential never exercised max_depth"
	);
}

#[test]
fn history_key_collapses_task_poll_cancel_orders() {
	use std::future::poll_fn;
	use std::task::Poll;

	use crate::{TaskId, TaskState, TaskStep, Tasks};

	struct Model;
	struct State {
		tasks: Tasks<'static>,
		ids: [TaskId; 2],
	}
	impl History for Model {
		type Event = TaskStep;
		type State = State;
		fn init(&self, _: &mut Rules) -> State {
			let mut tasks = Tasks::new();
			let first = tasks.spawn(poll_fn(|_| Poll::<()>::Pending));
			let second = tasks.spawn(poll_fn(|_| Poll::<()>::Pending));
			State {
				tasks,
				ids: [first.id(), second.id()],
			}
		}
		fn events(&self, _history: &[TaskStep], state: &State, out: &mut Vec<TaskStep>) {
			state.tasks.offer_with_cancels(2, out);
		}
		fn step(&self, mut state: State, event: &TaskStep, cx: HistoryStep<'_, State>) -> crate::Transition {
			if state.tasks.apply(*event).is_err() {
				return cx.refuse();
			}
			cx.accept(state)
		}
		fn quiet(&self, state: &State) -> Result<(), &'static str> {
			state.tasks.is_settled().then_some(()).ok_or("Unsettled")
		}
	}

	let exact = history(Model).up_to(4).check().unwrap();
	let reduced = history(Model)
		.up_to(4)
		.key(|state| {
			[
				state.tasks.state(state.ids[0]).unwrap_or(TaskState::Cancelled),
				state.tasks.state(state.ids[1]).unwrap_or(TaskState::Cancelled),
			]
		})
		.assume_sound()
		.check()
		.unwrap();
	assert!(reduced.stats.distinct < exact.stats.distinct);
}

/// `threads(1)` admits each key after the history's evaluation, and one thread alone admits it within.
#[test]
fn history_key_admission_matches_one_worker() {
	/// A random graph of 32 states, where `salt` decides each step.
	struct Random {
		salt: u64,
	}
	impl Random {
		fn roll(&self, state: u8, event: u8) -> u64 {
			let mixed =
				(self.salt << 16 | u64::from(state) << 8 | u64::from(event)).wrapping_mul(0x9e37_79b9_7f4a_7c15);
			(mixed ^ mixed >> 29).wrapping_mul(0xbf58_476d_1ce4_e5b9) >> 40
		}
	}
	impl History for Random {
		type Event = u8;
		type State = u8;
		fn init(&self, _: &mut Rules) -> u8 {
			0
		}
		fn events(&self, _: &[u8], _: &u8, out: &mut Vec<u8>) {
			out.extend([0, 1, 2]);
		}
		fn step(&self, state: u8, event: &u8, cx: HistoryStep<'_, u8>) -> crate::Transition {
			let roll = self.roll(state, *event);
			if roll.is_multiple_of(4) {
				cx.refuse()
			} else {
				cx.accept((roll >> 8) as u8 % 32)
			}
		}
		fn invariant(&self, state: &u8) -> Result<(), &'static str> {
			(self.roll(*state, 3) % 64 != 0).then_some(()).ok_or("Rule")
		}
		fn quiet(&self, state: &u8) -> Result<(), &'static str> {
			(self.roll(*state, 4) % 4 != 0).then_some(()).ok_or("Quiet")
		}
	}
	let (mut passed, mut broken, mut exceeded) = (0, 0, 0);
	for salt in 0..if cfg!(miri) { 2 } else { 200 } {
		for histories in [None, Some(3), Some(12)] {
			for complete in [false, true] {
				let search = || {
					let search = history(Random { salt }).key(|state| *state / 2).assume_sound();
					let search = if complete { search.max_depth(5) } else { search.up_to(5) };
					match histories {
						Some(n) => search.max_histories(n),
						None => search,
					}
				};
				let alone = search().check();
				assert_eq!(alone, search().threads(1).check(), "{salt} {histories:?} {complete}");
				match alone {
					Ok(_) => passed += 1,
					Err(Error::Exceeded(_)) => exceeded += 1,
					Err(_) => broken += 1,
				}
				let goal = |model: &Random, state: &u8| model.roll(*state, 5) % 16 == 0;
				assert_eq!(search().find(goal), search().threads(1).find(goal));
				assert_eq!(search().find_quiet(goal), search().threads(1).find_quiet(goal));
			}
		}
	}
	assert!(
		cfg!(miri) || passed > 50 && broken > 50 && exceeded > 50,
		"{passed} {broken} {exceeded}"
	);
}

#[test]
fn history_key_parallel_workers_match_serial() {
	use std::sync::Arc;

	struct Model;
	struct State {
		depth: u8,
		bits: u8,
		_marker: Arc<()>,
	}
	impl History for Model {
		type Event = u8;
		type State = State;
		fn init(&self, _: &mut Rules) -> State {
			State {
				depth: 0,
				bits: 0,
				_marker: Arc::new(()),
			}
		}
		fn events(&self, _: &[u8], state: &State, out: &mut Vec<u8>) {
			if state.depth == 0 {
				out.extend(0..8);
			} else if state.depth < 4 {
				out.extend([0, 1]);
			}
		}
		fn step(&self, state: State, event: &u8, cx: HistoryStep<'_, State>) -> crate::Transition {
			cx.accept(State {
				depth: state.depth + 1,
				bits: state.bits << 1 | *event,
				_marker: state._marker,
			})
		}
		fn quiet(&self, state: &State) -> Result<(), &'static str> {
			(state.depth == 4).then_some(()).ok_or("Deadlock")
		}
	}

	fn key(state: &State) -> (u8, u8) {
		if state.depth < 2 {
			(state.depth, state.bits)
		} else {
			(state.depth, 0)
		}
	}
	let serial = history(Model).up_to(4).key(key).assume_sound().check();
	let parallel = history(Model).up_to(4).key(key).assume_sound().threads(3).check();
	assert_eq!(parallel, serial);
	let serial_merges = history(Model).up_to(4).key(key).audit_merges().check();
	let parallel_merges = history(Model).up_to(4).key(key).audit_merges().threads(3).check();
	assert_eq!(parallel_merges, serial_merges);
	let serial_cap = history(Model).up_to(4).max_histories(5).key(key).assume_sound().check();
	let parallel_cap = history(Model)
		.up_to(4)
		.max_histories(5)
		.key(key)
		.assume_sound()
		.threads(3)
		.check();
	assert_eq!(parallel_cap, serial_cap);
}

#[test]
fn unaudited_keying_does_not_replay_steps_for_projection() {
	use std::sync::Arc;

	struct Model {
		steps: Arc<AtomicUsize>,
	}
	struct State {
		path: Vec<u8>,
		_marker: Arc<()>,
	}
	impl History for Model {
		type Event = u8;
		type State = State;

		fn init(&self, _: &mut Rules) -> State {
			State {
				path: Vec::new(),
				_marker: Arc::new(()),
			}
		}

		fn events(&self, _: &[u8], state: &State, out: &mut Vec<u8>) {
			if state.path.len() < 3 {
				out.extend([0, 1]);
			}
		}

		fn step(&self, mut state: State, event: &u8, cx: HistoryStep<'_, State>) -> crate::Transition {
			self.steps.fetch_add(1, Ordering::Relaxed);
			state.path.push(*event);
			cx.accept(state)
		}

		fn quiet(&self, state: &State) -> Result<(), &'static str> {
			(state.path.len() == 3).then_some(()).ok_or("Deadlock")
		}
	}

	fn run(keyed: bool, threads: usize) -> (Stats, usize) {
		let steps = Arc::new(AtomicUsize::new(0));
		let model = Model { steps: steps.clone() };
		let report = if keyed {
			let search = history(model).up_to(3).key(|state| state.path.clone()).assume_sound();
			if threads == 1 {
				search.check()
			} else {
				search.threads(threads).check()
			}
		} else {
			let search = history(model).up_to(3);
			if threads == 1 {
				search.check()
			} else {
				search.threads(threads).check()
			}
		};
		(report.unwrap().stats, steps.load(Ordering::Relaxed))
	}

	assert_eq!(run(true, 1), run(false, 1));
	assert_eq!(run(true, 3), run(false, 3));
}

#[test]
fn keyed_audit_key_equality_checks_are_bounded_by_sampling() {
	use std::hash::{Hash, Hasher};
	use std::sync::Arc;

	const LENGTH: usize = if cfg!(miri) { 64 } else { 4096 };

	#[derive(Clone)]
	struct Key {
		value: usize,
		equalities: Arc<AtomicUsize>,
	}
	impl PartialEq for Key {
		fn eq(&self, other: &Self) -> bool {
			self.equalities.fetch_add(1, Ordering::Relaxed);
			self.value == other.value
		}
	}
	impl Eq for Key {}
	impl Hash for Key {
		fn hash<H: Hasher>(&self, hasher: &mut H) {
			self.value.hash(hasher);
		}
	}

	struct Model {
		equalities: Arc<AtomicUsize>,
	}
	struct State {
		value: usize,
		equalities: Arc<AtomicUsize>,
	}
	impl History for Model {
		type Event = ();
		type State = State;

		fn init(&self, _: &mut Rules) -> State {
			State {
				value: 0,
				equalities: self.equalities.clone(),
			}
		}

		fn events(&self, _: &[()], state: &State, out: &mut Vec<()>) {
			if state.value < LENGTH {
				out.push(());
			}
		}

		fn step(&self, state: State, _: &(), cx: HistoryStep<'_, State>) -> crate::Transition {
			cx.accept(State {
				value: state.value + 1,
				equalities: state.equalities,
			})
		}
	}

	let equalities = Arc::new(AtomicUsize::new(0));
	let report = history(Model {
		equalities: equalities.clone(),
	})
	.up_to(LENGTH)
	.key(|state| Key {
		value: state.value,
		equalities: state.equalities.clone(),
	})
	.audit()
	.check();
	assert!(report.is_ok());
	assert!(equalities.load(Ordering::Relaxed) < LENGTH * 600);
}

#[test]
fn keyed_leaf_goal_audits_run_at_up_to_bound() {
	struct Model;
	struct State(u8);
	impl History for Model {
		type Event = u8;
		type State = State;

		fn init(&self, _: &mut Rules) -> State {
			State(0)
		}

		fn events(&self, _: &[u8], state: &State, out: &mut Vec<u8>) {
			if state.0 == 0 {
				out.extend([0, 1]);
			}
		}

		fn step(&self, state: State, event: &u8, cx: HistoryStep<'_, State>) -> crate::Transition {
			match (state.0, *event) {
				(0, 0) => cx.accept(State(1)),
				(0, 1) => cx.accept(State(2)),
				_ => cx.refuse(),
			}
		}

		fn quiet(&self, _: &State) -> Result<(), &'static str> {
			Ok(())
		}
	}

	for audit in [HistoryAudit::Full, HistoryAudit::Merges] {
		let result = catch_unwind(AssertUnwindSafe(|| {
			let search = history(Model)
				.up_to(1)
				.cover("one", |_, state| state.0 == 1)
				.key(|state: &State| (state.0 != 0) as u8);
			match audit {
				HistoryAudit::Full => search.audit().check(),
				HistoryAudit::Merges => search.audit_merges().check(),
				HistoryAudit::Off => unreachable!(),
			}
		}));
		assert!(result.is_err(), "leaf goal mismatch escaped {audit:?}");
	}
}

/// A callback of [`Asked`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Call {
	Step,
	Invariant,
	Events,
	Quiet,
	Goal,
}

/// Histories of the events `script` offers, logging each callback, which `script` may make fail.
struct Asked<F> {
	script: F,
	calls: Mutex<BTreeMap<(Call, Vec<u8>), usize>>,
	inits: AtomicUsize,
}

/// What a callback of [`Asked`] does.
#[derive(Clone, Debug)]
enum Does {
	/// Offer these, refuse nothing, keep every rule, and reach no goal.
	Offer(&'static [u8]),
	Refuse,
	/// Break a rule, or reach the goal.
	Yes,
	Panic,
}

impl<F: Fn(Call, &[u8]) -> Does> Asked<F> {
	fn new(script: F) -> Self {
		Self {
			script,
			calls: Mutex::default(),
			inits: AtomicUsize::new(0),
		}
	}

	fn ask(&self, call: Call, path: &[u8]) -> Does {
		*self.calls.lock().unwrap().entry((call, path.to_vec())).or_default() += 1;
		let does = (self.script)(call, path);
		if let Does::Panic = does {
			panic!("{call:?} fails");
		}
		does
	}

	fn rule(&self, call: Call, path: &[u8], rule: &'static str) -> Result<(), &'static str> {
		match self.ask(call, path) {
			Does::Yes => Err(rule),
			_ => Ok(()),
		}
	}

	fn goal(&self, path: &[u8]) -> bool {
		matches!(self.ask(Call::Goal, path), Does::Yes)
	}

	/// How often `call` was made of each history, emptying the log.
	fn take(&self) -> BTreeMap<(Call, Vec<u8>), usize> {
		self.inits.store(0, Ordering::Relaxed);
		std::mem::take(&mut self.calls.lock().unwrap())
	}
}

impl<F: Fn(Call, &[u8]) -> Does> History for &Asked<F> {
	type Event = u8;
	type State = Vec<u8>;

	fn init(&self, _: &mut Rules) -> Vec<u8> {
		self.inits.fetch_add(1, Ordering::Relaxed);
		Vec::new()
	}

	fn events(&self, path: &[u8], state: &Vec<u8>, out: &mut Vec<u8>) {
		assert_eq!(path, state);
		if let Does::Offer(offers) = self.ask(Call::Events, path) {
			out.extend(offers);
		}
	}

	fn step(&self, mut state: Vec<u8>, event: &u8, cx: HistoryStep<'_, Vec<u8>>) -> crate::Transition {
		state.push(*event);
		let does = self.ask(Call::Step, &state);
		if let Does::Refuse = does {
			return cx.refuse();
		}
		let (_, mut commit) = cx.commit(state);
		commit.require(!matches!(does, Does::Yes), "Step");
		commit.done()
	}

	fn invariant(&self, state: &Vec<u8>) -> Result<(), &'static str> {
		self.rule(Call::Invariant, state, "Invariant")
	}

	fn quiet(&self, state: &Vec<u8>) -> Result<(), &'static str> {
		self.rule(Call::Quiet, state, "Quiet")
	}
}

/// What a search returns, with its diagnostic, as that leaves some counts out, or the message it
/// panics with.
fn said<T: fmt::Debug>(search: impl FnOnce() -> T) -> Result<(String, T), String> {
	catch_unwind(AssertUnwindSafe(search))
		.map(|result| (format!("{result:?}"), result))
		.map_err(|payload| payload.downcast_ref::<String>().expect("a labelled message").clone())
}

/// Random trees whose every callback may refuse, break a rule, reach a goal, or panic: a check, a
/// find, and a find of a terminal history, on up to four threads, say exactly what one thread does
/// settling each history on its turn, as a watched search does.
fn threads_settling_early_match_settling_in_turn(shard: usize) {
	let mut seen = BTreeMap::<String, usize>::new();
	// Eight full cycles through the four failure rates on each shard cover all outcomes (last at 117).
	let seeds = test_size(1_600, 128, 8);
	for seed in (0..seeds).skip(shard).step_by(SHARDS) {
		// From none failing to one in eight. Half fan out at once, so a level has later parents.
		let rarity = [u64::MAX, 60, 20, 8][(seed / SHARDS as u64 % 4) as usize];
		let model = Asked::new(move |call, path: &[u8]| {
			let roll = |salt: u8| common::draw(seed, path, salt + 8 * call as u8);
			let rarity = if call == Call::Quiet && rarity < u64::MAX {
				4
			} else {
				rarity
			};
			if call != Call::Goal && !path.is_empty() && roll(0).is_multiple_of(rarity) {
				return if roll(1).is_multiple_of(2) {
					Does::Panic
				} else {
					Does::Yes
				};
			}
			match call {
				Call::Step if roll(2).is_multiple_of(4) => Does::Refuse,
				Call::Goal if roll(0).is_multiple_of(rarity) => Does::Panic,
				Call::Goal if roll(1).is_multiple_of(5) => Does::Yes,
				Call::Events if path.is_empty() && seed.is_multiple_of(2) => Does::Offer(&[1, 0, 2]),
				Call::Events => {
					Does::Offer([&[][..], &[0], &[1, 1], &[2, 0], &[0, 0, 1], &[1, 0, 2]][(roll(3) % 6) as usize])
				}
				_ => Does::Offer(&[]),
			}
		});
		for depth in 0..=4 {
			for exact in [false, true] {
				let search = || {
					let search = history(&model);
					if exact {
						search.max_depth(depth)
					} else {
						search.up_to(depth)
					}
				};
				let covered = || {
					search()
						.cover("any", |model, path| model.goal(path))
						.cover("first", |_, path| path.len() == 2)
						.cover_quiet("end", |model, path| model.goal(path))
				};
				let context = || format!("seed {seed} depth {depth} max_depth {exact}");
				let watch = |_: &Progress<'_>| ControlFlow::Continue(());
				let want = (
					said(|| covered().on_progress(watch).check()),
					said(|| search().on_progress(watch).check()),
					said(|| search().on_progress(watch).find(|model, path| model.goal(path))),
					said(|| search().on_progress(watch).find_quiet(|model, path| model.goal(path))),
				);
				let one = (
					said(|| covered().check()),
					said(|| search().check()),
					said(|| search().find(|model, path| model.goal(path))),
					said(|| search().find_quiet(|model, path| model.goal(path))),
				);
				assert_eq!(one, want, "{}", context());
				for threads in 1..=4 {
					let mut many = covered().threads(threads);
					many.searches.spread = 1;
					let many = (
						said(|| many.check()),
						said(|| on(search(), threads).check()),
						said(|| on(search(), threads).find(|model, path| model.goal(path))),
						said(|| on(search(), threads).find_quiet(|model, path| model.goal(path))),
					);
					assert_eq!(many, want, "{} threads {threads}", context());
				}
				let (covered, checked, found, found_quiet) = want;
				for said in [
					covered.map(|(said, _)| said),
					checked.map(|(said, _)| said),
					found.map(|(said, _)| said),
					found_quiet.map(|(said, _)| said),
				] {
					let kind = match said {
						Ok(said) => said.split(['(', ')', ' ']).take(2).collect::<Vec<_>>().join(" "),
						Err(said) => said.rsplit(": ").next().unwrap().to_string(),
					};
					*seen.entry(kind).or_default() += 1;
				}
			}
		}
	}
	if !cfg!(miri) {
		for kind in [
			"Step fails",
			"Invariant fails",
			"Events fails",
			"Quiet fails",
			"Goal fails",
			"Ok Report",
			"Ok Some",
			"Ok None",
			"Err Step",
			"Err Invariant",
			"Err Quiet",
			"Err Depth",
			"Err uncovered",
		] {
			assert!(seen.get(kind).is_some_and(|&n| n >= 5), "{kind}: {seen:?}");
		}
	}
}

shards!(threads_settling_early_match_settling_in_turn);

/// Every history of up to `depth` events offering `offers`, in which nothing fails.
fn full(offers: &'static [u8], depth: usize) -> impl Fn(Call, &[u8]) -> Does {
	move |call, path| {
		Does::Offer(if call == Call::Events && path.len() < depth {
			offers
		} else {
			&[]
		})
	}
}

#[test]
fn a_chain_carries_its_state_past_repeated_offers() {
	let chain = Asked::new(full(&[7, 7], 9));
	assert_eq!(history(&chain).max_depth(9).check().unwrap().stats.distinct, 10);
	assert_eq!(chain.inits.load(Ordering::Relaxed), 1);
}

/// A caller may stop a search between evaluating a history and settling it, so its quiet rule is
/// asked only on its turn.
#[test]
fn a_watched_search_settles_each_history_on_its_turn() {
	let model = Asked::new(full(&[0, 1, 2, 3, 4, 5, 6, 7], 1));
	let quiet = |calls: &BTreeMap<(Call, Vec<u8>), usize>| calls.keys().filter(|(c, _)| *c == Call::Quiet).count();
	for threads in [1, 2] {
		let search = || on(history(&model).max_depth(2), threads);
		// The first, second and last children consume or rebuild the root, then each settles live.
		search().check().unwrap();
		assert_eq!(model.inits.load(Ordering::Relaxed), 8);
		assert_eq!(quiet(&model.take()), 8);

		let watched = search().on_progress(|_| ControlFlow::Continue(())).check();
		watched.unwrap();
		assert_eq!(model.inits.load(Ordering::Relaxed), 8 + 8);
		assert_eq!(quiet(&model.take()), 8);

		let stop = |progress: &Progress<'_>| {
			if progress.stats.depth == 1 {
				ControlFlow::Break(())
			} else {
				ControlFlow::Continue(())
			}
		};
		let stopped = search().on_progress(stop).check();
		assert!(matches!(stopped, Err(Error::Exceeded(e)) if e.bound == Bound::Stopped));
		let calls = model.take();
		assert!(calls.contains_key(&(Call::Events, vec![7])), "the level was evaluated");
		assert_eq!(quiet(&calls), 0, "{calls:?}");
		assert!(matches!(search().on_progress(stop).find_quiet(|_, _| true), Err(e) if e.bound == Bound::Stopped));
		assert_eq!(model.take().keys().filter(|(c, _)| *c == Call::Goal).count(), 0);
	}
}

#[test]
fn a_search_asks_only_what_the_bound_allows() {
	let model = Asked::new(full(&[0, 1], 9));
	let longest = |calls: &BTreeMap<(Call, Vec<u8>), usize>, call| {
		(calls.keys().filter(|(c, _)| *c == call).map(|(_, path)| path.len())).max()
	};
	for threads in [1, 2] {
		model.take();
		let exceeded = on(history(&model).max_depth(2), threads).check().unwrap_err();
		assert!(matches!(exceeded, Error::Exceeded(e) if e.bound == Bound::Depth(2) && e.trace == [0, 0, 0]));
		// One event past `max_depth` only shows that its parent goes on.
		let calls = model.take();
		assert_eq!(longest(&calls, Call::Step), Some(3));
		assert_eq!(longest(&calls, Call::Invariant), Some(2));
		assert_eq!(longest(&calls, Call::Events), Some(2));

		let search = history(&model).up_to(2).cover("goal", |model, path| model.goal(path));
		let mut search = search.threads(threads);
		search.searches.spread = 1;
		assert!(matches!(search.check(), Err(Error::Uncovered(_))));
		// The last histories are checked in full, but not asked what they offer.
		let calls = model.take();
		assert_eq!(longest(&calls, Call::Step), Some(2));
		assert_eq!(longest(&calls, Call::Invariant), Some(2));
		assert_eq!(longest(&calls, Call::Goal), Some(2));
		assert_eq!(longest(&calls, Call::Events), Some(1));
		assert!(
			calls.iter().all(|((call, _), &n)| *call == Call::Step || n == 1),
			"{calls:?}"
		);
	}
}

/// Where a rule breaks or a callback panics on a history, nothing runs on a longer one.
#[test]
fn a_shorter_failure_keeps_longer_histories_from_running() {
	for deep in [Call::Step, Call::Invariant, Call::Events] {
		for panics in [false, true] {
			for shallow in [None, Some(Does::Yes), Some(Does::Panic)] {
				let model = Asked::new(|call, path: &[u8]| match path {
					[0, 0] if call == deep && panics => Does::Panic,
					[0, 0] if call == deep && call != Call::Events => Does::Yes,
					[2] if call == Call::Invariant && shallow.is_some() => shallow.clone().unwrap(),
					_ => full(&[0, 1, 2], 3)(call, path),
				});
				for threads in [1, 2, 4] {
					let got = catch_unwind(AssertUnwindSafe(|| on(history(&model).max_depth(3), threads).check()));
					let longer = model.take().keys().any(|(_, path)| path.len() > 1);
					assert_eq!(longer, shallow.is_none(), "{deep:?} {shallow:?} threads {threads}");
					let failed = match &got {
						Ok(Ok(_)) => "passed".to_string(),
						Ok(Err(error)) => format!("broke {:?}", error.violation().unwrap().trace()),
						Err(payload) => payload.downcast_ref::<String>().unwrap().clone(),
					};
					let want = match (&shallow, deep) {
						(Some(Does::Panic), _) => "klaw: `invariant` panicked after events [2]: Invariant fails",
						(Some(_), _) => "broke [2]",
						(None, Call::Step) if panics => "klaw: `step` panicked on 0 after events [0]: Step fails",
						(None, Call::Invariant) if panics => {
							"klaw: `invariant` panicked after events [0, 0]: Invariant fails"
						}
						(None, _) if panics => "klaw: `events` panicked after events [0, 0]: Events fails",
						(None, Call::Events) => "passed",
						(None, _) => "broke [0, 0]",
					};
					assert_eq!(failed, want, "{deep:?} {shallow:?} threads {threads}");
				}
			}
		}
	}
}

/// Once `[0, 1]` breaks a rule, later parents only show whether they go on, so what `[1, 0]`
/// panicked with on another thread no longer counts, unless its step did.
#[test]
fn threads_hide_a_later_panic_behind_a_broken_rule() {
	for late in [Call::Step, Call::Invariant, Call::Events, Call::Goal] {
		let model = Asked::new(|call, path: &[u8]| match (call, path) {
			(Call::Invariant, [0, 1]) => Does::Yes,
			(call, [1, 0]) if call == late => Does::Panic,
			_ => full(&[0, 1], 3)(call, path),
		});
		let search = || (history(&model).max_depth(3)).cover("goal", |model, path| model.goal(path));
		let want = said(|| search().check());
		assert_eq!(want.is_err(), late == Call::Step, "{want:?}");
		for threads in [1, 2] {
			let mut search = search().threads(threads);
			search.searches.spread = 1;
			assert_eq!(said(|| search.check()), want, "{late:?} threads {threads}");
		}
	}
}

/// Two leaves, `[0, 2]` and `[1, 2]`, logging each quiet call. Dropping the state of `[1, 2]` panics
/// if `drops` says so.
struct TwoLeaves<'a> {
	quiet: &'a Mutex<Vec<Vec<u8>>>,
	drops: bool,
}

struct Leaf {
	path: Vec<u8>,
	drops: bool,
}

impl Drop for Leaf {
	fn drop(&mut self) {
		if self.drops && self.path == [1, 2] && !std::thread::panicking() {
			panic!("dropped the later leaf");
		}
	}
}

impl History for TwoLeaves<'_> {
	type Event = u8;
	type State = Leaf;

	fn init(&self, _: &mut Rules) -> Leaf {
		Leaf {
			path: Vec::new(),
			drops: self.drops,
		}
	}

	fn events(&self, path: &[u8], _: &Leaf, out: &mut Vec<u8>) {
		match path {
			[] => out.extend([0, 1]),
			[_] => out.push(2),
			_ => {}
		}
	}

	fn step(&self, mut state: Leaf, event: &u8, cx: HistoryStep<'_, Leaf>) -> crate::Transition {
		state.path.push(*event);
		cx.accept(state)
	}

	fn quiet(&self, state: &Leaf) -> Result<(), &'static str> {
		self.quiet.lock().unwrap().push(state.path.clone());
		Ok(())
	}
}

/// Settling a leaf early reports a panic in its state's drop where settling it in turn does, even if
/// the search ends before that leaf's turn.
#[test]
fn threads_settling_early_report_a_panicking_drop() {
	let quiet = Mutex::default();
	let search = || {
		let model = TwoLeaves {
			quiet: &quiet,
			drops: true,
		};
		history(model).max_depth(2)
	};
	for threads in [1, 2] {
		for watched in [false, true] {
			let mut search = on(search(), threads);
			if watched {
				search = search.on_progress(|_| ControlFlow::Continue(()));
			}
			let found = catch_unwind(AssertUnwindSafe(|| search.find_quiet(|_, _| true)));
			let payload = found.expect_err("the drop panics");
			assert_eq!(
				payload.downcast_ref::<&str>(),
				Some(&"dropped the later leaf"),
				"threads {threads} watched {watched}"
			);
		}
	}
}

/// The second goal panics on the later leaf, settled before the search records that the earlier one
/// reached it. The goals around it are still asked once of each leaf, and so is the quiet rule.
#[test]
fn threads_settling_early_ask_each_goal_once_past_a_stale_panic() {
	for threads in [1, 2] {
		for last in [false, true] {
			let quiet = Mutex::default();
			let asked = Mutex::new(BTreeMap::<(&str, Vec<u8>), usize>::new());
			let ask = |goal, leaf: &Leaf| *asked.lock().unwrap().entry((goal, leaf.path.clone())).or_default() += 1;
			let model = TwoLeaves {
				quiet: &quiet,
				drops: false,
			};
			let mut search = history(model)
				.max_depth(2)
				.cover_quiet("never", |_, leaf| {
					ask("never", leaf);
					false
				})
				.cover_quiet("stale", |_, leaf| {
					ask("stale", leaf);
					assert_eq!(leaf.path, [0, 2]);
					true
				});
			if last {
				search = search.cover_quiet("later", |_, leaf| {
					ask("later", leaf);
					leaf.path == [1, 2]
				});
			}
			let mut search = search.threads(threads);
			search.searches.spread = 1;
			let Err(Error::Uncovered(uncovered)) = search.check() else {
				panic!("`never` is not reached")
			};
			assert_eq!(uncovered.missing, ["never"]);
			assert_eq!(
				asked.into_inner().unwrap().into_values().collect::<Vec<_>>(),
				[1].repeat(if last { 6 } else { 4 })
			);
			let mut quiet = quiet.into_inner().unwrap();
			quiet.sort();
			assert_eq!(quiet, [[0, 2], [1, 2]]);
		}
	}
}

/// Two different histories reach 3, the first state outside a cap of three.
struct Diamond;

impl History for Diamond {
	type State = u8;
	type Event = u8;
	fn init(&self, _: &mut Rules) -> u8 {
		0
	}
	fn events(&self, _: &[u8], state: &u8, out: &mut Vec<u8>) {
		match state {
			0 => out.extend([1, 2]),
			1 | 2 => out.push(3),
			3 => out.push(4),
			_ => {}
		}
	}
	fn step(&self, _: u8, event: &u8, cx: HistoryStep<'_, u8>) -> crate::Transition {
		cx.accept(*event)
	}
	fn invariant(&self, state: &u8) -> Result<(), &'static str> {
		assert!(*state < 3, "past bound");
		Ok(())
	}
}

#[test]
fn history_key_cap_never_witnesses_an_unadmitted_key() {
	let exceeded = history(Diamond)
		.up_to(2)
		.max_histories(3)
		.key(|s| *s)
		.assume_sound()
		.find(|_, s| *s == 3)
		.unwrap_err();
	assert_eq!(exceeded.bound, Bound::Histories(3));
	assert_eq!(exceeded.trace, [1, 3]);
	assert_eq!(exceeded.stats.distinct, 3);
}

#[test]
fn history_key_cap_checks_membership_before_callbacks() {
	let result = history(Diamond)
		.max_depth(3)
		.max_histories(3)
		.key(|s| *s)
		.assume_sound()
		.check();
	assert_eq!(result.unwrap_err().exceeded().unwrap().trace, [1, 3]);
	let result = history(Diamond)
		.up_to(3)
		.max_histories(3)
		.key(|s| *s)
		.audit_merges()
		.find(|_, s| {
			assert!(*s < 3);
			false
		});
	assert_eq!(result.unwrap_err().trace, [1, 3]);
}

#[test]
fn threads_key_cap_masks_speculative_panics() {
	let search = || {
		on(history(Diamond).max_depth(3).max_histories(3), 2)
			.key(|s| *s)
			.assume_sound()
	};
	let err = search().check().unwrap_err();
	assert_eq!(err.exceeded().unwrap().trace, [1, 3]);
	let err = search()
		.find(|_, s| {
			assert!(*s < 3);
			false
		})
		.unwrap_err();
	assert_eq!(err.trace, [1, 3]);
}

#[test]
fn history_key_merge_probes_acceptance_only_at_max_depth() {
	let search = || {
		history(Diamond).max_depth(1).key(|s| {
			assert!(*s < 3);
			*s != 0
		})
	};
	for result in [search().audit_merges().check(), search().audit().check()] {
		let err = result.unwrap_err();
		assert_eq!(err.exceeded().unwrap().bound, Bound::Depth(1));
		assert_eq!(err.exceeded().unwrap().trace, [1, 3]);
	}
	let err = history(Diamond)
		.max_depth(1)
		.key(|s| *s != 0)
		.audit_merges()
		.find(|_, s| {
			assert!(*s < 3);
			false
		})
		.unwrap_err();
	assert_eq!(err.trace, [1, 3]);
}

#[test]
#[should_panic(expected = "`invariant` panicked after events [2, 3]")]
fn history_key_merge_invariant_names_child_path() {
	let _ = history(Diamond).max_depth(2).key(|s| *s != 0).audit_merges().check();
}

#[test]
fn history_key_prior_full_audit_is_valid() {
	history(Diamond).audit().key(|s| *s).up_to(1).check().unwrap();
}

#[test]
fn history_walk_quiet_deduplicates_refused_offers() {
	struct Duplicate<'a>(&'a AtomicUsize);
	impl History for Duplicate<'_> {
		type State = ();
		type Event = ();
		fn init(&self, _: &mut Rules) {}
		fn events(&self, _: &[()], _: &(), out: &mut Vec<()>) {
			out.extend([(), ()]);
		}
		fn step(&self, _: (), _: &(), cx: HistoryStep<'_, ()>) -> crate::Transition {
			self.0.fetch_add(1, Ordering::Relaxed);
			cx.refuse()
		}
		fn quiet(&self, _: &()) -> Result<(), &'static str> {
			Ok(())
		}
	}
	let calls = AtomicUsize::new(0);
	walk_history(Duplicate(&calls)).check_quiet().unwrap();
	assert_eq!(calls.load(Ordering::Relaxed), 1);
}

#[test]
fn history_key_lookahead_respects_the_history_cap() {
	// Both paths reach the same class, whose only successor needs another slot.
	let key = |s: &u8| match s {
		1 | 2 => 1,
		_ => *s,
	};
	let reduced = || history(Diamond).up_to(2).max_histories(2).key(key).audit_merges();
	let full = || history(Diamond).up_to(2).max_histories(3).key(key).audit();
	for result in [reduced().check(), full().check()] {
		let err = result.unwrap_err();
		assert_eq!(err.exceeded().unwrap().trace, [1, 3]);
	}
	let goal = |_: &Diamond, s: &u8| {
		assert!(*s < 3);
		false
	};
	for result in [reduced().find(goal), full().find(goal)] {
		assert_eq!(result.unwrap_err().trace, [1, 3]);
	}
}

#[test]
fn keyed_parallel_audit_and_find_keep_the_first_witness() {
	let model = Branches::default();
	// Odd siblings all refuse 8, even siblings all reach equivalent leaves.
	let key = |s: &Branch<'_>| (s.path.len(), s.path.first().map(|b| b % 2));
	let serial = || history(&model).up_to(2).key(key).audit();
	let workers = || on(history(&model).up_to(2), 3).key(key).audit();
	let full = history(&model).up_to(2).check().unwrap();
	assert_eq!(workers().check().unwrap(), full);
	let goal = |_: &&Branches, state: &Branch<'_>| state.path.len() == 2;
	assert_eq!(serial().find(goal), Ok(Some(vec![0, 8])));
	assert_eq!(workers().find(goal), serial().find(goal));
	assert_eq!(workers().find(|_, _| false), Ok(None));
}

#[test]
fn empty_offers_buffer_quiet_faults_in_parent_order() {
	struct Leaves<'a> {
		first: Fault,
		settled: &'a AtomicUsize,
	}

	impl History for Leaves<'_> {
		type Event = u8;
		type State = Vec<u8>;

		fn init(&self, _: &mut Rules) -> Vec<u8> {
			Vec::new()
		}

		fn events(&self, path: &[u8], _: &Vec<u8>, out: &mut Vec<u8>) {
			match path {
				[] => out.extend([0, 1]),
				[_] => out.push(2),
				_ => {}
			}
		}

		fn step(&self, mut state: Vec<u8>, event: &u8, cx: HistoryStep<'_, Vec<u8>>) -> crate::Transition {
			state.push(*event);
			cx.accept(state)
		}

		fn quiet(&self, state: &Vec<u8>) -> Result<(), &'static str> {
			self.settled.fetch_add(1, Ordering::Relaxed);
			match state.as_slice() {
				[0, 2] if self.first == Fault::Stuck => Err("First"),
				[0, 2] => panic!("first panic"),
				[1, 2] => panic!("later panic"),
				_ => unreachable!(),
			}
		}
	}

	for first in [Fault::Stuck, Fault::PanicQuiet] {
		let settled = AtomicUsize::new(0);
		let search = || {
			history(Leaves {
				first,
				settled: &settled,
			})
			.max_depth(2)
		};
		let one = ended(|| search().check().map(|r| r.stats));
		match (first, &one) {
			(Fault::Stuck, Ok(Err(error))) => {
				assert_eq!(error.rule(), Some("First"));
				assert_eq!(error.violation().unwrap().trace(), &[0, 2]);
			}
			(Fault::PanicQuiet, Err(message)) => assert!(message.contains("first panic"), "{message}"),
			_ => panic!("missed quiet fault"),
		}
		// Settled on its turn, the later leaf would never be asked.
		assert_eq!(settled.swap(0, Ordering::Relaxed), 2);
		assert_eq!(ended(|| on(search(), 2).check().map(|r| r.stats)), one);
		assert_eq!(settled.swap(0, Ordering::Relaxed), 2);
		let mut before_leaves = None;
		let watched = ended(|| {
			on(search(), 2)
				.on_progress(|p| {
					if p.stats.depth == 2 {
						before_leaves = Some(settled.load(Ordering::Relaxed));
					}
					ControlFlow::Continue(())
				})
				.check()
				.map(|r| r.stats)
		});
		assert_eq!(watched, one);
		assert_eq!(before_leaves, Some(0));
	}
}

#[test]
fn walk_matches_fresh_replay_after_each_attempt() {
	use common::{ALPHABET, NativeModel};

	for seed in 0..16 {
		let model = Tiny { seed };
		if judge(&model, &[]).unwrap().1.is_err() {
			continue;
		}
		for mut script in 0..ALPHABET.pow(3) {
			let mut walk = walk_history(NativeModel(Tiny { seed }));
			let mut prefix = Vec::new();
			for _ in 0..3 {
				let event = script % ALPHABET;
				script /= ALPHABET;
				let (before, _) = judge(&model, &prefix).unwrap();
				let mut candidate = prefix.clone();
				candidate.push(event);
				let expected = before
					.offers
					.contains(&event)
					.then(|| judge(&model, &candidate).ok())
					.flatten();
				let result = walk.step(event);
				match expected {
					None => assert!(result.err().unwrap().refusal().is_some()),
					Some((_, Err(rule))) => {
						let error = result.err().unwrap();
						assert_eq!(error.rule(), Some(rule));
						assert_eq!(error.violation().unwrap().trace(), &candidate);
					}
					Some((_, Ok(()))) => {
						result.unwrap();
						prefix = candidate;
					}
				}
				let (seen, _) = judge(&model, &prefix).unwrap();
				assert_eq!(walk.events(), prefix);
				assert_eq!(walk.state().class, seen.class);
				assert_eq!(walk.state().offers, seen.offers);
				let enabled = seen.offers.iter().find(|&&event| {
					let mut next = prefix.clone();
					next.push(event);
					judge(&model, &next).is_ok()
				});
				let quiet = walk.check_quiet();
				if let Some(event) = enabled {
					assert_eq!(quiet.unwrap_err().not_quiet().unwrap().event, *event);
				} else {
					assert_eq!(quiet.map_err(|e| e.rule().unwrap()), seen.quiet);
				}
			}
		}
	}
}

#[test]
fn walk_restores_the_prefix_after_a_panicking_step_or_invariant() {
	for fault in [Fault::PanicReplay, Fault::PanicInvariant, Fault::PanicAny] {
		let faults = [(&[0, 1][..], fault)];
		let mut walk = walk_history(common::NativeModel(Script {
			faults: &faults,
			..Script::default()
		}));
		walk.step(0).unwrap();
		let panic = catch_unwind(AssertUnwindSafe(|| {
			let _ = walk.step(1);
		}))
		.unwrap_err();
		if fault == Fault::PanicAny {
			assert_eq!(panic.downcast_ref::<Vec<u8>>().unwrap(), &[0, 1]);
		} else {
			let message = panic.downcast_ref::<String>().unwrap();
			assert!(
				message.ends_with(if fault == Fault::PanicReplay {
					": replay"
				} else {
					": invariant"
				}),
				"{message}"
			);
		}
		assert_eq!(walk.events(), [0]);
		assert_eq!(walk.state().history, [0]);
		assert_eq!(walk.step(0).unwrap().history, [0, 0]);
	}
}

#[test]
fn walk_restores_the_original_panic_even_if_rebuilding_fails() {
	let faults = [(&[0][..], Fault::FlickerReplay), (&[0, 1][..], Fault::PanicAny)];
	let mut walk = walk_history(common::NativeModel(Script {
		faults: &faults,
		..Script::default()
	}));
	walk.step(0).unwrap();
	let panic = catch_unwind(AssertUnwindSafe(|| {
		let _ = walk.step(1);
	}))
	.unwrap_err();
	assert_eq!(panic.downcast_ref::<Vec<u8>>().unwrap(), &[0, 1]);
	assert!(catch_unwind(AssertUnwindSafe(|| walk.state())).is_err());
}

/// Two different parents reach histories with the same key. The hidden bit survives
/// another step before it changes the last key.
struct Delayed;
impl History for Delayed {
	type State = u8;
	type Event = u8;

	fn init(&self, _: &mut Rules) -> u8 {
		0
	}

	fn events(&self, _: &[u8], state: &u8, out: &mut Vec<u8>) {
		match state {
			0 => out.extend([1, 2]),
			1 | 2 => out.push(3),
			3 | 4 => out.push(5),
			5 | 6 => out.push(7),
			_ => {}
		}
	}

	fn step(&self, state: u8, event: &u8, cx: HistoryStep<'_, u8>) -> crate::Transition {
		cx.accept(if state == 0 { *event } else { state + 2 })
	}

	fn quiet(&self, _: &u8) -> Result<(), &'static str> {
		Ok(())
	}
}

fn delayed(state: &u8) -> u8 {
	match state {
		4 | 6 => state - 1,
		_ => *state,
	}
}

#[test]
fn two_step_history_merge_preserves_both_paths() {
	let run = || history(Delayed).up_to(4).key(delayed).audit_merges();
	let serial = crate::tests::message(|| run().check());
	let parallel = crate::tests::message(|| on(run(), 2).check());
	assert_eq!(serial, parallel);
	assert!(
		serial.contains("[1, 3, 5, 7]") && serial.contains("[2, 3, 5, 7]"),
		"{serial}"
	);
}

#[test]
fn two_step_history_merge_at_the_cap() {
	// The hidden bit affects the goal on the grandchild even when keys agree.
	let search = || {
		history(Delayed)
			.max_depth(4)
			.max_histories(6)
			.key(|s| delayed(s).min(7))
			.audit_merges()
	};
	let goal = |_: &Delayed, s: &u8| *s == 8;
	let text = crate::tests::message(|| search().find(goal));
	assert!(text.contains("[1, 3, 5, 7]") && text.contains("[2, 3, 5, 7]"), "{text}");
}

#[test]
fn deferred_merges_precede_a_find_witness() {
	let run = || {
		history(Delayed)
			.up_to(4)
			.max_histories(100)
			.key(|s| delayed(s).min(7))
			.audit_merges()
	};
	let goal = |_: &Delayed, s: &u8| *s == 6 || *s == 7;
	for text in [
		crate::tests::message(|| {
			run()
				.on_progress(|p| {
					assert_eq!(p.levels.len(), p.stats.depth + 1);
					ControlFlow::Continue(())
				})
				.find(goal)
		}),
		crate::tests::message(|| on(run(), 2).find(goal)),
	] {
		assert!(text.contains("[1, 3, 5]") && text.contains("[2, 3, 5]"), "{text}");
	}
}

#[test]
fn deferred_merges_can_be_cancelled() {
	let run = || {
		history(Delayed)
			.up_to(4)
			.max_histories(100)
			.key(delayed)
			.audit_merges()
			.on_progress(|p| {
				if p.stats.depth == 4 {
					ControlFlow::Break(())
				} else {
					ControlFlow::Continue(())
				}
			})
	};
	for result in [run().check(), on(run(), 2).check()] {
		let error = result.unwrap_err();
		let stop = error.exceeded().unwrap();
		assert_eq!(stop.bound, Bound::Stopped);
		assert_eq!(stop.trace, [2, 3]);
	}
}

#[test]
fn history_key_cap_preserves_broken_step_and_invariant_on_merged_key() {
	#[derive(Clone, Copy)]
	enum FaultAt {
		StepRule { panic_key: bool },
		Invariant,
		StepRuleWithShorterQuiet,
	}

	struct Model {
		fault: FaultAt,
		same_depth_merge: bool,
	}

	impl History for Model {
		type State = (u8, bool);
		type Event = u8;

		fn init(&self, _: &mut Rules) -> (u8, bool) {
			(0, false)
		}

		fn events(&self, _: &[u8], &(state, _): &(u8, bool), out: &mut Vec<u8>) {
			match state {
				0 => out.extend([1, 2]),
				1 => out.push(3),
				2 if !matches!(self.fault, FaultAt::StepRuleWithShorterQuiet) => out.push(4),
				_ => {}
			}
		}

		fn step(&self, (state, _): (u8, bool), event: &u8, cx: HistoryStep<'_, (u8, bool)>) -> crate::Transition {
			if self.same_depth_merge {
				// Root (0) -> [1] (1), [2] (2); depth 2: [1, 3] admits (3, depth 2) filling cap=4,
				// then [2, 4] merges into (3, depth 2) at Visit::Capped and breaks the rule.
				return match (state, *event) {
					(0, 1) => cx.accept((1, false)),
					(0, 2) => cx.accept((2, false)),
					(1, 3) => cx.accept((3, false)),
					(2, 4) => {
						let broken_state = match self.fault {
							FaultAt::StepRule { panic_key } => (3, panic_key),
							FaultAt::Invariant => (3, true),
							FaultAt::StepRuleWithShorterQuiet => unreachable!(),
						};
						let (_, mut commit) = cx.commit(broken_state);
						if matches!(self.fault, FaultAt::StepRule { .. }) {
							commit.require(false, "CappedStep");
						}
						commit.done()
					}
					_ => cx.refuse(),
				};
			}
			// Cross-depth merge (`up_to(2)`): keys 0, 1, 2 fill cap=3 at depth 1;
			// depth 2 [1, 3] merges into key 1 at Visit::Capped and breaks the rule.
			match (state, *event) {
				(0, 1) => cx.accept((1, false)),
				(0, 2) => cx.accept((2, false)),
				(1, 3) => {
					let broken_state = match self.fault {
						FaultAt::StepRule { panic_key } => (1, panic_key),
						FaultAt::Invariant => (1, true),
						FaultAt::StepRuleWithShorterQuiet => (1, false),
					};
					let (_, mut commit) = cx.commit(broken_state);
					if matches!(self.fault, FaultAt::StepRule { .. } | FaultAt::StepRuleWithShorterQuiet) {
						commit.require(false, "CappedStep");
					}
					commit.done()
				}
				(2, 4) => cx.accept((2, false)),
				_ => cx.refuse(),
			}
		}

		fn invariant(&self, &(_, bad): &(u8, bool)) -> Result<(), &'static str> {
			if matches!(self.fault, FaultAt::Invariant) && bad {
				Err("CappedInvariant")
			} else {
				Ok(())
			}
		}

		fn quiet(&self, &(state, _): &(u8, bool)) -> Result<(), &'static str> {
			if matches!(self.fault, FaultAt::StepRuleWithShorterQuiet) && state == 2 {
				Err("ShorterQuiet")
			} else {
				Ok(())
			}
		}
	}

	// Cross-depth merge at `up_to(2)` (`per_depth = false`, cap = 3) and same-depth merge at
	// `max_depth(2)` (`per_depth = true`, cap = 4), across serial/parallel and assume_sound/audit_merges.
	for (exact, same_depth_merge, cap) in [(false, false, 3), (true, true, 4)] {
		let faults: &[FaultAt] = if same_depth_merge {
			&[
				FaultAt::StepRule { panic_key: false },
				FaultAt::StepRule { panic_key: true },
				FaultAt::Invariant,
			]
		} else {
			&[
				FaultAt::StepRule { panic_key: false },
				FaultAt::StepRule { panic_key: true },
				FaultAt::Invariant,
				FaultAt::StepRuleWithShorterQuiet,
			]
		};
		for &fault in faults {
			let key = move |&(state, bad): &(u8, bool)| {
				if matches!(fault, FaultAt::StepRule { panic_key: true }) {
					assert!(!bad, "key projected a state that broke a step rule");
				}
				state
			};
			let build = || {
				let search = history(Model {
					fault,
					same_depth_merge,
				})
				.max_histories(cap);
				let search = if exact { search.max_depth(2) } else { search.up_to(2) };
				search.key(key)
			};
			let expected_rule = match fault {
				FaultAt::StepRule { .. } => "CappedStep",
				FaultAt::Invariant => "CappedInvariant",
				FaultAt::StepRuleWithShorterQuiet => "ShorterQuiet",
			};
			let expected_trace: &[u8] = match fault {
				FaultAt::StepRuleWithShorterQuiet => &[2],
				_ if same_depth_merge => &[2, 4],
				_ => &[1, 3],
			};
			let serial_assumed = build().assume_sound().check();
			let serial_merges = build().audit_merges().check();
			let parallel_assumed = on(build().assume_sound(), 2).check();
			let parallel_merges = on(build().audit_merges(), 2).check();
			for result in [&serial_assumed, &serial_merges, &parallel_assumed, &parallel_merges] {
				let Err(Error::Violation(violation)) = result else {
					panic!("expected violation {expected_rule}, got {result:?} (exact={exact})");
				};
				assert_eq!(violation.rule, expected_rule);
				assert_eq!(violation.trace(), expected_trace);
				assert!(violation.stats.unwrap().distinct <= cap);
			}
			assert_eq!(parallel_assumed, serial_assumed);
			assert_eq!(parallel_merges, serial_merges);
			assert_eq!(serial_merges, serial_assumed);
		}
	}

	// Under `max_depth(2)` (`per_depth = true`), a depth-2 key matching only depth 1 is unadmitted,
	// so `invariant` is not invoked and `Bound::Histories(3)` is reported.
	let exceeded = history(Model {
		fault: FaultAt::Invariant,
		same_depth_merge: false,
	})
	.max_depth(2)
	.max_histories(3)
	.key(|&(state, _)| state)
	.assume_sound()
	.check()
	.unwrap_err();
	let exceeded = exceeded.exceeded().unwrap();
	assert_eq!(exceeded.bound, Bound::Histories(3));
	assert_eq!(exceeded.trace, [1, 3]);
}

#[test]
fn history_key_cap_skips_events_on_merged_children_without_audit() {
	struct Model {
		depth2_events: AtomicUsize,
	}

	impl History for &Model {
		type State = u8;
		type Event = u8;

		fn init(&self, _: &mut Rules) -> u8 {
			0
		}

		fn events(&self, path: &[u8], &state: &u8, out: &mut Vec<u8>) {
			if path.len() == 2 {
				self.depth2_events.fetch_add(1, Ordering::Relaxed);
			}
			match state {
				0 => out.extend([1, 2]),
				1 | 2 => out.push(3),
				_ => {}
			}
		}

		fn step(&self, state: u8, event: &u8, cx: HistoryStep<'_, u8>) -> crate::Transition {
			match (state, *event) {
				(0, 1) => cx.accept(1),
				(0, 2) => cx.accept(2),
				(1 | 2, 3) => cx.accept(state),
				_ => cx.refuse(),
			}
		}
	}

	// Keys 0, 1, 2 fill max_histories(3) at depth 1. Depth 2 has keep = true (up_to(3))
	// under Visit::Capped, and both children merge into already-admitted keys 1 and 2.
	for threads in [1, 2] {
		let model = Model {
			depth2_events: AtomicUsize::new(0),
		};
		let search = history(&model).up_to(3).max_histories(3).key(|s| *s).assume_sound();
		let report = if threads == 1 {
			search.check().unwrap()
		} else {
			on(search, threads).check().unwrap()
		};
		assert_eq!(report.stats.distinct, 3);
		assert_eq!(
			model.depth2_events.load(Ordering::Relaxed),
			0,
			"threads {threads}: capped merged children should not call events() without audit"
		);
	}
}

#[test]
#[should_panic(expected = "history key equality panicked after events [2, 3]")]
fn history_key_merge_key_eq_names_child_path() {
	use std::hash::{Hash, Hasher};

	#[derive(Clone)]
	struct PanickyKey(u8);

	impl PartialEq for PanickyKey {
		fn eq(&self, other: &Self) -> bool {
			assert!(self.0 < 3 && other.0 < 3, "child eq panic");
			(self.0 != 0) == (other.0 != 0)
		}
	}
	impl Eq for PanickyKey {}
	impl Hash for PanickyKey {
		fn hash<H: Hasher>(&self, state: &mut H) {
			(self.0 != 0).hash(state);
		}
	}

	struct Model;
	impl History for Model {
		type State = u8;
		type Event = u8;
		fn init(&self, _: &mut Rules) -> u8 {
			0
		}
		fn events(&self, _: &[u8], &state: &u8, out: &mut Vec<u8>) {
			match state {
				0 => out.extend([1, 2]),
				1 | 2 => out.push(3),
				_ => {}
			}
		}
		fn step(&self, _: u8, event: &u8, cx: HistoryStep<'_, u8>) -> crate::Transition {
			cx.accept(*event)
		}
		fn quiet(&self, _: &u8) -> Result<(), &'static str> {
			Ok(())
		}
	}

	let _ = history(Model).up_to(2).key(|&s| PanickyKey(s)).audit_merges().check();
}

#[test]
fn history_key_accepts_non_clone_non_sync_keys() {
	use std::cell::Cell;
	use std::hash::{Hash, Hasher};

	// Neither Clone nor Sync (Cell<()> is Send + !Sync).
	struct NonCloneKey(u8, Cell<()>);

	impl PartialEq for NonCloneKey {
		fn eq(&self, other: &Self) -> bool {
			self.0 == other.0
		}
	}
	impl Eq for NonCloneKey {}
	impl Hash for NonCloneKey {
		fn hash<H: Hasher>(&self, state: &mut H) {
			self.0.hash(state);
		}
	}

	struct Model;
	impl History for Model {
		type State = u8;
		type Event = u8;
		fn init(&self, _: &mut Rules) -> u8 {
			0
		}
		fn events(&self, path: &[u8], _: &u8, out: &mut Vec<u8>) {
			if path.len() < 2 {
				out.extend([0, 1]);
			}
		}
		fn step(&self, state: u8, event: &u8, cx: HistoryStep<'_, u8>) -> crate::Transition {
			cx.accept((state + *event) % 2)
		}
		fn quiet(&self, _: &u8) -> Result<(), &'static str> {
			Ok(())
		}
	}

	let key = |state: &u8| NonCloneKey(*state, Cell::new(()));
	let serial = history(Model).up_to(2).max_histories(2).key(key).assume_sound().check();
	let parallel = on(history(Model).up_to(2).max_histories(2).key(key).assume_sound(), 2).check();
	let merges = on(history(Model).up_to(2).max_histories(2).key(key).audit_merges(), 2).check();
	let full = on(history(Model).up_to(2).key(key).audit(), 2).check();
	assert_eq!(serial.as_ref().unwrap().stats.distinct, 2);
	assert_eq!(parallel, serial);
	assert_eq!(merges, serial);
	assert_eq!(full.unwrap().stats.distinct, 7);
}

/// Randomized sound keyed models with step-rule, invariant, and quiet violations: when all
/// reachable non-broken keys fit within `max_histories(cap)`, Visit::Capped preserves the exact
/// uncapped verdict across serial, parallel (`Parallel { threads: 2, spread: 1 }`), `.assume_sound()`,
/// and `.audit_merges()`.
#[test]
fn history_key_cap_differential_matches_uncapped_on_fitting_models() {
	struct Graph {
		offers: [u8; 4],
		next: [[u8; 2]; 4],
		step_ok: [[bool; 2]; 4],
		inv_ok: [bool; 4],
		quiet_ok: [bool; 4],
	}

	impl Graph {
		fn from_seed(mut seed: u32) -> Self {
			let mut roll = || {
				seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
				seed >> 16
			};
			let mut offers = [0; 4];
			let mut next = [[0; 2]; 4];
			let mut step_ok = [[true; 2]; 4];
			let mut inv_ok = [true; 4];
			let mut quiet_ok = [true; 4];
			for class in 0..4 {
				offers[class] = (roll() as u8) & 3;
				inv_ok[class] = roll() % 5 != 0;
				quiet_ok[class] = roll() % 3 != 0;
				for event in 0..2 {
					next[class][event] = (roll() as u8) & 3;
					step_ok[class][event] = roll() % 5 != 0;
				}
			}
			// Keep root valid and branching so depth-2 merges reach Visit::Capped.
			inv_ok[0] = true;
			offers[0] = 3;
			Self {
				offers,
				next,
				step_ok,
				inv_ok,
				quiet_ok,
			}
		}
	}

	impl History for &Graph {
		type Event = u8;
		type State = (u8, bool);

		fn init(&self, _: &mut Rules) -> (u8, bool) {
			(0, false)
		}

		fn events(&self, _: &[u8], &(class, _): &(u8, bool), out: &mut Vec<u8>) {
			for event in 0..2 {
				if self.offers[class as usize] & (1 << event) != 0 {
					out.push(event);
				}
			}
		}

		fn step(&self, (class, _): (u8, bool), &event: &u8, cx: HistoryStep<'_, (u8, bool)>) -> crate::Transition {
			if event > 1 || self.offers[class as usize] & (1 << event) == 0 {
				return cx.refuse();
			}
			let to = self.next[class as usize][event as usize];
			let (_, mut commit) = cx.commit((to, false));
			commit.require(self.step_ok[class as usize][event as usize], "Step");
			commit.done()
		}

		fn invariant(&self, &(class, _): &(u8, bool)) -> Result<(), &'static str> {
			self.inv_ok[class as usize].then_some(()).ok_or("Invariant")
		}

		fn quiet(&self, &(class, _): &(u8, bool)) -> Result<(), &'static str> {
			self.quiet_ok[class as usize].then_some(()).ok_or("Quiet")
		}
	}

	let (mut step_hits, mut inv_hits, mut quiet_hits, mut passes) = (0usize, 0usize, 0usize, 0usize);
	let seeds = if cfg!(miri) { 8 } else { 256 };
	for seed in 0..seeds {
		let graph = Graph::from_seed(seed);
		let uncapped = history(&graph).up_to(3).key(|&(c, _)| c).assume_sound().check();
		// Cap at the number of admitted keys in the uncapped search, and at distinct - 1 when
		// uncapped ended with a child violation (whose distinct count included the broken child).
		let cap = match &uncapped {
			Ok(report) => {
				passes += 1;
				report.stats.distinct
			}
			Err(Error::Violation(v)) => {
				match v.kind {
					ViolationKind::StepRule => step_hits += 1,
					ViolationKind::Invariant => inv_hits += 1,
					ViolationKind::Quiet => quiet_hits += 1,
					_ => {}
				}
				let distinct = v.stats.unwrap().distinct;
				if v.kind == ViolationKind::StepRule {
					distinct.saturating_sub(1).max(1)
				} else {
					distinct
				}
			}
			Err(other) => panic!("unexpected uncapped outcome: {other:?}"),
		};
		let run = || history(&graph).up_to(3).max_histories(cap).key(|&(c, _)| c);
		let serial_assumed = run().assume_sound().check();
		let serial_merges = run().audit_merges().check();
		let parallel_assumed = on(run().assume_sound(), 2).check();
		let parallel_merges = on(run().audit_merges(), 2).check();
		assert_eq!(parallel_assumed, serial_assumed, "seed {seed} cap {cap}");
		assert_eq!(parallel_merges, serial_merges, "seed {seed} cap {cap}");
		assert_eq!(serial_merges, serial_assumed, "seed {seed} cap {cap}");
		match (&uncapped, &serial_assumed) {
			(Ok(want), Ok(got)) => assert_eq!(got, want, "seed {seed}"),
			(Err(Error::Violation(want)), Err(Error::Violation(got))) => {
				assert_eq!(got.kind, want.kind, "seed {seed}");
				assert_eq!(got.rule, want.rule, "seed {seed}");
				assert_eq!(got.trace(), want.trace(), "seed {seed}");
				assert!(got.stats.unwrap().distinct <= cap, "seed {seed}");
			}
			_ => panic!("seed {seed} cap {cap}: uncapped {uncapped:?}, capped {serial_assumed:?}"),
		}
	}
	assert!(
		cfg!(miri) || (step_hits >= 5 && inv_hits >= 5 && quiet_hits >= 5 && passes >= 5),
		"step={step_hits} inv={inv_hits} quiet={quiet_hits} pass={passes}"
	);
}
