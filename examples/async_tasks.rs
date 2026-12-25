//! Checking real Rust futures for cancel-safety and lost wakeups with [`klaw::history()`] and
//! [`klaw::tasks::Tasks`].
//!
//! Three tasks contend on a 1-permit async semaphore. When a waiter is woken and then cancelled
//! before its next poll, dropping its `Acquire` future must forward the wakeup to the next parked
//! waiter — otherwise the permit sits free while another task stays parked forever.
//!
//! Run with `cargo run --example async_tasks`.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::future::{Future, poll_fn};
use std::pin::Pin;
use std::rc::Rc;
use std::task::{Context, Poll, Waker};

use klaw::{Disabled, History, ReplayCx, TaskId, TaskState, TaskStep, Tasks};

struct Waiter {
	id: usize,
	waker: Waker,
}

struct SemInner {
	permits: usize,
	next_waiter: usize,
	waiters: VecDeque<Waiter>,
	forwarded_on_cancel: bool,
	forward_on_drop: bool,
}

#[derive(Clone)]
struct Semaphore(Rc<RefCell<SemInner>>);

impl Semaphore {
	fn new(permits: usize, forward_on_drop: bool) -> Self {
		Self(Rc::new(RefCell::new(SemInner {
			permits,
			next_waiter: 0,
			waiters: VecDeque::new(),
			forwarded_on_cancel: false,
			forward_on_drop,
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
			let next = if was_popped && inner.forward_on_drop && inner.permits > 0 {
				inner.waiters.pop_front().map(|w| w.waker)
			} else {
				None
			};
			if next.is_some() {
				inner.forwarded_on_cancel = true;
			}
			next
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

struct Observed {
	tasks: Tasks<'static>,
	permits: usize,
	forwarded_on_cancel: bool,
}

struct Model {
	forward_on_drop: bool,
}

impl History for Model {
	type Event = TaskStep;
	type Observation = Observed;

	fn events(&self, history: &[TaskStep], obs: &Observed, out: &mut Vec<TaskStep>) {
		// Allow at most one cancellation per history so depth stays small while hitting every
		// cancel point, including cancelling a waiter right after it is woken.
		obs.tasks.offer_with_cancels(history, 1, out);
	}

	fn replay(&self, history: &[TaskStep], _: &mut ReplayCx) -> Result<Observed, Disabled> {
		let sem = Semaphore::new(1, self.forward_on_drop);
		let mut tasks = Tasks::new();
		for _ in 0..3 {
			let sem = sem.clone();
			tasks.spawn(async move {
				let _permit = sem.acquire().await;
				yield_once().await;
			});
		}

		tasks.replay(history)?;

		let (permits, forwarded_on_cancel) = {
			let inner = sem.0.borrow();
			(inner.permits, inner.forwarded_on_cancel)
		};
		Ok(Observed {
			tasks,
			permits,
			forwarded_on_cancel,
		})
	}

	fn invariant(&self, obs: &Observed) -> Result<(), &'static str> {
		if obs.permits > 1 {
			return Err("PermitOverflow");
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

fn main() -> Result<(), Box<dyn std::error::Error>> {
	// Fixed implementation: prove no lost wakeups or permit leaks through every terminal history
	// (including quiet checks on the 7-step forwarding witness and 8-step cancellations).
	let covered = klaw::history(Model { forward_on_drop: true })
		.max_depth(9)
		.audit()
		.cover("all_done", |_, obs, _| obs.tasks.all_done())
		.cover("forwarded_on_cancel", |_, obs, _| {
			obs.forwarded_on_cancel && obs.tasks.is_settled()
		})
		.check()?;
	assert_eq!(covered.stats.refused, 0);
	println!(
		"Fixed semaphore passed {} histories (0 refused); forwarded-on-cancel witness: {:?}",
		covered.stats.distinct,
		covered.witness("forwarded_on_cancel").unwrap()
	);

	// Negative control: omitting wakeup forwarding strands the next queued waiter.
	let err = klaw::history(Model { forward_on_drop: false })
		.max_depth(9)
		.audit()
		.check()
		.unwrap_err();
	assert_eq!(err.rule(), Some("LostWakeup"));
	let broken = err.violation().unwrap();
	println!(
		"Buggy semaphore caught {} in {} steps: {:?}",
		broken.rule,
		broken.trace().len(),
		broken.trace()
	);
	assert_eq!(broken.trace().len(), 5);

	// Double-check the witness leaves a parked task while the permit is free.
	let obs = Model { forward_on_drop: false }
		.replay(broken.trace(), &mut ReplayCx::default())
		.unwrap();
	assert_eq!(obs.permits, 1);
	assert!(obs.tasks.is_stuck());
	let Some(&TaskStep::Cancel(cancelled)) = broken.trace().last() else {
		panic!("the lost wakeup must follow a cancellation");
	};
	assert_eq!(cancelled.index(), 1);
	assert_eq!(obs.tasks.state(cancelled), Some(TaskState::Cancelled));
	assert_eq!(obs.tasks.active().map(TaskId::index).collect::<Vec<_>>(), [2]);
	Ok(())
}
