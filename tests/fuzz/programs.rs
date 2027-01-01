//! Random programs of tasks that wait on flags, set them, and keep or lose each other's wakers, run
//! on [`Tasks`] and on a model of it that holds no future or waker.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashSet, VecDeque};
use std::future::poll_fn;
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::rc::Rc;
use std::task::{Context, Poll, Waker};

use klaw::history::{HistoryStep, Rules};
use klaw::{Error, History, Report, TaskId, TaskState, Tasks, Transition, history};

use super::{Draw, fuzz, seed_count, task_id};

const FLAGS: usize = 2;

/// What a task does next, by flag.
#[derive(Clone, Copy, Debug)]
enum Op {
	/// Wait until it is set, keeping the latest waker.
	Wait(usize),
	/// Wait, but keep the first waker kept for as long as it is there, as if they never changed.
	WaitOnce(usize),
	/// Wait, keeping no waker.
	Forget(usize),
	/// Set it, waking every waker kept.
	Set(usize),
	/// Set it, waking none.
	SetAlone(usize),
	/// Drop every waker kept.
	Drop(usize),
	/// Wake itself, then stop until polled again.
	Yield,
}

#[derive(Clone, Debug)]
struct Program {
	tasks: Vec<Vec<Op>>,
	background: Vec<bool>,
	/// Which rules apply beyond every task having settled when nothing can happen.
	lost: bool,
	stale: bool,
	/// How many tasks may be cancelled, and polls nothing asked for.
	cancels: usize,
	spurious: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Event {
	Poll(usize),
	Cancel(usize),
	Spurious(usize),
	/// Wake the wakers kept for a flag, without taking them or setting it.
	Wake(usize),
}

impl Program {
	fn new(next: &mut Draw) -> Self {
		let tasks = 2 + next(2) as usize;
		let op = |next: &mut Draw| {
			let flag = next(FLAGS as u64) as usize;
			match next(12) {
				0..=3 => Op::Wait(flag),
				4 => Op::WaitOnce(flag),
				5 => Op::Forget(flag),
				6..=8 => Op::Set(flag),
				9 => Op::SetAlone(flag),
				10 => Op::Drop(flag),
				_ => Op::Yield,
			}
		};
		Self {
			tasks: (0..tasks)
				.map(|_| (0..1 + next(3)).map(|_| op(next)).collect())
				.collect(),
			background: (0..tasks).map(|_| next(5) == 0).collect(),
			lost: next(3) == 0,
			stale: next(3) == 0,
			cancels: next(3) as usize,
			spurious: next(3) as usize,
		}
	}

	/// Everything that might happen, most of which a history must refuse.
	fn events(&self) -> impl Iterator<Item = Event> + use<> {
		let tasks = self.tasks.len();
		let of = move |event: fn(usize) -> Event| (0..tasks).map(event);
		of(Event::Poll)
			.chain(of(Event::Cancel))
			.chain(of(Event::Spurious))
			.chain((0..FLAGS).map(Event::Wake))
	}
}

/// What the tasks share: the flags, and the waker each task keeps for each.
#[derive(Default)]
struct Shared {
	set: [Cell<bool>; FLAGS],
	kept: [RefCell<BTreeMap<usize, Waker>>; FLAGS],
}

impl Shared {
	fn run(&self, task: usize, ops: &[Op], at: &mut usize, cx: &Context<'_>) -> Poll<()> {
		while let Some(&op) = ops.get(*at) {
			match op {
				Op::Wait(flag) | Op::WaitOnce(flag) | Op::Forget(flag) if !self.set[flag].get() => {
					let mut kept = self.kept[flag].borrow_mut();
					match op {
						Op::Wait(_) => drop(kept.insert(task, cx.waker().clone())),
						Op::WaitOnce(_) => drop(kept.entry(task).or_insert_with(|| cx.waker().clone())),
						_ => {}
					}
					return Poll::Pending;
				}
				Op::Wait(_) | Op::WaitOnce(_) | Op::Forget(_) => {}
				Op::Set(flag) => {
					self.set[flag].set(true);
					self.kept[flag].take().into_values().for_each(Waker::wake);
				}
				Op::SetAlone(flag) => self.set[flag].set(true),
				Op::Drop(flag) => drop(self.kept[flag].take()),
				Op::Yield => {
					cx.waker().wake_by_ref();
					*at += 1;
					return Poll::Pending;
				}
			}
			*at += 1;
		}
		Poll::Ready(())
	}
}

/// The pool and what its tasks share, with the model in step.
struct Live {
	tasks: Tasks<'static>,
	shared: Rc<Shared>,
	model: Model,
}

/// What a pool can be asked about its tasks.
#[derive(Debug, PartialEq, Eq)]
struct Answers {
	states: Vec<TaskState>,
	stale: Vec<bool>,
	orphaned: Vec<bool>,
	background: Vec<bool>,
	ready: Vec<usize>,
	active: Vec<usize>,
	first_stale: Option<usize>,
	first_orphaned: Option<usize>,
	stuck: bool,
	settled: bool,
	done: bool,
}

impl Live {
	fn new(program: &Program) -> Self {
		let shared = Rc::new(Shared::default());
		let mut tasks = Tasks::new();
		for (task, ops) in program.tasks.iter().enumerate() {
			let (ops, shared, mut at) = (ops.clone(), shared.clone(), 0);
			let future = poll_fn(move |cx| shared.run(task, &ops, &mut at, cx));
			let handle = if program.background[task] {
				tasks.spawn_background(future)
			} else {
				tasks.spawn(future)
			};
			assert_eq!(handle.id(), task_id(task));
		}
		Self {
			tasks,
			shared,
			model: Model::new(program),
		}
	}

	/// Whether `event` can happen, having done so.
	fn apply(&mut self, event: Event) -> bool {
		match event {
			Event::Poll(task) => self.tasks.poll(task_id(task)).is_ok(),
			Event::Cancel(task) => self.tasks.cancel(task_id(task)).is_ok(),
			Event::Spurious(task) => self.tasks.poll_spurious(task_id(task)).is_ok(),
			Event::Wake(flag) => {
				let kept = self.shared.kept[flag].borrow();
				kept.values().for_each(Waker::wake_by_ref);
				!kept.is_empty()
			}
		}
	}

	fn answers(&self) -> Answers {
		let tasks = &self.tasks;
		let each = |ask: &dyn Fn(TaskId) -> bool| tasks.ids().map(ask).collect();
		Answers {
			states: tasks.ids().map(|id| tasks.state(id).expect("spawned")).collect(),
			stale: each(&|id| tasks.is_stale_waker(id)),
			orphaned: each(&|id| tasks.is_orphaned(id)),
			background: each(&|id| tasks.is_background(id)),
			ready: tasks.ready().map(TaskId::index).collect(),
			active: tasks.active().map(TaskId::index).collect(),
			first_stale: tasks.stale_waker().map(TaskId::index),
			first_orphaned: tasks.orphaned().map(TaskId::index),
			stuck: tasks.check_stuck().is_err(),
			settled: tasks.check_settled().is_ok(),
			done: tasks.all_done(),
		}
	}
}

/// The pool as plain values. A waker is only whether the task has been polled since it was made.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Model {
	tasks: Vec<Task>,
	set: [bool; FLAGS],
	/// Whether the waker each task keeps for each flag, if any, is its latest.
	kept: [Vec<Option<bool>>; FLAGS],
	cancels: usize,
	spurious: usize,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Task {
	state: TaskState,
	at: usize,
	stale: bool,
	background: bool,
}

impl Model {
	fn new(program: &Program) -> Self {
		let task = |&background: &bool| Task {
			state: TaskState::Ready,
			at: 0,
			stale: false,
			background,
		};
		Self {
			tasks: program.background.iter().map(task).collect(),
			set: [false; FLAGS],
			kept: std::array::from_fn(|_| vec![None; program.tasks.len()]),
			cancels: program.cancels,
			spurious: program.spurious,
		}
	}

	fn wake(&mut self, flag: usize) {
		for (task, latest) in self.tasks.iter_mut().zip(&self.kept[flag]) {
			match latest {
				Some(true) if task.state == TaskState::Parked => task.state = TaskState::Ready,
				Some(false) => task.stale = true,
				_ => {}
			}
		}
	}

	fn poll(&mut self, program: &Program, task: usize) {
		self.tasks[task].state = TaskState::Parked;
		for latest in self.kept.iter_mut().filter_map(|kept| kept[task].as_mut()) {
			*latest = false;
		}
		loop {
			let at = self.tasks[task].at;
			match program.tasks[task].get(at) {
				Some(&Op::Wait(flag)) if !self.set[flag] => {
					self.kept[flag][task] = Some(true);
					return;
				}
				Some(&Op::WaitOnce(flag)) if !self.set[flag] => {
					self.kept[flag][task].get_or_insert(true);
					return;
				}
				Some(&Op::Forget(flag)) if !self.set[flag] => return,
				Some(Op::Wait(_) | Op::WaitOnce(_) | Op::Forget(_)) => {}
				Some(&Op::Set(flag)) => {
					self.set[flag] = true;
					self.wake(flag);
					self.kept[flag].fill(None);
				}
				Some(&Op::SetAlone(flag)) => self.set[flag] = true,
				Some(&Op::Drop(flag)) => self.kept[flag].fill(None),
				Some(Op::Yield) => {
					self.tasks[task].at += 1;
					self.tasks[task].state = TaskState::Ready;
					return;
				}
				None => {
					self.tasks[task].state = TaskState::Done;
					return;
				}
			}
			self.tasks[task].at += 1;
		}
	}

	/// Whether the model counts out what the pool would allow.
	fn spent(&self, event: Event) -> bool {
		match event {
			Event::Cancel(_) => self.cancels == 0,
			Event::Spurious(_) => self.spurious == 0,
			_ => false,
		}
	}

	fn next(&self, program: &Program, event: Event) -> Option<Self> {
		let active = |task: usize| matches!(self.tasks[task].state, TaskState::Ready | TaskState::Parked);
		if self.spent(event) {
			return None;
		}
		let mut next = self.clone();
		match event {
			Event::Poll(task) if self.tasks[task].state == TaskState::Ready => next.poll(program, task),
			Event::Cancel(task) if active(task) => {
				next.tasks[task].state = TaskState::Cancelled;
				next.cancels -= 1;
			}
			Event::Spurious(task) if active(task) => {
				next.poll(program, task);
				next.spurious -= 1;
			}
			Event::Wake(flag) if self.kept[flag].iter().any(Option::is_some) => next.wake(flag),
			_ => return None,
		}
		Some(next)
	}

	fn answers(&self) -> Answers {
		let is = |task: &Task, states: &[TaskState]| states.contains(&task.state);
		let all = |ask: &dyn Fn(usize, &Task) -> bool| -> Vec<bool> {
			self.tasks.iter().enumerate().map(|(i, task)| ask(i, task)).collect()
		};
		let which = |ask: &[bool]| -> Vec<usize> { (0..ask.len()).filter(|&i| ask[i]).collect() };
		let orphaned = all(&|i, task| {
			!task.background && is(task, &[TaskState::Parked]) && self.kept.iter().all(|kept| kept[i] != Some(true))
		});
		let stale = all(&|_, task| task.stale);
		let ready = which(&all(&|_, task| is(task, &[TaskState::Ready])));
		let must = |states: &[TaskState]| self.tasks.iter().all(|task| task.background || is(task, states));
		let settled = must(&[TaskState::Done, TaskState::Cancelled]);
		Answers {
			states: self.tasks.iter().map(|task| task.state).collect(),
			background: all(&|_, task| task.background),
			active: which(&all(&|_, task| is(task, &[TaskState::Ready, TaskState::Parked]))),
			first_stale: which(&stale).first().copied(),
			first_orphaned: which(&orphaned).first().copied(),
			stuck: orphaned.contains(&true) || !settled && ready.is_empty(),
			settled,
			done: must(&[TaskState::Done]),
			stale,
			orphaned,
			ready,
		}
	}
}

/// The rule that `answers` break, which the pool's and the model's must alike.
fn rule(program: &Program, answers: &Answers) -> Result<(), &'static str> {
	if program.stale && answers.first_stale.is_some() {
		Err("StaleWake")
	} else if program.lost && answers.stuck {
		Err("LostWakeup")
	} else {
		Ok(())
	}
}

impl History for &Program {
	type Event = Event;
	type State = Live;

	fn init(&self, _: &mut Rules) -> Live {
		let live = Live::new(self);
		assert_eq!(live.answers(), live.model.answers());
		live
	}

	fn events(&self, _: &[Event], _: &Live, out: &mut Vec<Event>) {
		out.extend(Program::events(self));
	}

	fn step(&self, mut live: Live, &event: &Event, cx: HistoryStep<'_, Live>) -> Transition {
		if live.model.spent(event) {
			return cx.refuse();
		}
		let next = live.model.next(self, event);
		assert_eq!(live.apply(event), next.is_some(), "{event:?} of {:?}", live.model);
		let Some(next) = next else {
			return cx.refuse();
		};
		live.model = next;
		assert_eq!(
			live.answers(),
			live.model.answers(),
			"after {event:?}: {:?}",
			live.model
		);
		cx.accept(live)
	}

	fn invariant(&self, live: &Live) -> Result<(), &'static str> {
		rule(self, &live.answers())
	}

	fn quiet(&self, live: &Live) -> Result<(), &'static str> {
		live.tasks.check_settled()
	}
}

#[derive(Debug, PartialEq, Eq)]
enum Ended {
	/// How many histories were kept, refused, and quiet, and the longest.
	Pass([usize; 4]),
	Broken(String, Vec<Event>),
}

fn ended(result: Result<Report<Vec<Event>>, Error<Vec<Event>>>) -> Ended {
	match result {
		Ok(report) => {
			let stats = report.stats;
			Ended::Pass([stats.distinct, stats.refused, stats.quiet, stats.depth])
		}
		Err(Error::Violation(violation)) => Ended::Broken(violation.rule.to_string(), violation.trace().clone()),
		Err(error) => panic!("no verdict: {error}"),
	}
}

/// What a search up to `depth` must end with, by the model alone, and every state it reaches. If
/// `keyed`, only the first history to each is kept.
fn expected(program: &Program, depth: usize, keyed: bool) -> (Ended, HashSet<Model>) {
	let mut queue = VecDeque::from([(Vec::new(), Model::new(program))]);
	let (mut counts, mut seen) = ([0; 4], HashSet::new());
	let mut quiet: Option<Vec<Event>> = None;
	while let Some((path, model)) = queue.pop_front() {
		// A history that stops breaks its rule after every history as long is reached.
		if let Some(quiet) = quiet.take_if(|quiet| quiet.len() < path.len()) {
			return (Ended::Broken("Unsettled".into(), quiet), seen);
		}
		if !seen.insert(model.clone()) && keyed {
			continue;
		}
		let answers = model.answers();
		if let Err(rule) = rule(program, &answers) {
			return (Ended::Broken(rule.into(), path), seen);
		}
		counts[0] += 1;
		counts[3] = path.len();
		if path.len() == depth {
			continue;
		}
		let mut stops = true;
		for event in program.events() {
			if let Some(next) = model.next(program, event) {
				queue.push_back(([&path[..], &[event]].concat(), next));
				stops = false;
			} else {
				counts[1] += 1;
			}
		}
		if stops {
			counts[2] += 1;
			if !answers.settled {
				quiet.get_or_insert(path);
			}
		}
	}
	match quiet {
		Some(quiet) => (Ended::Broken("Unsettled".into(), quiet), seen),
		None => (Ended::Pass(counts), seen),
	}
}

#[test]
#[ignore = "run the configurable batch with just fuzz-smoke"]
fn task_programs_fuzz_smoke() {
	// Each runs hundreds of histories, each from the start.
	let tally = fuzz(seed_count().div_ceil(8), |next, tally| {
		let program = Program::new(next);
		// Each event multiplies the histories by about six.
		let depth = [4, 1, 2, 2, 2, 2, 3][next(32).min(6) as usize];
		let mut count = |what: &str| tally.count(what);
		let run = AssertUnwindSafe(|| {
			let [(all, _), (keyed, seen)] = [false, true].map(|keyed| expected(&program, depth, keyed));
			count(match &all {
				Ended::Pass(_) => "pass",
				Ended::Broken(rule, _) => rule,
			});
			for model in &seen {
				let answers = model.answers();
				for (what, holds) in [
					("orphaned", answers.first_orphaned.is_some()),
					("stale", answers.first_stale.is_some()),
					("stuck", answers.stuck),
					("done", answers.done),
					("cancelled", answers.states.contains(&TaskState::Cancelled)),
					("spurious", model.spurious < program.spurious),
				] {
					if holds {
						count(what);
					}
				}
			}
			let search = || history(&program).up_to(depth);
			let by = |live: &Live| live.model.clone();
			for (way, (want, result)) in [
				(&all, search().check()),
				(&all, search().audit().check()),
				(&all, search().threads(2).check()),
				(&all, search().key(by).audit().check()),
				(&keyed, search().key(by).assume_sound().check()),
				(&keyed, search().threads(3).key(by).assume_sound().check()),
			]
			.into_iter()
			.enumerate()
			{
				assert_eq!(&ended(result), want, "way {way}");
			}
		});
		if let Err(panic) = catch_unwind(run) {
			eprintln!("up to {depth} of {program:?}");
			resume_unwind(panic);
		}
	});
	tally.covers(
		5,
		&[
			"pass",
			"StaleWake",
			"LostWakeup",
			"Unsettled",
			"orphaned",
			"stale",
			"stuck",
			"done",
			"cancelled",
			"spurious",
		],
	);
}
