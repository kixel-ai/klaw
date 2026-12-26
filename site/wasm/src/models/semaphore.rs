//! Real futures waiting on an async semaphore, polled and cancelled in every order, as in
//! `examples/async_tasks.rs`.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::future::{Future, poll_fn};
use std::pin::Pin;
use std::rc::Rc;
use std::task::{Context, Poll, Waker};

use klaw::{Disabled, History, ReplayCx, TaskId, TaskState, Tasks};
use klaw_trace::{Flow, Observed, tasks};

use crate::catalog::{Choice, Knob, Model, Request};
use crate::driver::{Driver, MAX_HISTORIES, stats};

pub(crate) const MODEL: Model = Model {
	id: "semaphore",
	title: "Async semaphore",
	about: "Real Rust futures share a semaphore with one permit. klaw polls them in every order, and cancels them at any await, as a timeout or select! would.",
	bug: "A waiter cancelled just after it was woken keeps the wakeup to itself.",
	fix: "Dropping a woken waiter wakes the next one in line.",
	unit: "histories",
	knobs: &[
		Knob {
			id: "waiters",
			label: "Waiters behind the holder",
			options: &[Choice::new("2", "2"), Choice::new("3", "3"), Choice::new("4", "4")],
			when: &[],
		},
		Knob {
			id: "cancels",
			label: "Cancellations",
			options: &[Choice::new("1", "1"), Choice::new("2", "2")],
			when: &[],
		},
		Knob {
			id: "spurious",
			label: "Spurious polls",
			options: &[Choice::new("0", "None"), Choice::new("1", "1")],
			when: &[],
		},
	],
	run,
};

struct Waiter {
	id: usize,
	waker: Waker,
}

struct Shared {
	fixed: bool,
	permits: usize,
	next_id: usize,
	waiters: VecDeque<Waiter>,
	/// Whether a cancelled waiter ever passed its wakeup on.
	forwarded: bool,
}

#[derive(Clone)]
struct Semaphore(Rc<RefCell<Shared>>);

// site:start
impl Semaphore {
	fn acquire(&self) -> Acquire {
		Acquire {
			semaphore: self.clone(),
			id: None,
			done: false,
		}
	}

	fn release(&self) {
		let mut shared = self.0.borrow_mut();
		shared.permits += 1;
		if let Some(waiter) = shared.waiters.pop_front() {
			waiter.waker.wake();
		}
	}
}

struct Acquire {
	semaphore: Semaphore,
	/// Its name in the line, once it has waited.
	id: Option<usize>,
	done: bool,
}

impl Future for Acquire {
	type Output = Permit;

	fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Permit> {
		let semaphore = self.semaphore.clone();
		let mut shared = semaphore.0.borrow_mut();
		let id = self.id.unwrap_or(shared.next_id);
		if shared.permits > 0 {
			shared.permits -= 1;
			shared.waiters.retain(|waiter| waiter.id != id);
			self.done = true;
			return Poll::Ready(Permit(semaphore.clone()));
		}
		if self.id.replace(id).is_none() {
			shared.next_id += 1;
		}
		let waker = cx.waker().clone();
		match shared.waiters.iter_mut().find(|waiter| waiter.id == id) {
			Some(waiter) => waiter.waker = waker,
			None => shared.waiters.push_back(Waiter { id, waker }),
		}
		Poll::Pending
	}
}

impl Drop for Acquire {
	fn drop(&mut self) {
		let (Some(id), false) = (self.id, self.done) else {
			return;
		};
		let mut shared = self.semaphore.0.borrow_mut();
		let before = shared.waiters.len();
		shared.waiters.retain(|waiter| waiter.id != id);
		// No longer in line, so it was woken and never took the permit.
		let woken = shared.waiters.len() == before && shared.permits > 0;
		// site:fix
		let forwards = woken && shared.fixed;
		if forwards && let Some(next) = shared.waiters.pop_front() {
			shared.forwarded = true;
			next.waker.wake();
		}
	}
}

async fn work(semaphore: Semaphore) {
	let _permit = semaphore.acquire().await;
	yield_now().await;
}
// site:end

struct Permit(Semaphore);

impl Drop for Permit {
	fn drop(&mut self) {
		self.0.release();
	}
}

async fn yield_now() {
	let mut yielded = false;
	poll_fn(|cx| {
		if std::mem::replace(&mut yielded, true) {
			return Poll::Ready(());
		}
		cx.waker().wake_by_ref();
		Poll::Pending
	})
	.await;
}

/// What the executor, or whatever cancels a task, does next.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Turn {
	Poll(TaskId),
	Cancel(TaskId),
	/// Poll a task that nothing woke, as an executor may.
	PollSpuriously(TaskId),
}

impl std::fmt::Debug for Turn {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		match self {
			Self::Poll(id) => write!(f, "poll {id}"),
			Self::Cancel(id) => write!(f, "cancel {id}"),
			Self::PollSpuriously(id) => write!(f, "poll {id} spuriously"),
		}
	}
}

/// What every task and the semaphore are doing.
struct Seen {
	tasks: Tasks<'static>,
	permits: usize,
	waiting: Vec<usize>,
	forwarded: bool,
}

/// The tasks have a picture of their own.
impl std::fmt::Debug for Seen {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		let states: Vec<_> = self.tasks.ids().filter_map(|id| self.tasks.state(id)).collect();
		f.debug_struct("Seen")
			.field("tasks", &states)
			.field("permits", &self.permits)
			.field("waiting", &self.waiting)
			.finish()
	}
}

/// Tasks that each take the permit, yield once, and give it back.
struct Contention {
	fixed: bool,
	tasks: usize,
	cancels: usize,
	spurious: usize,
}

impl History for Contention {
	type Event = Turn;
	type Observation = Seen;

	fn events(&self, history: &[Turn], seen: &Seen, out: &mut Vec<Turn>) {
		let taken = |which: fn(&Turn) -> bool| history.iter().filter(|turn| which(turn)).count();
		out.extend(seen.tasks.ready().map(Turn::Poll));
		if taken(|turn| matches!(turn, Turn::Cancel(_))) < self.cancels {
			out.extend(seen.tasks.active().map(Turn::Cancel));
		}
		if taken(|turn| matches!(turn, Turn::PollSpuriously(_))) < self.spurious {
			let parked = seen.tasks.active().filter(|&id| !seen.tasks.is_ready(id));
			out.extend(parked.map(Turn::PollSpuriously));
		}
	}

	fn replay(&self, history: &[Turn], _: &mut ReplayCx) -> Result<Seen, Disabled> {
		let semaphore = Semaphore(Rc::new(RefCell::new(Shared {
			fixed: self.fixed,
			permits: 1,
			next_id: 0,
			waiters: VecDeque::new(),
			forwarded: false,
		})));
		let mut tasks = Tasks::new();
		for _ in 0..self.tasks {
			tasks.spawn(work(semaphore.clone()));
		}
		for turn in history {
			match *turn {
				Turn::Poll(id) => drop(tasks.poll(id)?),
				Turn::Cancel(id) => tasks.cancel(id)?,
				Turn::PollSpuriously(id) => drop(tasks.poll_spurious(id)?),
			}
		}
		let shared = semaphore.0.borrow();
		Ok(Seen {
			tasks,
			permits: shared.permits,
			waiting: shared.waiters.iter().map(|waiter| waiter.id).collect(),
			forwarded: shared.forwarded,
		})
	}

	fn invariant(&self, seen: &Seen) -> Result<(), &'static str> {
		if seen.permits > 1 {
			return Err("PermitOverflow");
		}
		// Nothing outside the tasks can wake one, so if all are parked, a wakeup was lost.
		seen.tasks.check_stuck()
	}

	fn quiet(&self, seen: &Seen) -> Result<(), &'static str> {
		seen.tasks.check_settled()?;
		if seen.permits == 1 { Ok(()) } else { Err("LeakedPermit") }
	}
}

fn flow(before: &Seen, turn: &Turn, after: &Seen) -> Vec<Flow> {
	let semaphore = "semaphore";
	let (Turn::Poll(id) | Turn::Cancel(id) | Turn::PollSpuriously(id)) = *turn;
	let task = id.to_string();
	let mut flows = Vec::new();
	if matches!(turn, Turn::Cancel(_)) {
		flows.push(Flow::new(&task, &task, "cancelled").dropped());
	}
	if after.permits < before.permits {
		flows.push(Flow::new(semaphore, &task, "permit"));
	} else if after.permits > before.permits {
		flows.push(Flow::new(&task, semaphore, "release"));
	} else if after.waiting.len() > before.waiting.len() {
		flows.push(Flow::new(&task, semaphore, "wait"));
	}
	for other in after.tasks.ids().filter(|&other| other != id) {
		if before.tasks.state(other) == Some(TaskState::Parked) && after.tasks.is_ready(other) {
			flows.push(Flow::new(semaphore, other.to_string(), "wake"));
		}
	}
	flows
}

fn run(request: &Request, driver: &Driver<'_>) -> String {
	let model = || Contention {
		fixed: request.fixed,
		tasks: usize::from(request.number("waiters")) + 1,
		cancels: request.number("cancels").into(),
		spurious: request.number("spurious").into(),
	};
	// No history is this long: each task is polled a few times at most, and then is done.
	let mut search = klaw::history(model())
		.max_depth(64)
		.max_histories(MAX_HISTORIES)
		.on_progress(driver.watch());
	if request.fixed {
		search = search
			.cover_quiet("every task finishes", |_, seen| seen.tasks.all_done())
			.cover_quiet("a cancelled waiter passes its wakeup on", |_, seen| seen.forwarded);
	}
	if cfg!(test) {
		search = search.audit();
	}
	let result = search.check();
	let model = model();
	let seen = Observed::new(&model, &result);
	driver
		.finish(stats(&result, |report| report.stats), &seen, "async semaphore", "exact")
		.with_tasks(|seen| tasks::snapshot(&seen.tasks))
		.actors(["semaphore"])
		.with_flow(flow)
		.to_json()
}
