//! What every task of a [`klaw::Tasks`] pool is doing.

use klaw::{TaskState, Tasks};

/// One task at one step.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Task {
	/// Its [spawn position](klaw::TaskId::index).
	pub id: usize,
	/// Whether it may outlive the others, as [`Tasks::spawn_background`] spawns it.
	pub background: bool,
	/// Its lifecycle state.
	pub state: TaskState,
	/// Whether nothing can ever wake it again, as [`Tasks::is_orphaned`] says.
	pub orphaned: bool,
}

/// Every task of `pool` in spawn order, for [`Exporter::with_tasks`](crate::Exporter::with_tasks).
///
/// ```
/// use klaw::{TaskState, Tasks};
///
/// let mut pool = Tasks::new();
/// let id = pool.spawn(std::future::pending::<()>());
/// pool.poll(id).unwrap();
/// let tasks = klaw_trace::tasks::snapshot(&pool);
/// assert_eq!(tasks[0].state, TaskState::Parked);
/// assert!(tasks[0].orphaned);
/// ```
pub fn snapshot<T>(pool: &Tasks<'_, T>) -> Vec<Task> {
	pool.ids()
		.filter_map(|id| {
			Some(Task {
				id: id.index(),
				background: pool.is_background(id),
				state: pool.state(id)?,
				orphaned: pool.is_orphaned(id),
			})
		})
		.collect()
}

pub(crate) const STATES: [&str; 4] = ["ready", "parked", "done", "cancelled"];

pub(crate) fn name(state: TaskState) -> &'static str {
	match state {
		TaskState::Ready => "ready",
		TaskState::Parked => "parked",
		TaskState::Done => "done",
		TaskState::Cancelled => "cancelled",
	}
}
