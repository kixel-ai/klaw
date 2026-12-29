//! Real futures waiting on an async semaphore, polled and cancelled in every order, as in
//! `examples/async_tasks.rs`.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::future::{Future, poll_fn};
use std::pin::Pin;
use std::rc::Rc;
use std::task::{Context, Poll, Waker};

use klaw::{History, HistoryStep, Rules, TaskStep, Tasks, Transition};

use crate::catalog::Model;
use crate::driver::{Driver, MAX_HISTORIES};
use crate::trace::{self, Diff};

pub(crate) const MODEL: Model = Model {
	id: "semaphore",
	title: "Async semaphore",
	about: "Three Rust futures share one permit, and cancelling one must never strand another.",
	bug: "A cancelled waiter takes its wakeup with it.",
	fix: "Dropping a woken waiter wakes the next in line.",
	unit: "histories",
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
struct Turn(TaskStep);

impl std::fmt::Debug for Turn {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		match self.0 {
			TaskStep::Poll(id) => write!(f, "poll {id}"),
			TaskStep::Cancel(id) => write!(f, "cancel {id}"),
		}
	}
}

/// What every task and the semaphore are doing.
struct Seen {
	semaphore: Semaphore,
	tasks: Tasks<'static>,
	permits: usize,
	waiting: Vec<usize>,
	forwarded: bool,
}

impl Seen {
	fn diff(&self, next: &Self) -> Diff {
		let mut diff = Diff::default();
		diff.field("permits", self.permits, next.permits);
		for i in 0..self.waiting.len().max(next.waiting.len()) {
			diff.item(format_args!("waiting[{i}]"), self.waiting.get(i), next.waiting.get(i));
		}
		diff
	}
}

/// Tasks that each take the permit, yield once, and give it back.
#[derive(Clone, Copy)]
struct Contention {
	fixed: bool,
}

impl Contention {
	fn initial(&self) -> Seen {
		let semaphore = Semaphore(Rc::new(RefCell::new(Shared {
			fixed: self.fixed,
			permits: 1,
			next_id: 0,
			waiters: VecDeque::new(),
			forwarded: false,
		})));
		let mut tasks = Tasks::new();
		for _ in 0..3 {
			tasks.spawn(work(semaphore.clone()));
		}
		Seen {
			semaphore,
			tasks,
			permits: 1,
			waiting: Vec::new(),
			forwarded: false,
		}
	}

	fn refresh(state: &mut Seen) {
		let shared = state.semaphore.0.borrow();
		state.permits = shared.permits;
		state.waiting = shared.waiters.iter().map(|waiter| waiter.id).collect();
		state.forwarded = shared.forwarded;
	}

	fn observe(&self, prefix: &[Turn]) -> Seen {
		let mut state = self.initial();
		for turn in prefix {
			state.tasks.apply(turn.0).expect("a recorded history replays");
			Self::refresh(&mut state);
		}
		state
	}
}

impl History for Contention {
	type Event = Turn;
	type State = Seen;

	fn init(&self, _: &mut Rules) -> Seen {
		self.initial()
	}

	fn events(&self, history: &[Turn], seen: &Seen, out: &mut Vec<Turn>) {
		seen.tasks
			.offer_cancels_into(history, 1, |turn| Some(turn.0), Turn, out);
	}

	fn step(&self, mut state: Seen, event: &Turn, cx: HistoryStep<'_, Seen>) -> Transition {
		if state.tasks.apply(event.0).is_err() {
			return cx.refuse();
		}
		Self::refresh(&mut state);
		cx.accept(state)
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

fn run(fixed: bool, driver: &Driver<'_>) -> String {
	let model = Contention { fixed };
	// A woken task can lose the permit and park again. Require every history to end by turn nine.
	let result = if fixed {
		let search = klaw::history(model)
			.max_depth(9)
			.max_histories(MAX_HISTORIES)
			.on_progress(driver.watch())
			.cover_quiet("every task finishes", |_, seen| seen.tasks.all_done())
			.cover_quiet("a cancelled waiter passes its wakeup on", |_, seen| seen.forwarded);
		if cfg!(test) {
			search.audit().check()
		} else {
			search.check()
		}
	} else {
		let search = klaw::history(model)
			.max_depth(9)
			.max_histories(MAX_HISTORIES)
			.on_progress(driver.watch());
		if cfg!(test) {
			search.audit().check()
		} else {
			search.check()
		}
	};
	trace::json(driver.elapsed_ms(), &result, |events| {
		// History checks keep just the events. Advance each prefix to see the queue and tasks.
		let observe = |prefix: &[Turn]| model.observe(prefix);
		let mut before = observe(&[]);
		let mut steps = vec![trace::step(0, None, &[], Diff::default(), Some(&before.tasks))];
		for (i, event) in events.iter().enumerate() {
			let after = observe(&events[..=i]);
			steps.push(trace::step(
				i + 1,
				Some(event),
				&[],
				before.diff(&after),
				Some(&after.tasks),
			));
			before = after;
		}
		steps
	})
}
