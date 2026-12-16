//! Single-threaded `std`-only polling harness for checking real Rust futures with [`klaw::history`](crate::history()).
//!
//! Each spawned future gets a coalescing [`Waker`]. Only woken tasks can be polled; cancelling a
//! task drops its future immediately so cancel-safety and lost-wakeup bugs surface under
//! exhaustive history replay without an async runtime.

use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::task::{Context, Poll, Wake, Waker};

use crate::Disabled;

/// Identifier of a task spawned into [`Tasks`], numbered from `0` in spawn order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TaskId(pub usize);

impl fmt::Display for TaskId {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		write!(f, "task {}", self.0)
	}
}

/// Lifecycle state of one task in [`Tasks`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TaskState {
	/// Active and woken: [`Tasks::poll`] will poll this future.
	Ready,
	/// Active and parked: [`Tasks::poll`] returns [`Disabled`] until its waker fires.
	Parked,
	/// Completed with `Poll::Ready`.
	Done,
	/// Dropped before completion via [`Tasks::cancel`].
	Cancelled,
}

/// One coalescing wakeup flag shared with a task's [`Waker`].
struct Signal(AtomicBool);

impl Signal {
	fn new_ready() -> Arc<Self> {
		Arc::new(Self(AtomicBool::new(true)))
	}

	fn is_ready(&self) -> bool {
		self.0.load(Ordering::Acquire)
	}

	fn take(&self) -> bool {
		self.0.swap(false, Ordering::AcqRel)
	}
}

impl Wake for Signal {
	fn wake(self: Arc<Self>) {
		self.0.store(true, Ordering::Release);
	}

	fn wake_by_ref(self: &Arc<Self>) {
		self.0.store(true, Ordering::Release);
	}
}

enum Slot<'a, T> {
	Active {
		future: Pin<Box<dyn Future<Output = T> + 'a>>,
		signal: Arc<Signal>,
		waker: Waker,
	},
	Done(T),
	Cancelled,
}

impl<T> Slot<'_, T> {
	fn state(&self) -> TaskState {
		match self {
			Self::Active { signal, .. } if signal.is_ready() => TaskState::Ready,
			Self::Active { .. } => TaskState::Parked,
			Self::Done(_) => TaskState::Done,
			Self::Cancelled => TaskState::Cancelled,
		}
	}
}

/// Deterministic, single-threaded pool of pinned futures for [`History`](crate::History) models.
///
/// Spawned tasks start [`TaskState::Ready`] and transition between [`TaskState::Ready`],
/// [`TaskState::Parked`], [`TaskState::Done`], and [`TaskState::Cancelled`] as the model polls
/// or cancels them. Futures need not be `Send`.
///
/// ```
/// use std::task::Poll;
/// use klaw::tasks::{TaskState, Tasks};
///
/// let mut tasks = Tasks::new();
/// let id = tasks.spawn(async { 42u32 });
/// assert_eq!(tasks.state(id), Some(TaskState::Ready));
/// assert_eq!(tasks.poll(id), Ok(Poll::Ready(&42)));
/// assert_eq!(tasks.state(id), Some(TaskState::Done));
/// assert_eq!(tasks.output(id), Some(&42));
/// assert!(tasks.all_done());
/// ```
pub struct Tasks<'a, T = ()> {
	slots: Vec<Slot<'a, T>>,
}

impl<T> Default for Tasks<'_, T> {
	fn default() -> Self {
		Self::new()
	}
}

impl<T> fmt::Debug for Tasks<'_, T> {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		let mut map = f.debug_map();
		for (index, slot) in self.slots.iter().enumerate() {
			map.entry(&TaskId(index), &slot.state());
		}
		map.finish()
	}
}

impl<'a, T> Tasks<'a, T> {
	/// Create an empty task pool.
	pub fn new() -> Self {
		Self { slots: Vec::new() }
	}

	/// Pin `future` in the pool, marked [`TaskState::Ready`] for its initial poll.
	pub fn spawn(&mut self, future: impl Future<Output = T> + 'a) -> TaskId {
		let id = TaskId(self.slots.len());
		let signal = Signal::new_ready();
		let waker = Waker::from(Arc::clone(&signal));
		self.slots.push(Slot::Active {
			future: Box::pin(future),
			signal,
			waker,
		});
		id
	}

	/// Poll a [`TaskState::Ready`] task once with its own [`Waker`].
	///
	/// Clears the task's wakeup flag before polling so a future that wakes itself during `poll`
	/// stays [`TaskState::Ready`]. Returns [`Disabled`] if `id` is parked, done, cancelled, or
	/// not spawned.
	pub fn poll(&mut self, id: TaskId) -> Result<Poll<&T>, Disabled> {
		let Some(slot) = self.slots.get_mut(id.0) else {
			return Err(Disabled);
		};
		let Slot::Active { future, signal, waker } = slot else {
			return Err(Disabled);
		};
		if !signal.take() {
			return Err(Disabled);
		}
		let mut cx = Context::from_waker(waker);
		match future.as_mut().poll(&mut cx) {
			Poll::Pending => Ok(Poll::Pending),
			Poll::Ready(output) => {
				*slot = Slot::Done(output);
				let Slot::Done(output) = slot else {
					unreachable!("slot was just set to Done");
				};
				Ok(Poll::Ready(output))
			}
		}
	}

	/// Drop an active task's future immediately and mark it [`TaskState::Cancelled`].
	///
	/// Returns [`Disabled`] if `id` is already done, cancelled, or not spawned.
	pub fn cancel(&mut self, id: TaskId) -> Result<(), Disabled> {
		let Some(slot) = self.slots.get_mut(id.0) else {
			return Err(Disabled);
		};
		if !matches!(slot, Slot::Active { .. }) {
			return Err(Disabled);
		}
		*slot = Slot::Cancelled;
		Ok(())
	}

	/// Current lifecycle state of `id`, or `None` if `id` was not spawned in this pool.
	pub fn state(&self, id: TaskId) -> Option<TaskState> {
		self.slots.get(id.0).map(Slot::state)
	}

	/// Output of a [`TaskState::Done`] task.
	pub fn output(&self, id: TaskId) -> Option<&T> {
		match self.slots.get(id.0) {
			Some(Slot::Done(output)) => Some(output),
			_ => None,
		}
	}

	/// Total number of tasks spawned into this pool.
	pub fn len(&self) -> usize {
		self.slots.len()
	}

	/// Whether no tasks have been spawned into this pool.
	pub fn is_empty(&self) -> bool {
		self.slots.is_empty()
	}

	/// Whether `id` is currently [`TaskState::Ready`].
	pub fn is_ready(&self, id: TaskId) -> bool {
		self.state(id) == Some(TaskState::Ready)
	}

	/// Whether `id` is still active ([`TaskState::Ready`] or [`TaskState::Parked`]).
	pub fn is_active(&self, id: TaskId) -> bool {
		matches!(self.state(id), Some(TaskState::Ready | TaskState::Parked))
	}

	/// Every [`TaskState::Ready`] task, in spawn order.
	pub fn ready(&self) -> impl Iterator<Item = TaskId> + '_ {
		self.slots
			.iter()
			.enumerate()
			.filter(|(_, slot)| slot.state() == TaskState::Ready)
			.map(|(index, _)| TaskId(index))
	}

	/// Every active task ([`TaskState::Ready`] or [`TaskState::Parked`]), in spawn order.
	pub fn active(&self) -> impl Iterator<Item = TaskId> + '_ {
		self.slots
			.iter()
			.enumerate()
			.filter(|(_, slot)| matches!(slot, Slot::Active { .. }))
			.map(|(index, _)| TaskId(index))
	}

	/// Whether every spawned task is [`TaskState::Done`] or [`TaskState::Cancelled`].
	pub fn is_settled(&self) -> bool {
		self.active().next().is_none()
	}

	/// Whether at least one task is parked and none are ready (a lost wakeup or deadlock).
	///
	/// Check this in [`History::invariant`](crate::History::invariant) when no external event can
	/// wake a parked task. If your model also offers [`Tasks::cancel`] for parked tasks, checking
	/// only [`History::quiet`](crate::History::quiet) will miss lost wakeups because cancelling the
	/// stuck task keeps the history non-terminal.
	pub fn is_stuck(&self) -> bool {
		!self.is_settled() && self.ready().next().is_none()
	}

	/// Whether every spawned task ran to [`TaskState::Done`].
	pub fn all_done(&self) -> bool {
		self.slots.iter().all(|slot| matches!(slot, Slot::Done(_)))
	}
}

#[cfg(test)]
mod test {
	use std::cell::{Cell, RefCell};
	use std::future::poll_fn;
	use std::rc::Rc;
	use std::task::Poll;

	use super::*;
	use crate::{History, history};

	#[test]
	fn self_wake_keeps_task_ready() {
		let mut tasks = Tasks::new();
		let mut polls = 0u8;
		let id = tasks.spawn(poll_fn(move |cx| {
			polls += 1;
			match polls {
				1 => {
					cx.waker().wake_by_ref();
					Poll::Pending
				}
				2 => {
					#[expect(clippy::waker_clone_wake, reason = "exercises Wake::wake by value")]
					cx.waker().clone().wake();
					Poll::Pending
				}
				_ => Poll::Ready(polls),
			}
		}));

		assert_eq!(tasks.state(id), Some(TaskState::Ready));
		assert_eq!(tasks.poll(id), Ok(Poll::Pending));
		assert_eq!(tasks.state(id), Some(TaskState::Ready));
		assert_eq!(tasks.poll(id), Ok(Poll::Pending));
		assert_eq!(tasks.state(id), Some(TaskState::Ready));
		assert_eq!(tasks.poll(id), Ok(Poll::Ready(&3)));
		assert_eq!(tasks.state(id), Some(TaskState::Done));
		assert_eq!(tasks.output(id), Some(&3));
		assert_eq!(tasks.poll(id), Err(Disabled));
		assert_eq!(tasks.cancel(id), Err(Disabled));
	}

	#[test]
	fn cross_task_wake_and_stuck_detection() {
		let waiter: Rc<RefCell<Option<Waker>>> = Rc::default();
		let ready_flag = Rc::new(Cell::new(false));

		let mut tasks = Tasks::new();
		assert!(tasks.is_empty());
		assert!(tasks.is_settled());
		assert!(!tasks.is_stuck());

		let w = Rc::clone(&waiter);
		let r = Rc::clone(&ready_flag);
		let consumer = tasks.spawn(poll_fn(move |cx| {
			if r.get() {
				Poll::Ready("done")
			} else {
				*w.borrow_mut() = Some(cx.waker().clone());
				Poll::Pending
			}
		}));

		let w = Rc::clone(&waiter);
		let r = Rc::clone(&ready_flag);
		let producer = tasks.spawn(poll_fn(move |_| {
			r.set(true);
			if let Some(waker) = w.borrow_mut().take() {
				waker.wake();
			}
			Poll::Ready("sent")
		}));

		assert_eq!(tasks.len(), 2);
		assert_eq!(tasks.ready().collect::<Vec<_>>(), [consumer, producer]);
		assert_eq!(tasks.active().collect::<Vec<_>>(), [consumer, producer]);

		// Consumer parks and cannot be re-polled until woken.
		assert_eq!(tasks.poll(consumer), Ok(Poll::Pending));
		assert_eq!(tasks.state(consumer), Some(TaskState::Parked));
		assert_eq!(tasks.poll(consumer), Err(Disabled));
		assert!(!tasks.is_stuck());

		// Producer wakes consumer and finishes.
		assert_eq!(tasks.poll(producer), Ok(Poll::Ready(&"sent")));
		assert_eq!(tasks.state(consumer), Some(TaskState::Ready));
		assert_eq!(tasks.ready().collect::<Vec<_>>(), [consumer]);

		// Consumer completes; waking a stale waker does not resurrect it.
		assert_eq!(tasks.poll(consumer), Ok(Poll::Ready(&"done")));
		assert!(tasks.all_done());
		assert!(tasks.is_settled());
		assert!(!tasks.is_stuck());
	}

	#[test]
	fn wake_after_done_or_cancel_is_ignored() {
		let saved: Rc<RefCell<Option<Waker>>> = Rc::default();
		let mut tasks = Tasks::new();

		let s = Rc::clone(&saved);
		let done_id = tasks.spawn(poll_fn(move |cx| {
			*s.borrow_mut() = Some(cx.waker().clone());
			Poll::Ready(())
		}));
		assert_eq!(tasks.poll(done_id), Ok(Poll::Ready(&())));
		saved.borrow_mut().take().unwrap().wake();
		assert_eq!(tasks.state(done_id), Some(TaskState::Done));
		assert!(!tasks.is_ready(done_id));
		assert_eq!(tasks.poll(done_id), Err(Disabled));

		let s = Rc::clone(&saved);
		let cancel_id = tasks.spawn(poll_fn(move |cx| {
			*s.borrow_mut() = Some(cx.waker().clone());
			Poll::Pending
		}));
		assert_eq!(tasks.poll(cancel_id), Ok(Poll::Pending));
		assert!(tasks.is_stuck());
		assert_eq!(tasks.cancel(cancel_id), Ok(()));
		assert_eq!(tasks.state(cancel_id), Some(TaskState::Cancelled));
		assert!(tasks.is_settled());
		assert!(!tasks.all_done());
		assert!(!tasks.is_stuck());
		assert_eq!(tasks.cancel(cancel_id), Err(Disabled));

		saved.borrow_mut().take().unwrap().wake();
		assert_eq!(tasks.state(cancel_id), Some(TaskState::Cancelled));
		assert!(!tasks.is_ready(cancel_id));
		assert_eq!(tasks.poll(cancel_id), Err(Disabled));
	}

	#[test]
	fn cancel_drops_future_immediately_and_can_wake_peers() {
		struct WakeOnDrop {
			dropped: Rc<Cell<bool>>,
			peer: Rc<RefCell<Option<Waker>>>,
		}
		impl Drop for WakeOnDrop {
			fn drop(&mut self) {
				self.dropped.set(true);
				if let Some(waker) = self.peer.borrow_mut().take() {
					waker.wake();
				}
			}
		}

		let dropped = Rc::new(Cell::new(false));
		let peer: Rc<RefCell<Option<Waker>>> = Rc::default();

		let mut tasks = Tasks::new();
		let guard = WakeOnDrop {
			dropped: Rc::clone(&dropped),
			peer: Rc::clone(&peer),
		};
		let holder = tasks.spawn(async move {
			let _guard = guard;
			poll_fn::<(), _>(|_| Poll::Pending).await;
		});
		let p = Rc::clone(&peer);
		let d = Rc::clone(&dropped);
		let waiter = tasks.spawn(poll_fn(move |cx| {
			if d.get() {
				Poll::Ready(())
			} else {
				*p.borrow_mut() = Some(cx.waker().clone());
				Poll::Pending
			}
		}));

		assert_eq!(tasks.poll(holder), Ok(Poll::Pending));
		assert_eq!(tasks.poll(waiter), Ok(Poll::Pending));
		assert!(tasks.is_stuck());

		assert_eq!(tasks.cancel(holder), Ok(()));
		assert!(dropped.get());
		assert_eq!(tasks.state(waiter), Some(TaskState::Ready));
		assert!(!tasks.is_stuck());
		assert_eq!(tasks.poll(waiter), Ok(Poll::Ready(&())));
		assert!(tasks.is_settled());
		assert!(!tasks.all_done());
	}

	#[test]
	fn out_of_bounds_task_id_is_disabled() {
		let mut tasks: Tasks<'_> = Tasks::new();
		let ghost = TaskId(0);
		assert_eq!(ghost.0, 0);
		assert_eq!(ghost.to_string(), "task 0");
		assert_eq!(tasks.state(ghost), None);
		assert_eq!(tasks.output(ghost), None);
		assert!(!tasks.is_ready(ghost));
		assert!(!tasks.is_active(ghost));
		assert_eq!(tasks.poll(ghost), Err(Disabled));
		assert_eq!(tasks.cancel(ghost), Err(Disabled));
	}

	#[test]
	fn history_model_catches_lost_wakeup_on_cancel() {
		#[derive(Clone, Copy, Debug, PartialEq, Eq)]
		enum Op {
			Poll(TaskId),
			Cancel(TaskId),
		}

		struct LockModel {
			wake_on_drop: bool,
		}

		struct Lock {
			held: bool,
			waiter: Option<Waker>,
		}

		struct Guard {
			lock: Rc<RefCell<Lock>>,
			released: bool,
			wake_on_drop: bool,
		}

		impl Guard {
			fn release(mut self) {
				self.released = true;
				let mut lock = self.lock.borrow_mut();
				lock.held = false;
				if let Some(waker) = lock.waiter.take() {
					waker.wake();
				}
			}
		}

		impl Drop for Guard {
			fn drop(&mut self) {
				if self.released {
					return;
				}
				let mut lock = self.lock.borrow_mut();
				lock.held = false;
				if self.wake_on_drop
					&& let Some(waker) = lock.waiter.take()
				{
					waker.wake();
				}
			}
		}

		impl History for LockModel {
			type Event = Op;
			type Observation = Tasks<'static>;

			fn events(&self, _: &[Op], tasks: &Tasks<'static>, out: &mut Vec<Op>) {
				for id in tasks.ready() {
					out.push(Op::Poll(id));
				}
				for id in tasks.active() {
					out.push(Op::Cancel(id));
				}
			}

			fn replay(&self, history: &[Op]) -> Result<Tasks<'static>, Disabled> {
				let lock = Rc::new(RefCell::new(Lock {
					held: false,
					waiter: None,
				}));
				let wake_on_drop = self.wake_on_drop;
				let acquire = |lock: Rc<RefCell<Lock>>| async move {
					let guard = poll_fn(|cx| {
						let mut state = lock.borrow_mut();
						if !state.held {
							state.held = true;
							Poll::Ready(Guard {
								lock: Rc::clone(&lock),
								released: false,
								wake_on_drop,
							})
						} else {
							state.waiter = Some(cx.waker().clone());
							Poll::Pending
						}
					})
					.await;
					// Yield once while holding the lock so cancellation can hit mid-critical-section.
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
					guard.release();
				};

				let mut tasks = Tasks::new();
				tasks.spawn(acquire(Rc::clone(&lock)));
				tasks.spawn(acquire(lock));

				for &op in history {
					match op {
						Op::Poll(id) => {
							let _ = tasks.poll(id)?;
						}
						Op::Cancel(id) => tasks.cancel(id)?,
					}
				}
				Ok(tasks)
			}

			fn invariant(&self, tasks: &Tasks<'static>) -> Result<(), &'static str> {
				// No external event can wake a parked task here, so any stuck state is a lost
				// wakeup even though `Cancel` is still offered on active tasks.
				if tasks.is_stuck() { Err("LostWakeup") } else { Ok(()) }
			}

			fn quiet(&self, tasks: &Tasks<'static>) -> Result<(), &'static str> {
				if tasks.is_settled() { Ok(()) } else { Err("Unsettled") }
			}
		}

		// Fixed implementation: every poll/cancel interleaving settles with zero lost wakeups.
		let covered = history(LockModel { wake_on_drop: true }, 6)
			.audit()
			.cover("both_done", |_, t| t.all_done())
			.cover("cancel_wakes_peer", |_, t| {
				t.state(TaskId(0)) == Some(TaskState::Cancelled) && t.state(TaskId(1)) == Some(TaskState::Done)
			})
			.check()
			.unwrap();
		assert!(covered.witness("both_done").is_some());
		assert!(covered.witness("cancel_wakes_peer").is_some());
		assert_eq!(covered.stats.refused, 0);

		// Negative control: forgetting to wake on drop strands the waiting task.
		let err = history(LockModel { wake_on_drop: false }, 6)
			.audit()
			.check()
			.unwrap_err();
		assert_eq!(err.rule(), Some("LostWakeup"));
		assert_eq!(
			err.broken().unwrap().events,
			[Op::Poll(TaskId(0)), Op::Poll(TaskId(1)), Op::Cancel(TaskId(0))]
		);
	}
}
