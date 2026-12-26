//! Single-threaded `std`-only polling harness for checking real Rust futures with [`klaw::history`](crate::history()).
//!
//! Each poll hands the future a fresh coalescing [`Waker`], so one that keeps an earlier poll's waker
//! is caught. Only woken tasks can be polled, except through the opt-in [`Tasks::poll_spurious`];
//! cancelling a task drops its future immediately so cancel-safety and lost-wakeup bugs surface
//! under exhaustive history replay without an async runtime.

use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::task::{Context, Poll, Wake, Waker};

use crate::Disabled;

/// Identifier of a task spawned into [`Tasks`], numbered from `0` in spawn order.
///
/// An ID names a spawn position, not one pool: IDs recorded in one [`History`](crate::History)
/// replay stay valid in the next replay's fresh pool as long as it spawns tasks in the same order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TaskId(usize);

impl TaskId {
	/// Spawn position of this task, starting at `0`.
	pub fn index(self) -> usize {
		self.0
	}
}

impl fmt::Display for TaskId {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		write!(f, "task {}", self.0)
	}
}

/// One schedule choice for a [`Tasks`] pool, usable as a [`History::Event`](crate::History::Event).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TaskStep {
	/// Poll a ready task once, as [`Tasks::poll`].
	Poll(TaskId),
	/// Drop an active task's future, as [`Tasks::cancel`].
	Cancel(TaskId),
}

/// Lifecycle state of one task in [`Tasks`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TaskState {
	/// Active and woken: [`Tasks::poll`] will poll this future.
	Ready,
	/// Active and parked: [`Tasks::poll`] returns [`Disabled`] until its latest waker fires.
	Parked,
	/// Completed with `Poll::Ready`.
	Done,
	/// Dropped before completion via [`Tasks::cancel`].
	Cancelled,
}

/// One coalescing wakeup flag shared with the [`Waker`] of a task's latest poll.
struct Signal(AtomicBool);

impl Signal {
	/// A fresh flag and the only [`Waker`] that sets it.
	fn new(ready: bool) -> (Arc<Self>, Waker) {
		let signal = Arc::new(Self(AtomicBool::new(ready)));
		let waker = Waker::from(Arc::clone(&signal));
		(signal, waker)
	}

	fn is_ready(&self) -> bool {
		self.0.load(Ordering::Acquire)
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

impl<T> Task<'_, T> {
	/// Whether this is a foreground task that [`Slot::is_orphaned`].
	fn is_orphaned(&self) -> bool {
		self.role == Role::Foreground && self.slot.is_orphaned()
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

	/// Whether this task is parked and no clone of its latest [`Waker`] survives outside the pool.
	fn is_orphaned(&self) -> bool {
		// The slot itself holds exactly two references: `signal` and the one inside `waker`.
		matches!(self, Self::Active { signal, .. } if !signal.is_ready() && Arc::strong_count(signal) == 2)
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
		let (signal, waker) = Signal::new(true);
		self.tasks.push(Task {
			role,
			slot: Slot::Active { future, signal, waker },
		});
		id
	}

	fn slot(&self, id: TaskId) -> Option<&Slot<'a, T>> {
		self.tasks.get(id.0).map(|task| &task.slot)
	}

	/// Panics on an unspawned `id`: a model bug must not pass as a refused step.
	fn slot_mut(&mut self, id: TaskId) -> &mut Slot<'a, T> {
		assert!(id.0 < self.tasks.len(), "{id} was not spawned in this pool");
		&mut self.tasks[id.0].slot
	}

	fn foreground(&self) -> impl Iterator<Item = &Slot<'a, T>> {
		self.tasks
			.iter()
			.filter(|task| task.role == Role::Foreground)
			.map(|task| &task.slot)
	}

	/// Poll a [`TaskState::Ready`] task once with a fresh [`Waker`].
	///
	/// Only this poll's waker can make the task ready again; earlier ones are dead. As the
	/// [`Future::poll`] contract requires, a future returning [`Poll::Pending`] must register the
	/// waker from the latest [`Context`] (or replace a stored one that fails [`Waker::will_wake`]),
	/// else it is [`Tasks::orphaned`]. A future that wakes itself during the poll stays
	/// [`TaskState::Ready`]. Returns [`Disabled`] if `id` is parked, done, or cancelled.
	///
	/// # Panics
	///
	/// Panics if `id` was not spawned in this pool.
	pub fn poll(&mut self, id: TaskId) -> Result<Poll<&T>, Disabled> {
		if self.slot_mut(id).state() != TaskState::Ready {
			return Err(Disabled);
		}
		self.poll_spurious(id)
	}

	/// [`Tasks::poll`], but also polls a [`TaskState::Parked`] task that nothing woke.
	///
	/// Executors may poll spuriously, so a future must recheck its condition instead of assuming a
	/// poll means it was woken. [`Tasks::offer`] never offers these polls: to check a hand-written
	/// future, add a spurious-poll event for [`Tasks::active`] tasks to your model's
	/// [`History::Event`](crate::History::Event) and bound how many each history holds.
	///
	/// Returns [`Disabled`] only if `id` is done or cancelled.
	///
	/// # Panics
	///
	/// Panics if `id` was not spawned in this pool.
	pub fn poll_spurious(&mut self, id: TaskId) -> Result<Poll<&T>, Disabled> {
		let slot = self.slot_mut(id);
		let Slot::Active { future, signal, waker } = slot else {
			return Err(Disabled);
		};
		(*signal, *waker) = Signal::new(false);
		match future.as_mut().poll(&mut Context::from_waker(waker)) {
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
	/// Returns [`Disabled`] if `id` is already done or cancelled.
	///
	/// # Panics
	///
	/// Panics if `id` was not spawned in this pool.
	pub fn cancel(&mut self, id: TaskId) -> Result<(), Disabled> {
		let slot = self.slot_mut(id);
		if !matches!(slot, Slot::Active { .. }) {
			return Err(Disabled);
		}
		*slot = Slot::Cancelled;
		Ok(())
	}

	/// Run one [`TaskStep`], discarding any poll result (read it from [`Tasks::output`]).
	///
	/// Returns [`Disabled`] or panics exactly as [`Tasks::poll`] and [`Tasks::cancel`] do.
	pub fn apply(&mut self, step: TaskStep) -> Result<(), Disabled> {
		match step {
			TaskStep::Poll(id) => self.poll(id).map(|_| ()),
			TaskStep::Cancel(id) => self.cancel(id),
		}
	}

	/// [`Tasks::apply`] every step in order, stopping at the first [`Disabled`] one.
	pub fn replay(&mut self, steps: &[TaskStep]) -> Result<(), Disabled> {
		steps.iter().try_for_each(|&step| self.apply(step))
	}

	/// Push a [`TaskStep::Poll`] for every [`Tasks::ready`] task.
	pub fn offer(&self, out: &mut Vec<TaskStep>) {
		out.extend(self.ready().map(TaskStep::Poll));
	}

	/// [`Tasks::offer`], plus a [`TaskStep::Cancel`] for every [`Tasks::active`] task while
	/// `history` holds fewer than `max_cancels` cancellations.
	pub fn offer_with_cancels(&self, history: &[TaskStep], max_cancels: usize, out: &mut Vec<TaskStep>) {
		self.offer(out);
		let cancels = history
			.iter()
			.filter(|step| matches!(step, TaskStep::Cancel(_)))
			.count();
		if cancels < max_cancels {
			out.extend(self.active().map(TaskStep::Cancel));
		}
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

	/// Whether `id` was spawned by [`Tasks::spawn_background`].
	pub fn is_background(&self, id: TaskId) -> bool {
		self.tasks.get(id.0).is_some_and(|task| task.role == Role::Background)
	}

	/// Whether `id` is a parked foreground task that nothing can ever wake again, as
	/// [`Tasks::orphaned`] finds the first of.
	pub fn is_orphaned(&self, id: TaskId) -> bool {
		self.tasks.get(id.0).is_some_and(Task::is_orphaned)
	}

	/// Every task ever spawned, whatever its state, in spawn order.
	pub fn ids(&self) -> impl Iterator<Item = TaskId> + '_ {
		(0..self.tasks.len()).map(TaskId)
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

	/// First parked foreground task, in spawn order, that nothing can ever wake again because no
	/// clone of its latest [`Waker`] survives outside the pool.
	///
	/// Catches a future that returned [`Poll::Pending`] without registering that poll's waker, such
	/// as by keeping a stale one from an earlier poll, or whose registered waker was later dropped
	/// unfired. This is a bug even while other tasks are ready or
	/// external events remain, so any model can check it in
	/// [`History::invariant`](crate::History::invariant). A waker leaked or kept by the future itself
	/// still counts as surviving.
	///
	/// [`Tasks::spawn_background`] tasks are excluded: a driver may park forever on purpose, such as
	/// on [`std::future::pending`].
	pub fn orphaned(&self) -> Option<TaskId> {
		self.tasks.iter().position(Task::is_orphaned).map(TaskId)
	}

	/// Whether a foreground task is [`Tasks::orphaned`], or is still active while no task,
	/// background included, is ready (a lost wakeup or deadlock).
	///
	/// Check this in [`History::invariant`](crate::History::invariant) when no external event can
	/// wake a parked task; otherwise check only [`Tasks::orphaned`] there. If your model also offers
	/// [`Tasks::cancel`] for parked tasks, checking only [`History::quiet`](crate::History::quiet)
	/// will miss lost wakeups because cancelling the stuck task keeps the history non-terminal.
	pub fn is_stuck(&self) -> bool {
		self.orphaned().is_some() || (!self.is_settled() && self.ready().next().is_none())
	}

	/// `Err("LostWakeup")` when [`Tasks::is_stuck`], for [`History::invariant`](crate::History::invariant).
	pub fn check_stuck(&self) -> Result<(), &'static str> {
		if self.is_stuck() { Err("LostWakeup") } else { Ok(()) }
	}

	/// `Err("Unsettled")` unless [`Tasks::is_settled`], for [`History::quiet`](crate::History::quiet).
	pub fn check_settled(&self) -> Result<(), &'static str> {
		if self.is_settled() { Ok(()) } else { Err("Unsettled") }
	}

	/// Whether every foreground task ran to [`TaskState::Done`].
	pub fn all_done(&self) -> bool {
		self.foreground().all(|slot| matches!(slot, Slot::Done(_)))
	}
}

#[cfg(test)]
mod test;
