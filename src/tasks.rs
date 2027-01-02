//! Single-threaded `std`-only polling harness for checking real Rust futures with [`klaw::history`](crate::history()).
//!
//! Each poll hands the future a coalescing [`Waker`] distinct from any surviving clone of an
//! earlier registration. An unshared waker can be reused. [`Tasks::orphaned`] detects a missing
//! registration and [`Tasks::stale_waker`] reports wakes of older registrations.
//! Only woken tasks can be polled, except through the opt-in [`Tasks::poll_spurious`];
//! cancelling a task drops its future immediately so cancel-safety and lost-wakeup bugs surface
//! under exhaustive history replay without an async runtime.

use std::any::{Any, TypeId};
use std::fmt;
use std::future::{Future, poll_fn};
use std::hash::{Hash, Hasher};
use std::marker::PhantomData;
use std::pin::{Pin, pin};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::task::{Context, Poll, Wake, Waker};

use crate::Disabled;

#[cfg(test)]
mod test;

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

/// A typed reference to a task's eventual output.
///
/// Use [`TaskHandle::id`] to schedule the task and [`Tasks::output`] to read its result.
/// Handles can be reused across replays with the same spawn order and output types.
pub struct TaskHandle<T> {
	id: TaskId,
	marker: PhantomData<fn() -> T>,
}

impl<T> TaskHandle<T> {
	/// The uniform identifier used by [`TaskStep`] and schedule methods.
	pub fn id(self) -> TaskId {
		self.id
	}

	/// Spawn position of this task, starting at `0`.
	pub fn index(self) -> usize {
		self.id.index()
	}
}

// Deriving these traits would require them on the output too.
impl<T> Copy for TaskHandle<T> {}

impl<T> Clone for TaskHandle<T> {
	fn clone(&self) -> Self {
		*self
	}
}

impl<T> fmt::Debug for TaskHandle<T> {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.debug_tuple("TaskHandle").field(&self.id).finish()
	}
}

impl<T> PartialEq for TaskHandle<T> {
	fn eq(&self, other: &Self) -> bool {
		self.id == other.id
	}
}

impl<T> Eq for TaskHandle<T> {}

impl<T> Hash for TaskHandle<T> {
	fn hash<H: Hasher>(&self, state: &mut H) {
		self.id.hash(state);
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
struct Signal {
	ready: AtomicBool,
	// Publishing the shared diagnostic also supersedes this registration.
	superseded: OnceLock<Arc<AtomicBool>>,
}

struct Registration {
	signal: Arc<Signal>,
	waker: Waker,
}

impl Registration {
	fn new() -> Self {
		let signal = Arc::new(Signal {
			ready: AtomicBool::new(false),
			superseded: OnceLock::new(),
		});
		let waker = Waker::from(Arc::clone(&signal));
		Self { signal, waker }
	}

	fn unshared(&self) -> bool {
		if Arc::strong_count(&self.signal) != 2 {
			return false;
		}
		std::sync::atomic::fence(Ordering::Acquire);
		true
	}

	fn renew(&mut self, stale: &mut Option<Arc<AtomicBool>>) {
		// Only poll lends out &Waker. After it returns, every outside clone,
		// including one being cloned or woken, holds a strong reference. No
		// Weak escapes. At two only this pair remains, and nobody can clone
		// it again until the next poll. Acquire any last remote wake before
		// clearing ready (strong_count itself may use a relaxed load).
		if self.unshared() {
			self.signal.ready.store(false, Ordering::Release);
		} else {
			let flag = stale.get_or_insert_with(|| Arc::new(AtomicBool::new(false)));
			self.signal.superseded.set(Arc::clone(flag)).expect("superseded twice");
			*self = Self::new();
		}
	}
}

impl Signal {
	fn is_ready(&self) -> bool {
		self.ready.load(Ordering::Acquire)
	}
}

impl Wake for Signal {
	fn wake(self: Arc<Self>) {
		self.wake_by_ref();
	}

	fn wake_by_ref(self: &Arc<Self>) {
		if let Some(stale) = self.superseded.get() {
			stale.store(true, Ordering::Release);
		} else {
			self.ready.store(true, Ordering::Release);
		}
	}
}

/// Whether a task must finish for [`Tasks::is_settled`] and [`Tasks::all_done`]; a ready background
/// task still counts as progress for [`Tasks::is_stuck`].
#[derive(Clone, Copy, PartialEq, Eq)]
enum Role {
	Foreground,
	Background,
}

struct Task<'a> {
	role: Role,
	stale: Option<Arc<AtomicBool>>,
	output_type: TypeId,
	slot: Slot<'a>,
}

impl Task<'_> {
	fn stale(&self) -> bool {
		self.stale.as_ref().is_some_and(|flag| flag.load(Ordering::Acquire))
	}

	/// Whether this is a foreground task that [`Slot::is_orphaned`].
	fn is_orphaned(&self) -> bool {
		self.role == Role::Foreground && self.slot.is_orphaned()
	}
}

enum Slot<'a> {
	Active {
		future: Pin<Box<dyn Future<Output = Box<dyn Any>> + 'a>>,
		registration: Option<Registration>,
	},
	Done(Box<dyn Any>),
	Cancelled,
}

/// Run `future` and drop it, then box its output.
///
/// The output outlives the scope that drops the future, so a destructor that panics still drops
/// it. `future.await` leaks it instead.
async fn finish<F>(future: F) -> Box<dyn Any>
where
	F: Future,
	F::Output: Any,
{
	let output;
	{
		let mut future = pin!(future);
		output = poll_fn(|cx| future.as_mut().poll(cx)).await;
	}
	Box::new(output)
}

impl Slot<'_> {
	fn state(&self) -> TaskState {
		match self {
			Self::Active { registration, .. } if registration.as_ref().is_none_or(|r| r.signal.is_ready()) => {
				TaskState::Ready
			}
			Self::Active { .. } => TaskState::Parked,
			Self::Done(_) => TaskState::Done,
			Self::Cancelled => TaskState::Cancelled,
		}
	}

	/// Whether this task is parked and no clone of its latest [`Waker`] survives outside the pool.
	fn is_orphaned(&self) -> bool {
		// The slot itself holds exactly two references: `signal` and the one inside `waker`.
		matches!(self, Self::Active { registration: Some(r), .. } if r.unshared() && !r.signal.is_ready())
	}
}

/// Deterministic, single-threaded pool of pinned futures for [`History`](crate::History) models.
///
/// Spawned tasks start [`TaskState::Ready`] and transition between [`TaskState::Ready`],
/// [`TaskState::Parked`], [`TaskState::Done`], and [`TaskState::Cancelled`] as the model polls
/// or cancels them. Futures can borrow for `'a` and need not be `Send`. Each can return a
/// different `'static` type, stored via [`Any`] and read through its [`TaskHandle`].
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
/// let answer = tasks.spawn(async { 42u32 });
/// let message = tasks.spawn(async { "done" });
/// assert_eq!(tasks.state(answer.id()), Some(TaskState::Ready));
/// assert_eq!(tasks.poll_handle(answer), Ok(Poll::Ready(&42)));
/// assert_eq!(tasks.state(answer.id()), Some(TaskState::Done));
/// assert_eq!(tasks.poll(message.id()), Ok(Poll::Ready(())));
/// assert_eq!(tasks.output(message), Some(&"done"));
/// assert!(tasks.all_done());
/// ```
pub struct Tasks<'a> {
	tasks: Vec<Task<'a>>,
}

impl Default for Tasks<'_> {
	fn default() -> Self {
		Self::new()
	}
}

impl fmt::Debug for Tasks<'_> {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		let mut map = f.debug_map();
		for (index, task) in self.tasks.iter().enumerate() {
			map.entry(&TaskId(index), &task.slot.state());
		}
		map.finish()
	}
}

impl<'a> Tasks<'a> {
	/// Create an empty task pool.
	pub fn new() -> Self {
		Self { tasks: Vec::new() }
	}

	/// Pin a foreground `future` in the pool, marked [`TaskState::Ready`] for its initial poll.
	pub fn spawn<F>(&mut self, future: F) -> TaskHandle<F::Output>
	where
		F: Future + 'a,
		F::Output: Any,
	{
		self.insert(Role::Foreground, future)
	}

	/// Pin a background `future` that may stay parked forever, such as a connection driver.
	///
	/// It is polled and cancelled like a [`Tasks::spawn`] task and counts as ready for
	/// [`Tasks::is_stuck`], but [`Tasks::is_settled`] and [`Tasks::all_done`] ignore it.
	pub fn spawn_background<F>(&mut self, future: F) -> TaskHandle<F::Output>
	where
		F: Future + 'a,
		F::Output: Any,
	{
		self.insert(Role::Background, future)
	}

	fn insert<F>(&mut self, role: Role, future: F) -> TaskHandle<F::Output>
	where
		F: Future + 'a,
		F::Output: Any,
	{
		let id = TaskId(self.tasks.len());
		self.tasks.push(Task {
			role,
			stale: None,
			output_type: TypeId::of::<F::Output>(),
			slot: Slot::Active {
				future: Box::pin(finish(future)),
				registration: None,
			},
		});
		TaskHandle {
			id,
			marker: PhantomData,
		}
	}

	fn slot(&self, id: TaskId) -> Option<&Slot<'a>> {
		self.tasks.get(id.0).map(|task| &task.slot)
	}

	/// Panics on an unspawned `id`: a model bug must not pass as a refused step.
	fn task_mut(&mut self, id: TaskId) -> &mut Task<'a> {
		assert!(id.0 < self.tasks.len(), "{id} was not spawned in this pool");
		&mut self.tasks[id.0]
	}

	fn foreground(&self) -> impl Iterator<Item = &Slot<'a>> {
		self.tasks
			.iter()
			.filter(|task| task.role == Role::Foreground)
			.map(|task| &task.slot)
	}

	/// Poll a [`TaskState::Ready`] task once, reusing the [`Waker`] if no clone survives.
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
	pub fn poll(&mut self, id: TaskId) -> Result<Poll<()>, Disabled> {
		if self.task_mut(id).slot.state() != TaskState::Ready {
			return Err(Disabled);
		}
		self.poll_spurious(id)
	}

	/// [`Tasks::poll`] with a typed handle, returning the output on completion.
	///
	/// # Panics
	///
	/// Panics if this pool has no task at that position or its output type is not `T`.
	pub fn poll_handle<T: Any>(&mut self, handle: TaskHandle<T>) -> Result<Poll<&T>, Disabled> {
		self.assert_output_type(handle);
		Ok(self
			.poll(handle.id())?
			.map(|()| self.output(handle).expect("just completed")))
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
	pub fn poll_spurious(&mut self, id: TaskId) -> Result<Poll<()>, Disabled> {
		let task = self.task_mut(id);
		let Slot::Active { future, registration } = &mut task.slot else {
			return Err(Disabled);
		};
		let registration = match registration {
			Some(current) => {
				current.renew(&mut task.stale);
				current
			}
			None => registration.insert(Registration::new()),
		};
		match future.as_mut().poll(&mut Context::from_waker(&registration.waker)) {
			Poll::Pending => Ok(Poll::Pending),
			Poll::Ready(output) => {
				task.slot = Slot::Done(output);
				Ok(Poll::Ready(()))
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
		let slot = &mut self.task_mut(id).slot;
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
		self.offer_into(|step| step, out);
	}

	/// Push a mapped [`TaskStep::Poll`] for every [`Tasks::ready`] task.
	pub fn offer_into<E>(&self, map: impl Fn(TaskStep) -> E, out: &mut Vec<E>) {
		out.extend(self.ready().map(|id| map(TaskStep::Poll(id))));
	}

	/// [`Tasks::offer`], plus a [`TaskStep::Cancel`] for every [`Tasks::active`] task while
	/// this pool holds fewer than `max_cancels` cancelled tasks.
	pub fn offer_with_cancels(&self, max_cancels: usize, out: &mut Vec<TaskStep>) {
		self.offer_cancels_into(max_cancels, |step| step, out);
	}

	/// [`Tasks::offer_into`], plus mapped cancellation steps while this pool holds fewer than
	/// `max_cancels` cancelled tasks.
	pub fn offer_cancels_into<E>(&self, max_cancels: usize, map: impl Fn(TaskStep) -> E, out: &mut Vec<E>) {
		self.offer_into(&map, out);
		let cancels = self
			.tasks
			.iter()
			.filter(|task| matches!(task.slot, Slot::Cancelled))
			.count();
		if cancels < max_cancels {
			out.extend(self.active().map(|id| map(TaskStep::Cancel(id))));
		}
	}

	/// Current lifecycle state of `id`, or `None` if `id` was not spawned in this pool.
	pub fn state(&self, id: TaskId) -> Option<TaskState> {
		self.tasks.get(id.0).map(|task| task.slot.state())
	}

	/// Output of a [`TaskState::Done`] task, or `None` if unfinished, cancelled or unspawned.
	///
	/// # Panics
	///
	/// Panics if `handle` came from a task at this spawn position with a different output type.
	pub fn output<T: Any>(&self, handle: TaskHandle<T>) -> Option<&T> {
		self.assert_output_type(handle);
		match self.slot(handle.id) {
			Some(Slot::Done(output)) => Some(output.downcast_ref::<T>().expect("validated task output type")),
			_ => None,
		}
	}

	fn assert_output_type<T: Any>(&self, handle: TaskHandle<T>) {
		if let Some(task) = self.tasks.get(handle.id.0) {
			assert_eq!(
				task.output_type,
				TypeId::of::<T>(),
				"{id} output type mismatch",
				id = handle.id,
			);
		}
	}

	/// First task in spawn order whose waker was woken after a later poll replaced it.
	///
	/// This includes background tasks and persists after completion or cancellation. A wake of
	/// the last waker after completion or cancellation alone does not count.
	///
	/// A notify list may legally wake both earlier wakers and the latest one. Only the latest
	/// can make the task ready. [`Tasks::check_stuck`] ignores this diagnostic. Check it in
	/// [`History::invariant`](crate::History::invariant) to enforce a stricter registration policy.
	pub fn stale_waker(&self) -> Option<TaskId> {
		self.tasks.iter().position(Task::stale).map(TaskId)
	}

	/// Whether `id` has ever received a [superseded wake](Tasks::stale_waker) in this pool.
	pub fn is_stale_waker(&self, id: TaskId) -> bool {
		self.tasks.get(id.index()).is_some_and(Task::stale)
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
