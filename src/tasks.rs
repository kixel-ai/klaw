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

/// Whether a task must finish for [`Tasks::is_settled`] and [`Tasks::all_done`]; a ready background
/// task still counts as progress for [`Tasks::is_stuck`].
#[derive(Clone, Copy, PartialEq, Eq)]
enum Role {
	Foreground,
	Background,
}

struct Task<'a, T> {
	role: Role,
	slot: Slot<'a, T>,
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
/// Tasks from [`Tasks::spawn_background`] (such as connection drivers parked on I/O) are polled and
/// cancelled like any other, but only foreground tasks from [`Tasks::spawn`] must finish for
/// [`Tasks::is_settled`] and [`Tasks::all_done`].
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
	tasks: Vec<Task<'a, T>>,
}

impl<T> Default for Tasks<'_, T> {
	fn default() -> Self {
		Self::new()
	}
}

impl<T> fmt::Debug for Tasks<'_, T> {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		let mut map = f.debug_map();
		for (index, task) in self.tasks.iter().enumerate() {
			map.entry(&TaskId(index), &task.slot.state());
		}
		map.finish()
	}
}

impl<'a, T> Tasks<'a, T> {
	/// Create an empty task pool.
	pub fn new() -> Self {
		Self { tasks: Vec::new() }
	}

	/// Pin a foreground `future` in the pool, marked [`TaskState::Ready`] for its initial poll.
	pub fn spawn(&mut self, future: impl Future<Output = T> + 'a) -> TaskId {
		self.insert(Role::Foreground, Box::pin(future))
	}

	/// Pin a background `future` that may stay parked forever, such as a connection driver.
	///
	/// It is polled and cancelled like a [`Tasks::spawn`] task and counts as ready for
	/// [`Tasks::is_stuck`], but [`Tasks::is_settled`] and [`Tasks::all_done`] ignore it.
	pub fn spawn_background(&mut self, future: impl Future<Output = T> + 'a) -> TaskId {
		self.insert(Role::Background, Box::pin(future))
	}

	fn insert(&mut self, role: Role, future: Pin<Box<dyn Future<Output = T> + 'a>>) -> TaskId {
		let id = TaskId(self.tasks.len());
		let signal = Signal::new_ready();
		let waker = Waker::from(Arc::clone(&signal));
		self.tasks.push(Task {
			role,
			slot: Slot::Active { future, signal, waker },
		});
		id
	}

	fn slot(&self, id: TaskId) -> Option<&Slot<'a, T>> {
		self.tasks.get(id.0).map(|task| &task.slot)
	}

	fn slot_mut(&mut self, id: TaskId) -> Option<&mut Slot<'a, T>> {
		self.tasks.get_mut(id.0).map(|task| &mut task.slot)
	}

	fn foreground(&self) -> impl Iterator<Item = &Slot<'a, T>> {
		self.tasks
			.iter()
			.filter(|task| task.role == Role::Foreground)
			.map(|task| &task.slot)
	}

	/// Poll a [`TaskState::Ready`] task once with its own [`Waker`].
	///
	/// Clears the task's wakeup flag before polling so a future that wakes itself during `poll`
	/// stays [`TaskState::Ready`]. Returns [`Disabled`] if `id` is parked, done, cancelled, or
	/// not spawned.
	pub fn poll(&mut self, id: TaskId) -> Result<Poll<&T>, Disabled> {
		let Some(slot) = self.slot_mut(id) else {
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
		let Some(slot) = self.slot_mut(id) else {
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
		self.slot(id).map(Slot::state)
	}

	/// Output of a [`TaskState::Done`] task.
	pub fn output(&self, id: TaskId) -> Option<&T> {
		match self.slot(id) {
			Some(Slot::Done(output)) => Some(output),
			_ => None,
		}
	}

	/// Total number of tasks spawned into this pool.
	pub fn len(&self) -> usize {
		self.tasks.len()
	}

	/// Whether no tasks have been spawned into this pool.
	pub fn is_empty(&self) -> bool {
		self.tasks.is_empty()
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
		self.tasks
			.iter()
			.enumerate()
			.filter(|(_, task)| task.slot.state() == TaskState::Ready)
			.map(|(index, _)| TaskId(index))
	}

	/// Every active task ([`TaskState::Ready`] or [`TaskState::Parked`]), in spawn order.
	pub fn active(&self) -> impl Iterator<Item = TaskId> + '_ {
		self.tasks
			.iter()
			.enumerate()
			.filter(|(_, task)| matches!(task.slot, Slot::Active { .. }))
			.map(|(index, _)| TaskId(index))
	}

	/// Whether every foreground task is [`TaskState::Done`] or [`TaskState::Cancelled`].
	pub fn is_settled(&self) -> bool {
		self.foreground().all(|slot| !matches!(slot, Slot::Active { .. }))
	}

	/// Whether a foreground task is still active and no task, background included, is ready (a
	/// lost wakeup or deadlock).
	///
	/// Check this in [`History::invariant`](crate::History::invariant) when no external event can
	/// wake a parked task. If your model also offers [`Tasks::cancel`] for parked tasks, checking
	/// only [`History::quiet`](crate::History::quiet) will miss lost wakeups because cancelling the
	/// stuck task keeps the history non-terminal.
	pub fn is_stuck(&self) -> bool {
		!self.is_settled() && self.ready().next().is_none()
	}

	/// Whether every foreground task ran to [`TaskState::Done`].
	pub fn all_done(&self) -> bool {
		self.foreground().all(|slot| matches!(slot, Slot::Done(_)))
	}
}

#[cfg(test)]
mod test;
