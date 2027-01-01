//! Deterministic, dependency-free smoke fuzzing for graph, property, refinement, history, and task
//! semantics.
//!
//! The seed count and base are configurable with `KLAW_FUZZ_SEEDS` and `KLAW_FUZZ_SEED`. Every
//! failure prints the seed and generated model, so a nightly failure is directly replayable.

#![allow(
	clippy::too_many_lines,
	reason = "the independent fuzz oracle is intentionally explicit"
)]

#[path = "common/history.rs"]
mod history_common;
#[path = "fuzz/keyed.rs"]
mod keyed;
#[path = "common/liveness/mod.rs"]
mod liveness;
#[path = "common/order.rs"]
mod order;
#[path = "fuzz/programs.rs"]
mod programs;
#[path = "fuzz/properties.rs"]
mod properties;
#[path = "fuzz/refinement.rs"]
mod refinement;
#[path = "fuzz/rules.rs"]
mod rules;
#[path = "common/safety.rs"]
mod safety;
#[path = "common/support.rs"]
mod support;
#[path = "fuzz/traps.rs"]
mod traps;

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, VecDeque};
use std::future::poll_fn;
use std::ops::ControlFlow;
use std::panic::AssertUnwindSafe;
use std::rc::Rc;
use std::sync::Once;
use std::task::{Poll, Waker};

use history_common::{NativeModel, ReplayHistory, ReplayRules, native_history, splitmix};
use klaw::{
	Bound, Disabled, Error, Fair, Fairness, Machine, Step, TaskId, TaskState, TaskStep, Tasks, checker, walk_history,
};
use liveness::{oracle, validate};

fn env_u64(name: &str, default: u64) -> u64 {
	match std::env::var(name) {
		Ok(value) => value
			.parse()
			.unwrap_or_else(|_| panic!("{name} must be an unsigned integer, got {value:?}")),
		Err(std::env::VarError::NotPresent) => default,
		Err(error) => panic!("failed reading {name}: {error}"),
	}
}

/// How many seeds a full batch draws from.
const SEEDS: u64 = 10_000;

fn seed_count() -> usize {
	let count = env_u64("KLAW_FUZZ_SEEDS", SEEDS);
	assert!(count > 0, "KLAW_FUZZ_SEEDS must be greater than zero");
	usize::try_from(count).expect("KLAW_FUZZ_SEEDS does not fit in usize")
}

fn seed_base() -> u64 {
	env_u64("KLAW_FUZZ_SEED", 0x9e37_79b9_7f4a_7c15)
}

thread_local! {
	static EXPECTED: Cell<bool> = const { Cell::new(false) };
}

/// What `f` panics with, if it does, without printing it.
fn panics(f: impl FnOnce()) -> Option<String> {
	static HOOK: Once = Once::new();
	HOOK.call_once(|| {
		let print = std::panic::take_hook();
		std::panic::set_hook(Box::new(move |info| {
			if !EXPECTED.get() {
				print(info);
			}
		}));
	});
	EXPECTED.set(true);
	let result = std::panic::catch_unwind(AssertUnwindSafe(f));
	EXPECTED.set(false);
	result.err().map(panic_text)
}

/// Draws a number below its argument.
type Draw = Box<dyn FnMut(u64) -> u64>;

/// How often each kind of case came up.
#[derive(Debug, Default)]
struct Tally(BTreeMap<String, usize>);

impl Tally {
	fn count(&mut self, kind: impl Into<String>) {
		*self.0.entry(kind.into()).or_default() += 1;
	}

	/// Assert that each of `kinds` came up `least` times, which only a full batch is sure to draw.
	fn covers(&self, least: usize, kinds: &[&str]) {
		if seed_count() as u64 >= SEEDS {
			for kind in kinds {
				assert!(self.0.get(*kind).is_some_and(|&n| n >= least), "{kind}: {:?}", self.0);
			}
		}
	}
}

/// Run `case` on numbers drawn from each of `count` seeds, naming the seed of any that fails.
fn fuzz(count: usize, case: impl Fn(&mut Draw, &mut Tally) + Sync) -> Tally {
	const THREADS: usize = 4;
	let run = |shard: usize| {
		let mut tally = Tally::default();
		for index in (shard..count).step_by(THREADS) {
			let seed = seed_base().wrapping_add(index as u64);
			// Zero, which alone draws only zeros, is as good as any other number.
			let mut next: Draw = Box::new(liveness::random(splitmix(seed).max(1)));
			if let Err(panic) = std::panic::catch_unwind(AssertUnwindSafe(|| case(&mut next, &mut tally))) {
				eprintln!("replay with KLAW_FUZZ_SEED={seed} KLAW_FUZZ_SEEDS=1");
				std::panic::resume_unwind(panic);
			}
		}
		tally
	};
	let run = &run;
	std::thread::scope(|scope| {
		let shards: Vec<_> = (0..THREADS).map(|i| scope.spawn(move || run(i))).collect();
		let mut whole = Tally::default();
		for done in shards {
			let tally = done.join().unwrap_or_else(|panic| std::panic::resume_unwind(panic));
			for (kind, count) in tally.0 {
				*whole.0.entry(kind).or_default() += count;
			}
		}
		whole
	})
}

struct GraphCase {
	init: liveness::Walk,
	property: liveness::Prop,
	key: Vec<u8>,
	quotient: Option<liveness::quotient::Copies>,
}

fn graph(seed: u64) -> GraphCase {
	let mut next = liveness::random(seed);
	if seed % 4 == 0 {
		let (nodes, copies) = [(1, 2), (1, 3), (1, 6), (2, 2), (2, 3), (3, 2)][next(6) as usize];
		let edges = liveness::quotient::edges(&mut next, nodes, copies);
		let property = liveness::Prop::random(&mut next, nodes);
		let lifted = liveness::quotient::lift(nodes, copies, &edges, property);
		let total = usize::from(lifted.init.spec.nodes);
		let quotient = liveness::quotient::Copies {
			init: lifted.init.clone(),
			key: lifted.key,
			prop: lifted.prop,
		};
		return GraphCase {
			init: lifted.init,
			property: lifted.prop,
			key: lifted.key[..total].to_vec(),
			quotient: Some(quotient),
		};
	}
	let nodes = 1 + next(6) as u8;
	let steps: Vec<_> = (0..next(12))
		.map(|_| {
			(
				next(u64::from(nodes)) as u8,
				next(u64::from(nodes)) as u8,
				liveness::quotient::promises(&mut next),
			)
		})
		.collect();
	let property = liveness::Prop::random(&mut next, nodes);
	GraphCase {
		init: liveness::walk(nodes, &steps),
		property,
		key: (0..nodes).collect(),
		quotient: None,
	}
}

#[test]
#[ignore = "run the configurable batch with just fuzz-smoke"]
fn graph_fuzz_smoke() {
	let mut lifted_cases = 0;
	let mut merged_cases = 0;
	for index in 0..seed_count() {
		let seed = seed_base().wrapping_add(index as u64);
		let GraphCase {
			init,
			property: prop,
			key,
			quotient,
		} = graph(seed);
		let expected = oracle(&init.spec, prop);
		let context = || format!("seed {seed}: {prop:?} on {:?}", init.spec.steps);
		let runs = [
			checker(init.clone()).property(prop.property()).live(),
			checker(init.clone()).threads(2).property(prop.property()).live(),
		];
		for result in runs {
			match expected {
				Some(depth) => {
					let Err(Error::Violation(violation)) = result else {
						panic!("expected a lasso at {depth}: {}", context());
					};
					assert_eq!(violation.trace().events.len(), depth, "{}", context());
					validate(&init, prop, &violation);
				}
				None => assert!(result.is_ok(), "{}: {result:?}", context()),
			}
		}

		let reachable = liveness::distances(&init.spec, 0, u64::MAX)
			.into_iter()
			.filter(Option::is_some)
			.count();
		for result in [
			checker(init.clone()).check(),
			checker(init.clone()).parallel().threads(2).check(),
		] {
			let report = result.unwrap_or_else(|error| panic!("{}: {error:?}", context()));
			assert_eq!(report.stats.distinct, reachable, "{}: {report:?}", context());
		}
		let quotient_key = key.clone();
		let quotient_report = checker(init.clone())
			.quotient(move |walk| quotient_key[walk.at as usize])
			.audit_merges()
			.check()
			.unwrap_or_else(|error| panic!("{}: {error:?}", context()));
		let quotient_reachable = liveness::distances(&init.spec, 0, u64::MAX)
			.into_iter()
			.enumerate()
			.filter_map(|(node, distance)| distance.map(|_| key[node]))
			.collect::<std::collections::BTreeSet<_>>()
			.len();
		assert_eq!(
			quotient_report.stats.distinct,
			quotient_reachable,
			"{}: {quotient_report:?}",
			context()
		);
		let distances = liveness::distances(&init.spec, 0, u64::MAX);
		let root_moves = init
			.spec
			.steps
			.iter()
			.any(|(from, to, _)| *from == init.at && distances[*to as usize].is_none_or(|distance| distance > 0));
		let bounded = checker(init.clone()).max_depth(0).check();
		if root_moves {
			let exceeded = matches!(&bounded, Err(Error::Exceeded(exceeded)) if exceeded.bound == Bound::Depth(0));
			assert!(exceeded, "{}: {bounded:?}", context());
		} else {
			assert!(bounded.is_ok(), "{}: {bounded:?}", context());
		}
		let bound = (seed % 3) as usize;
		let frontier_moves = distances.iter().enumerate().any(|(node, distance)| {
			distance == &Some(bound)
				&& init.spec.steps.iter().any(|(from, to, _)| {
					usize::from(*from) == node && distances[*to as usize].is_none_or(|target| target > bound)
				})
		});
		let bounded = checker(init.clone()).max_depth(bound).check();
		if frontier_moves {
			assert!(
				matches!(&bounded, Err(Error::Exceeded(exceeded)) if exceeded.bound == Bound::Depth(bound)),
				"{}: {bounded:?}",
				context()
			);
		} else {
			assert!(bounded.is_ok(), "{}: {bounded:?}", context());
		}
		if let Some(copies) = quotient {
			lifted_cases += 1;
			let result = copies.live(copies.checker().audit());
			match expected {
				Some(depth) => {
					let Err(Error::Violation(violation)) = result else {
						panic!("expected a quotient lasso at {depth}: {}", context());
					};
					assert_eq!(violation.trace().events.len(), depth, "{}", context());
					copies.validate(*violation);
				}
				None => assert!(result.is_ok(), "{}: {result:?}", context()),
			}
			let result = copies
				.checker()
				.audit_merges()
				.threads(2)
				.property(copies.prop.property())
				.live();
			match expected {
				Some(depth) => {
					let Err(Error::Violation(violation)) = result else {
						panic!("expected a parallel quotient lasso at {depth}: {}", context());
					};
					assert_eq!(violation.trace().events.len(), depth, "{}", context());
					copies.validate(*violation);
				}
				None => assert!(result.is_ok(), "{}: {result:?}", context()),
			}
			if quotient_reachable < reachable {
				merged_cases += 1;
			}
		}
	}
	if seed_count() >= 32 {
		assert!(lifted_cases > 0, "no seeded quotient cases");
		assert!(merged_cases > 0, "no seeded quotient merged distinct states");
	}
}

#[derive(Clone, Copy, Debug)]
struct FuzzyHistory {
	seed: u64,
}

#[derive(Clone, Debug)]
struct FuzzyObservation {
	history: Vec<u8>,
	state: u8,
}

impl FuzzyHistory {
	fn draw(self, history: &[u8], salt: u64) -> u64 {
		let mut value = self.seed ^ salt.wrapping_mul(0x9e37_79b9_7f4a_7c15);
		for (index, event) in history.iter().copied().enumerate() {
			value = value
				.wrapping_add((u64::from(event) + 1) * (index as u64 + 1))
				.rotate_left(17)
				.wrapping_mul(0xbf58_476d_1ce4_e5b9);
		}
		value ^ (value >> 31)
	}

	fn offers(self, history: &[u8], state: u8) -> Vec<u8> {
		(0..3)
			.filter(|event| self.draw(history, u64::from(state) * 17 + u64::from(*event) * 31 + 11) % 2 != 0)
			.collect()
	}

	fn next(self, state: u8, event: u8) -> u8 {
		state.wrapping_add(event + 1)
	}

	fn bad(self, history: &[u8], state: u8) -> Option<&'static str> {
		(!history.is_empty() && self.draw(history, u64::from(state) + 101) % 7 == 0).then_some("HistoryInvariant")
	}
}

impl ReplayHistory for FuzzyHistory {
	type Event = u8;
	type Observation = FuzzyObservation;

	fn events(&self, _: &[u8], _state: &FuzzyObservation, out: &mut Vec<u8>) {
		out.extend(0..3);
	}

	fn replay(&self, history: &[u8], _: &mut ReplayRules) -> Result<FuzzyObservation, Disabled> {
		let mut state = 0;
		for (index, event) in history.iter().copied().enumerate() {
			if !self.offers(&history[..index], state).contains(&event) {
				return Err(Disabled);
			}
			state = self.next(state, event);
		}
		Ok(FuzzyObservation {
			history: history.to_vec(),
			state,
		})
	}

	fn invariant(&self, observation: &FuzzyObservation) -> Result<(), &'static str> {
		self.bad(&observation.history, observation.state).map_or(Ok(()), Err)
	}

	fn quiet(&self, observation: &FuzzyObservation) -> Result<(), &'static str> {
		if self.offers(&observation.history, observation.state).is_empty() {
			Err("HistoryQuiet")
		} else {
			Ok(())
		}
	}
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct HistoryExpectation {
	broken: Option<(&'static str, Vec<u8>)>,
	distinct: usize,
	refused: usize,
	quiet: usize,
	depth: usize,
	extendable: bool,
}

fn history_expectation(model: FuzzyHistory, depth: usize) -> HistoryExpectation {
	history_expectation_with(model, depth, false)
}

fn history_max_expectation(model: FuzzyHistory, depth: usize) -> HistoryExpectation {
	history_expectation_with(model, depth, true)
}

fn history_expectation_with(model: FuzzyHistory, depth: usize, check_bound_quiet: bool) -> HistoryExpectation {
	let mut queue = VecDeque::from([(Vec::new(), 0u8)]);
	let mut seen = std::collections::HashSet::new();
	let mut refused = 0;
	let mut quiet = 0;
	let mut extendable = false;
	let mut candidates = Vec::new();
	while let Some((history, state)) = queue.pop_front() {
		if let Some(rule) = model.bad(&history, state) {
			candidates.push((rule, history.clone()));
			continue;
		}
		seen.insert(history.clone());
		if history.len() == depth {
			let offers = model.offers(&history, state);
			extendable |= !offers.is_empty();
			if check_bound_quiet && offers.is_empty() {
				quiet += 1;
				let observation = FuzzyObservation {
					history: history.clone(),
					state,
				};
				if let Err(rule) = model.quiet(&observation) {
					candidates.push((rule, history.clone()));
				}
			}
			continue;
		}
		let offers = model.offers(&history, state);
		for event in 0..3 {
			if !offers.contains(&event) {
				refused += 1;
				continue;
			}
			let mut next = history.clone();
			next.push(event);
			queue.push_back((next, model.next(state, event)));
		}
		if offers.is_empty() {
			quiet += 1;
			let observation = FuzzyObservation {
				history: history.clone(),
				state,
			};
			if let Err(rule) = model.quiet(&observation) {
				candidates.push((rule, history.clone()));
			}
		}
	}
	let broken = candidates
		.into_iter()
		.min_by_key(|(rule, history)| (history.len(), usize::from(*rule == "HistoryQuiet")));
	HistoryExpectation {
		broken,
		distinct: seen.len(),
		refused,
		quiet,
		depth: seen.iter().map(Vec::len).max().unwrap_or(0),
		extendable,
	}
}

#[test]
#[ignore = "run the configurable batch with just fuzz-smoke"]
fn history_fuzz_smoke_matches_brute_force_and_parallel() {
	let mut tally = BTreeMap::new();
	for index in 0..seed_count() {
		let raw_seed = seed_base().wrapping_add(index as u64);
		let seed = raw_seed.wrapping_mul(0x9e37_79b9);
		let model = FuzzyHistory { seed };
		let depth = 1 + (raw_seed % 5) as usize;
		let expected = history_expectation(model, depth);
		*tally
			.entry(expected.broken.as_ref().map_or("pass", |(rule, _)| *rule))
			.or_insert(0usize) += 1;
		let context = || format!("seed {raw_seed}, model {model:?}, depth {depth}, expected {expected:?}");
		for (threads, audit) in [(1, true), (2, true), (1, false), (2, false)] {
			let result = if threads == 1 {
				if audit {
					native_history(model).up_to(depth).audit().check()
				} else {
					native_history(model).up_to(depth).check()
				}
			} else {
				if audit {
					native_history(model).up_to(depth).audit().threads(threads).check()
				} else {
					native_history(model).up_to(depth).threads(threads).check()
				}
			};
			match (expected.broken.as_ref(), result) {
				(Some((rule, events)), Err(error)) => {
					let violation = error.violation().expect("fuzz oracle rule");
					assert_eq!(violation.rule.as_ref(), *rule, "{}", context());
					assert_eq!(violation.trace(), events, "{}", context());
				}
				(None, Ok(report)) => {
					assert_eq!(report.stats.distinct, expected.distinct, "{}", context());
					assert_eq!(report.stats.refused, expected.refused, "{}", context());
					assert_eq!(report.stats.quiet, expected.quiet, "{}", context());
					assert_eq!(report.stats.depth, expected.depth, "{}", context());
				}
				(want, got) => panic!("{}: got {got:?}, want {want:?}", context()),
			}
		}
	}
	if seed_count() >= 32 {
		assert!(
			tally.get("pass").copied().unwrap_or(0) > 0,
			"no passing histories: {tally:?}"
		);
		assert!(
			tally.get("HistoryInvariant").copied().unwrap_or(0) > 0,
			"no invariant histories: {tally:?}"
		);
		assert!(
			tally.get("HistoryQuiet").copied().unwrap_or(0) > 0,
			"no quiet histories: {tally:?}"
		);
	}
}

#[test]
#[ignore = "run the configurable batch with just fuzz-smoke"]
fn history_fuzz_smoke_exercises_generated_bounds_and_stops() {
	for index in 0..seed_count().min(128) {
		let raw_seed = seed_base().wrapping_add(index as u64);
		let model = FuzzyHistory {
			seed: raw_seed.wrapping_mul(0x9e37_79b9),
		};
		let depth = 1 + (raw_seed % 5) as usize;
		let expected = history_max_expectation(model, depth);
		let context = || format!("seed {raw_seed}, model {model:?}, depth {depth}, expected {expected:?}");
		let run = |threads, audit| {
			if threads == 1 {
				if audit {
					native_history(model).max_depth(depth).audit().check()
				} else {
					native_history(model).max_depth(depth).check()
				}
			} else {
				if audit {
					native_history(model).max_depth(depth).audit().threads(threads).check()
				} else {
					native_history(model).max_depth(depth).threads(threads).check()
				}
			}
		};
		for result in [run(1, true), run(2, true), run(1, false), run(2, false)] {
			match (expected.broken.as_ref(), expected.extendable, result) {
				(Some((rule, events)), _, Err(error)) => {
					let violation = error.violation().expect("generated bound oracle rule");
					assert_eq!(violation.rule.as_ref(), *rule, "{}", context());
					assert_eq!(violation.trace(), events, "{}", context());
				}
				(None, true, Err(Error::Exceeded(exceeded))) => {
					assert_eq!(exceeded.bound, Bound::Depth(depth), "{}", context());
				}
				(None, false, Ok(report)) => {
					assert_eq!(report.stats.distinct, expected.distinct, "{}", context());
					assert_eq!(report.stats.refused, expected.refused, "{}", context());
					assert_eq!(report.stats.quiet, expected.quiet, "{}", context());
					assert_eq!(report.stats.depth, expected.depth, "{}", context());
				}
				(want, extendable, got) => panic!("{}: got {got:?}, want {want:?}, extendable {extendable}", context()),
			}
		}
		let stopped = native_history(model)
			.max_depth(depth.saturating_add(2))
			.on_progress(|_| ControlFlow::Break(()))
			.check();
		assert!(
			matches!(&stopped, Err(Error::Exceeded(exceeded)) if exceeded.bound == Bound::Stopped),
			"{}: {stopped:?}",
			context()
		);
	}
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RefTask {
	Ready,
	Parked,
	Done,
	Cancelled,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct RefTaskSchedule {
	tasks: [RefTask; 3],
	flag: bool,
	latest: bool,
	old: bool,
	stale: bool,
	detect_lost_wakeup: bool,
	detect_stale_wake: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum ScheduleEvent {
	Step(TaskStep),
	WakeLatest(TaskId),
	WakeStale(TaskId),
}

fn task_id(index: usize) -> TaskId {
	let mut tasks = Tasks::new();
	for _ in 0..=index {
		tasks.spawn(async {});
	}
	tasks.ids().nth(index).expect("reference task id")
}

fn schedule_events() -> [ScheduleEvent; 8] {
	[
		ScheduleEvent::Step(TaskStep::Poll(task_id(0))),
		ScheduleEvent::Step(TaskStep::Poll(task_id(1))),
		ScheduleEvent::Step(TaskStep::Poll(task_id(2))),
		ScheduleEvent::Step(TaskStep::Cancel(task_id(0))),
		ScheduleEvent::Step(TaskStep::Cancel(task_id(1))),
		ScheduleEvent::Step(TaskStep::Cancel(task_id(2))),
		ScheduleEvent::WakeLatest(task_id(0)),
		ScheduleEvent::WakeStale(task_id(0)),
	]
}

fn task_state(index: usize, state: RefTask) -> bool {
	matches!(state, RefTask::Ready | RefTask::Parked) && index < 3
}

impl RefTaskSchedule {
	fn offers(self) -> Vec<ScheduleEvent> {
		schedule_events()
			.into_iter()
			.filter(|event| match *event {
				ScheduleEvent::Step(TaskStep::Poll(id)) => self.tasks[id.index()] == RefTask::Ready,
				ScheduleEvent::Step(TaskStep::Cancel(id)) => task_state(id.index(), self.tasks[id.index()]),
				ScheduleEvent::WakeLatest(id) => id.index() == 0 && self.latest && task_state(0, self.tasks[0]),
				ScheduleEvent::WakeStale(id) => id.index() == 0 && self.old && task_state(0, self.tasks[0]),
			})
			.collect()
	}

	fn step(mut self, event: ScheduleEvent) -> Option<Self> {
		let valid = self.offers().contains(&event);
		if !valid {
			return None;
		}
		match event {
			ScheduleEvent::Step(TaskStep::Cancel(id)) => self.tasks[id.index()] = RefTask::Cancelled,
			ScheduleEvent::Step(TaskStep::Poll(id)) if id.index() == 0 && self.flag => self.tasks[0] = RefTask::Done,
			ScheduleEvent::Step(TaskStep::Poll(id)) if id.index() == 0 => {
				self.old |= self.latest;
				self.latest = true;
				self.tasks[0] = RefTask::Parked;
			}
			ScheduleEvent::Step(TaskStep::Poll(id)) if id.index() == 1 => {
				self.flag = true;
				self.tasks[1] = RefTask::Done;
				if self.tasks[0] == RefTask::Parked {
					self.tasks[0] = RefTask::Ready;
				}
			}
			ScheduleEvent::Step(TaskStep::Poll(id)) if id.index() == 2 => self.tasks[2] = RefTask::Parked,
			ScheduleEvent::WakeLatest(id) if id.index() == 0 => {
				if self.tasks[0] == RefTask::Parked {
					self.tasks[0] = RefTask::Ready;
				}
			}
			ScheduleEvent::WakeStale(id) if id.index() == 0 => self.stale = true,
			ScheduleEvent::Step(TaskStep::Poll(_)) => unreachable!(),
			ScheduleEvent::WakeLatest(_) | ScheduleEvent::WakeStale(_) => unreachable!(),
		}
		Some(self)
	}

	fn rule(self) -> Option<&'static str> {
		if self.stale && self.detect_stale_wake {
			return Some("StaleWake");
		}
		if !self.detect_lost_wakeup {
			return None;
		}
		let ready = self.tasks.contains(&RefTask::Ready);
		let settled = self.tasks[..2]
			.iter()
			.all(|state| matches!(state, RefTask::Done | RefTask::Cancelled));
		(!ready && !settled).then_some("LostWakeup")
	}
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct TaskSnapshot {
	states: [TaskState; 3],
	flag: bool,
	latest: bool,
	old: bool,
	stale: bool,
}

#[derive(Clone, Copy, Debug)]
struct TaskSchedule {
	detect_lost_wakeup: bool,
	detect_stale_wake: bool,
}

struct TaskProgram {
	tasks: Tasks<'static>,
	flag: Rc<Cell<bool>>,
	latest: Rc<RefCell<Option<Waker>>>,
	old: Rc<RefCell<Option<Waker>>>,
}

impl TaskProgram {
	fn new() -> Self {
		let flag = Rc::new(Cell::new(false));
		let latest = Rc::new(RefCell::new(None));
		let old = Rc::new(RefCell::new(None));
		let (flag_ref, latest_ref, old_ref) = (Rc::clone(&flag), Rc::clone(&latest), Rc::clone(&old));
		let mut tasks = Tasks::new();
		tasks.spawn(poll_fn(move |cx| {
			if flag_ref.get() {
				Poll::Ready(())
			} else {
				let mut slot = latest_ref.borrow_mut();
				if let Some(previous) = slot.replace(cx.waker().clone()) {
					*old_ref.borrow_mut() = Some(previous);
				}
				Poll::Pending
			}
		}));
		let (flag_ref, latest_ref) = (Rc::clone(&flag), Rc::clone(&latest));
		tasks.spawn(poll_fn(move |_| {
			flag_ref.set(true);
			if let Some(waker) = latest_ref.borrow().as_ref() {
				waker.wake_by_ref();
			}
			Poll::Ready(())
		}));
		tasks.spawn_background(poll_fn(|_| Poll::<()>::Pending));
		Self {
			tasks,
			flag,
			latest,
			old,
		}
	}

	fn snapshot(&self) -> TaskSnapshot {
		TaskSnapshot {
			states: std::array::from_fn(|index| self.tasks.state(task_id(index)).expect("task state")),
			flag: self.flag.get(),
			latest: self.latest.borrow().is_some(),
			old: self.old.borrow().is_some(),
			stale: self.tasks.is_stale_waker(task_id(0)),
		}
	}

	fn wake(slot: &RefCell<Option<Waker>>) -> Result<(), Disabled> {
		let binding = slot.borrow();
		let Some(waker) = binding.as_ref() else {
			return Err(Disabled);
		};
		waker.wake_by_ref();
		Ok(())
	}

	fn apply(&mut self, event: ScheduleEvent) -> Result<(), Disabled> {
		match event {
			ScheduleEvent::Step(step) => self.tasks.apply(step),
			ScheduleEvent::WakeLatest(id) if id.index() == 0 && self.tasks.is_active(task_id(0)) => {
				Self::wake(&self.latest)
			}
			ScheduleEvent::WakeStale(id) if id.index() == 0 && self.tasks.is_active(task_id(0)) => {
				Self::wake(&self.old)
			}
			ScheduleEvent::WakeLatest(_) | ScheduleEvent::WakeStale(_) => Err(Disabled),
		}
	}
}

impl ReplayHistory for TaskSchedule {
	type Event = ScheduleEvent;
	type Observation = TaskSnapshot;

	fn events(&self, _: &[ScheduleEvent], _: &TaskSnapshot, out: &mut Vec<ScheduleEvent>) {
		out.extend(schedule_events());
	}

	fn replay(&self, history: &[ScheduleEvent], _: &mut ReplayRules) -> Result<TaskSnapshot, Disabled> {
		let mut program = TaskProgram::new();
		for &event in history {
			program.apply(event)?;
		}
		Ok(program.snapshot())
	}

	fn invariant(&self, state: &TaskSnapshot) -> Result<(), &'static str> {
		if state.stale && self.detect_stale_wake {
			Err("StaleWake")
		} else if !self.detect_lost_wakeup {
			Ok(())
		} else {
			let ready = state.states.contains(&TaskState::Ready);
			let settled = state.states[..2]
				.iter()
				.all(|state| matches!(state, TaskState::Done | TaskState::Cancelled));
			if !ready && !settled { Err("LostWakeup") } else { Ok(()) }
		}
	}

	fn quiet(&self, state: &TaskSnapshot) -> Result<(), &'static str> {
		if state.states[..2]
			.iter()
			.all(|state| matches!(state, TaskState::Done | TaskState::Cancelled))
		{
			Ok(())
		} else {
			Err("Unsettled")
		}
	}
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct TaskExpectation {
	broken: Option<(&'static str, Vec<ScheduleEvent>)>,
	distinct: usize,
	refused: usize,
	quiet: usize,
	depth: usize,
}

fn task_schedule_oracle(depth: usize, detect_lost_wakeup: bool, detect_stale_wake: bool) -> TaskExpectation {
	let mut queue = VecDeque::from([(
		Vec::new(),
		RefTaskSchedule {
			tasks: [RefTask::Ready; 3],
			flag: false,
			latest: false,
			old: false,
			stale: false,
			detect_lost_wakeup,
			detect_stale_wake,
		},
	)]);
	let mut seen = std::collections::HashSet::new();
	let mut refused = 0;
	let mut quiet = 0;
	let mut broken = None;
	while let Some((history, state)) = queue.pop_front() {
		if let Some(rule) = state.rule() {
			broken.get_or_insert((rule, history));
			continue;
		}
		seen.insert(history.clone());
		if history.len() == depth {
			continue;
		}
		let offers = state.offers();
		for event in schedule_events() {
			if !offers.contains(&event) {
				refused += 1;
				continue;
			}
			queue.push_back((
				[&history[..], std::slice::from_ref(&event)].concat(),
				state.step(event).expect("reference offered event"),
			));
		}
		if offers.is_empty() {
			quiet += 1;
		}
	}
	TaskExpectation {
		broken,
		distinct: seen.len(),
		refused,
		quiet,
		depth: seen.iter().map(Vec::len).max().unwrap_or(0),
	}
}

#[test]
#[ignore = "run the configurable batch with just fuzz-smoke"]
fn task_history_has_an_independent_schedule_oracle() {
	let mut saw_quiet = false;
	for (detect_lost_wakeup, detect_stale_wake, expected_rule) in [
		(true, true, Some("LostWakeup")),
		(false, true, None),
		(false, false, None),
	] {
		for depth in 0..=5 {
			let expected = task_schedule_oracle(depth, detect_lost_wakeup, detect_stale_wake);
			let mut baseline = None;
			for audit in [false, true] {
				for threads in [1, 2] {
					let schedule = TaskSchedule {
						detect_lost_wakeup,
						detect_stale_wake,
					};
					let result = if audit {
						let search = native_history(schedule).up_to(depth).audit();
						if threads == 1 {
							search.check()
						} else {
							search.threads(threads).check()
						}
					} else {
						let search = native_history(schedule).up_to(depth);
						if threads == 1 {
							search.check()
						} else {
							search.threads(threads).check()
						}
					};
					match (expected.broken.as_ref(), result) {
						(Some((rule, path)), Err(error)) => {
							let violation = error.violation().expect("task oracle rule");
							assert_eq!(
								violation.rule.as_ref(),
								*rule,
								"lost={detect_lost_wakeup}, depth {depth}"
							);
							assert_eq!(violation.trace(), path, "lost={detect_lost_wakeup}, depth {depth}");
							let mut cursor = walk_history(NativeModel(schedule));
							assert_eq!(cursor.run(path.iter().copied()).unwrap_err().rule(), Some(*rule));
						}
						(None, Ok(report)) => {
							if !detect_stale_wake {
								saw_quiet |= report.stats.quiet > 0;
							}
							assert_eq!(
								report.stats.distinct, expected.distinct,
								"lost={detect_lost_wakeup}, depth {depth}"
							);
							assert_eq!(
								report.stats.refused, expected.refused,
								"lost={detect_lost_wakeup}, depth {depth}"
							);
							assert_eq!(
								report.stats.quiet, expected.quiet,
								"lost={detect_lost_wakeup}, depth {depth}"
							);
							assert_eq!(
								report.stats.depth, expected.depth,
								"lost={detect_lost_wakeup}, depth {depth}"
							);
							if let Some(previous) = baseline {
								assert_eq!(
									report.stats, previous,
									"audit={audit}, threads={threads}, depth {depth}"
								);
							} else {
								baseline = Some(report.stats);
							}
						}
						(want, got) => {
							panic!("lost={detect_lost_wakeup}, depth {depth}: expected {want:?}, got {got:?}")
						}
					}
				}
			}
			if detect_lost_wakeup && let Some((rule, _)) = expected.broken.as_ref() {
				assert_eq!(*rule, expected_rule.expect("strict expected rule"), "depth {depth}");
			}
		}
	}
	assert!(saw_quiet, "task schedule never reached a checked quiet history");

	let stale_path = [
		ScheduleEvent::Step(TaskStep::Poll(task_id(0))),
		ScheduleEvent::WakeLatest(task_id(0)),
		ScheduleEvent::Step(TaskStep::Poll(task_id(0))),
		ScheduleEvent::WakeStale(task_id(0)),
	];
	let mut cursor = walk_history(NativeModel(TaskSchedule {
		detect_lost_wakeup: false,
		detect_stale_wake: true,
	}));
	assert_eq!(cursor.run(stale_path).unwrap_err().rule(), Some("StaleWake"));
	let mut cursor = walk_history(NativeModel(TaskSchedule {
		detect_lost_wakeup: true,
		detect_stale_wake: true,
	}));
	cursor
		.run([
			ScheduleEvent::Step(TaskStep::Poll(task_id(0))),
			ScheduleEvent::Step(TaskStep::Poll(task_id(1))),
			ScheduleEvent::Step(TaskStep::Poll(task_id(0))),
			ScheduleEvent::Step(TaskStep::Cancel(task_id(2))),
		])
		.expect("walk_history replay");
	cursor.check_quiet().expect("all foreground tasks settled");
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct SafetyCase {
	at: u8,
	width: u8,
	limit: u8,
}

impl Machine for SafetyCase {
	type Event = u8;

	fn events(&self, out: &mut Vec<u8>) {
		out.extend(0..self.width);
	}

	fn step(&self, _: &u8, cx: Step<'_, Self>) -> klaw::Transition {
		cx.update(|next| next.at = next.at.saturating_add(1))
	}

	fn invariant(&self) -> Result<(), &'static str> {
		(self.at < self.limit).then_some(()).ok_or("GeneratedSafety")
	}
}

#[test]
#[ignore = "run the configurable batch with just fuzz-smoke"]
fn safety_fuzz_smoke_matches_generated_violations() {
	for index in 0..seed_count().min(256) {
		let seed = seed_base().wrapping_add(index as u64);
		let model = SafetyCase {
			at: 0,
			width: 1 + (seed % 3) as u8,
			limit: 1 + (seed % 7) as u8,
		};
		let context = || format!("seed {seed}: {model:?}");
		let mut trace: Option<Vec<u8>> = None;
		for parallel in [false, true] {
			let result = if parallel {
				checker(model.clone()).parallel().threads(2).check()
			} else {
				checker(model.clone()).check()
			};
			let Err(Error::Violation(violation)) = result else {
				panic!("expected generated safety violation: {}", context());
			};
			assert_eq!(violation.rule.as_ref(), "GeneratedSafety", "{}", context());
			assert_eq!(
				violation.trace().events.len(),
				usize::from(model.limit),
				"{}",
				context()
			);
			if let Some(previous) = trace.as_ref() {
				assert_eq!(
					violation.trace().events.as_slice(),
					previous.as_slice(),
					"{}",
					context()
				);
			} else {
				trace = Some(violation.trace().events.clone());
			}
		}
		let bound = model.limit.saturating_sub(1) as usize;
		let bounded = checker(model.clone()).max_depth(bound).check();
		assert!(
			matches!(&bounded, Err(Error::Exceeded(exceeded)) if exceeded.bound == Bound::Depth(bound)),
			"{}: {bounded:?}",
			context()
		);
	}
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct ProgressCounter {
	at: u64,
	width: u8,
}

impl Machine for ProgressCounter {
	type Event = u8;

	fn events(&self, out: &mut Vec<u8>) {
		out.extend(0..self.width);
	}

	fn step(&self, event: &u8, cx: Step<'_, Self>) -> klaw::Transition {
		cx.update(|next| next.at = next.at * u64::from(next.width) + u64::from(*event) + 1)
	}
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct PanicMachine {
	at: u8,
	seed: u64,
}

impl Machine for PanicMachine {
	type Event = ();

	fn events(&self, out: &mut Vec<()>) {
		if self.seed % 3 == 0 {
			panic!("fuzz panic in events, seed {}", self.seed);
		}
		out.push(());
	}

	fn step(&self, _: &(), cx: Step<'_, Self>) -> klaw::Transition {
		if self.seed % 3 == 1 {
			panic!("fuzz panic in step, seed {}", self.seed);
		}
		cx.update(|next| next.at = 1)
	}

	fn invariant(&self) -> Result<(), &'static str> {
		if self.seed % 3 == 2 && self.at == 1 {
			panic!("fuzz panic in invariant, seed {}", self.seed);
		}
		Ok(())
	}
}

impl Fair for PanicMachine {
	type Class = ();

	fn fairness(&self, _: &(), _: &Self, _: &mut Vec<Fairness>) {}
}

fn panic_text(payload: Box<dyn std::any::Any + Send>) -> String {
	if let Some(message) = payload.downcast_ref::<String>() {
		message.clone()
	} else if let Some(message) = payload.downcast_ref::<&'static str>() {
		(*message).to_string()
	} else {
		"non-string panic".to_string()
	}
}

#[test]
#[ignore = "run the configurable batch with just fuzz-smoke"]
fn progress_fuzz_smoke_reports_stops() {
	for index in 0..seed_count().min(256) {
		let stop_after = 1 + index % 3;
		let calls = Cell::new(0);
		let result = checker(ProgressCounter {
			at: 0,
			width: 2 + (index as u8 % 2),
		})
		.max_depth(12)
		.on_progress(|_| {
			let call = calls.get() + 1;
			calls.set(call);
			if call >= stop_after {
				ControlFlow::Break(())
			} else {
				ControlFlow::Continue(())
			}
		})
		.check();
		assert!(
			matches!(&result, Err(Error::Exceeded(exceeded)) if exceeded.bound == Bound::Stopped),
			"seed {index}: {result:?}"
		);
		assert!(calls.get() >= stop_after, "seed {index}: progress stopped too early");
	}
}

#[test]
#[ignore = "run the configurable batch with just fuzz-smoke"]
fn panic_fuzz_smoke_matches_serial_and_parallel() {
	for index in 0..seed_count().min(128) {
		let seed = seed_base().wrapping_add(index as u64);
		let run = |parallel| {
			std::panic::catch_unwind(AssertUnwindSafe(|| {
				let checker = checker(PanicMachine { at: 0, seed });
				if parallel {
					drop(checker.parallel().threads(2).check());
				} else {
					drop(checker.check());
				}
			}))
			.expect_err("panic model unexpectedly passed")
		};
		let serial = panic_text(run(false));
		let parallel = panic_text(run(true));
		assert!(serial.contains(&seed.to_string()), "seed {seed}: {serial}");
		assert!(parallel.contains(&seed.to_string()), "seed {seed}: {parallel}");
	}
}

#[derive(Clone, Copy, Debug)]
struct PanicHistory {
	seed: u64,
	phase: u8,
}

impl ReplayHistory for PanicHistory {
	type Event = ();
	type Observation = ();

	fn events(&self, _: &[()], _: &(), out: &mut Vec<()>) {
		if self.phase == 0 {
			panic!("fuzz history events seed {} phase {}", self.seed, self.phase);
		}
		if self.phase != 3 {
			out.push(());
		}
	}

	fn replay(&self, _: &[()], _: &mut ReplayRules) -> Result<(), Disabled> {
		if self.phase == 1 {
			panic!("fuzz history replay seed {} phase {}", self.seed, self.phase);
		}
		Ok(())
	}

	fn invariant(&self, _: &()) -> Result<(), &'static str> {
		if self.phase == 2 {
			panic!("fuzz history invariant seed {} phase {}", self.seed, self.phase);
		}
		Ok(())
	}

	fn quiet(&self, _: &()) -> Result<(), &'static str> {
		if self.phase == 3 {
			panic!("fuzz history quiet seed {} phase {}", self.seed, self.phase);
		}
		Ok(())
	}
}

#[test]
#[ignore = "run the configurable batch with just fuzz-smoke"]
fn panic_history_fuzz_smoke_matches_serial_and_parallel() {
	for index in 0..seed_count().min(32) {
		let seed = seed_base().wrapping_add(index as u64);
		for phase in 0..4 {
			let run = |parallel| {
				std::panic::catch_unwind(AssertUnwindSafe(|| {
					let search = native_history(NativeModel(PanicHistory { seed, phase })).up_to(1);
					if parallel {
						drop(search.threads(2).check());
					} else {
						drop(search.check());
					}
				}))
				.expect_err("panic history unexpectedly passed")
			};
			let serial = panic_text(run(false));
			let parallel = panic_text(run(true));
			let marker = format!("seed {seed} phase {phase}");
			assert!(serial.contains(&marker), "{marker}: {serial}");
			assert!(parallel.contains(&marker), "{marker}: {parallel}");
		}
	}
}
