//! Three tasks contending on a 1-permit async semaphore, one of which may be cancelled at any await:
//! the correct semaphore of `examples/async_tasks.rs`, which explains it, without its regression.
//! klaw polls the futures themselves, so neither TLC nor Stateright has a counterpart to time.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::future::{Future, poll_fn};
use std::pin::Pin;
use std::rc::Rc;
use std::task::{Context, Poll, Waker};

pub mod keyed;

use klaw::{Disabled, History, HistoryStep, Rules, TaskStep, Tasks, Transition};

struct Waiter {
	id: usize,
	waker: Waker,
}

struct SemInner {
	permits: usize,
	next_waiter: usize,
	waiters: VecDeque<Waiter>,
}

#[derive(Clone)]
struct Semaphore(Rc<RefCell<SemInner>>);

impl Semaphore {
	fn new(permits: usize) -> Self {
		Self(Rc::new(RefCell::new(SemInner {
			permits,
			next_waiter: 0,
			waiters: VecDeque::new(),
		})))
	}

	fn acquire(&self) -> Acquire {
		Acquire {
			sem: self.clone(),
			waiter_id: None,
			acquired: false,
		}
	}

	fn release(&self) {
		let waker = {
			let mut inner = self.0.borrow_mut();
			inner.permits += 1;
			inner.waiters.pop_front().map(|w| w.waker)
		};
		if let Some(waker) = waker {
			waker.wake();
		}
	}
}

struct Permit(Semaphore);

impl Drop for Permit {
	fn drop(&mut self) {
		self.0.release();
	}
}

struct Acquire {
	sem: Semaphore,
	/// `Some(id)` once this future has parked in `waiters`.
	waiter_id: Option<usize>,
	acquired: bool,
}

impl Future for Acquire {
	type Output = Permit;

	fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Permit> {
		let this = self.get_mut();
		let mut inner = this.sem.0.borrow_mut();
		if inner.permits > 0 {
			inner.permits -= 1;
			if let Some(id) = this.waiter_id.take() {
				inner.waiters.retain(|w| w.id != id);
			}
			this.acquired = true;
			return Poll::Ready(Permit(this.sem.clone()));
		}
		if let Some(id) = this.waiter_id {
			if let Some(slot) = inner.waiters.iter_mut().find(|w| w.id == id) {
				slot.waker.clone_from(cx.waker());
			} else {
				inner.waiters.push_back(Waiter {
					id,
					waker: cx.waker().clone(),
				});
			}
		} else {
			let id = inner.next_waiter;
			inner.next_waiter += 1;
			this.waiter_id = Some(id);
			inner.waiters.push_back(Waiter {
				id,
				waker: cx.waker().clone(),
			});
		}
		Poll::Pending
	}
}

impl Drop for Acquire {
	fn drop(&mut self) {
		if self.acquired {
			return;
		}
		let Some(id) = self.waiter_id.take() else {
			return;
		};
		let next = {
			let mut inner = self.sem.0.borrow_mut();
			let before = inner.waiters.len();
			inner.waiters.retain(|w| w.id != id);
			let was_popped = inner.waiters.len() == before;
			// If we were already popped and woken (and never took the permit), pass the wakeup on.
			if was_popped && inner.permits > 0 {
				inner.waiters.pop_front().map(|w| w.waker)
			} else {
				None
			}
		};
		if let Some(waker) = next {
			waker.wake();
		}
	}
}

async fn yield_once() {
	let mut yielded = false;
	poll_fn(|cx| {
		if yielded {
			Poll::Ready(())
		} else {
			yielded = true;
			cx.waker().wake_by_ref();
			Poll::Pending
		}
	})
	.await;
}

pub struct Observed {
	sem: Semaphore,
	tasks: Tasks<'static>,
	permits: usize,
}

impl Observed {
	/// `count` tasks, each to take the permit, yield once, and give it back.
	fn new(count: usize) -> Self {
		let sem = Semaphore::new(1);
		let mut tasks = Tasks::new();
		for _ in 0..count {
			let sem = sem.clone();
			tasks.spawn(async move {
				let _permit = sem.acquire().await;
				yield_once().await;
			});
		}
		Self { sem, tasks, permits: 1 }
	}

	fn apply(&mut self, event: TaskStep) -> Result<(), Disabled> {
		self.tasks.apply(event)?;
		self.permits = self.sem.0.borrow().permits;
		Ok(())
	}
}

/// Three tasks each take the permit, yield once, and give it back.
pub struct Model;

impl History for Model {
	type Event = TaskStep;
	type State = Observed;

	fn init(&self, _: &mut Rules) -> Observed {
		Observed::new(3)
	}

	fn events(&self, _: &[TaskStep], obs: &Observed, out: &mut Vec<TaskStep>) {
		// Allow at most one cancellation per history so depth stays small while hitting every
		// cancel point, including cancelling a waiter right after it is woken.
		obs.tasks.offer_with_cancels(1, out);
	}

	fn step(&self, mut state: Observed, event: &TaskStep, cx: HistoryStep<'_, Observed>) -> Transition {
		if state.apply(*event).is_err() {
			return cx.refuse();
		}
		cx.accept(state)
	}

	fn invariant(&self, obs: &Observed) -> Result<(), &'static str> {
		if obs.permits > 1 {
			return Err("PermitOverflow");
		}
		// Each waiter has exactly one queue entry, refreshed on every poll.
		if obs.tasks.stale_waker().is_some() {
			return Err("StaleWaker");
		}
		// No external event can wake a parked task here, so a stuck pool is a lost wakeup.
		obs.tasks.check_stuck()
	}

	fn quiet(&self, obs: &Observed) -> Result<(), &'static str> {
		obs.tasks.check_settled()?;
		if obs.permits != 1 {
			return Err("LeakedPermit");
		}
		Ok(())
	}
}

/// The most events any history holds.
pub const DEPTH: usize = 9;
