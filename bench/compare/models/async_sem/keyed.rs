//! The semaphore's histories told apart by a key, once where none share one and once where most do.

use std::hash::Hash;
use std::marker::PhantomData;

use klaw::{History, HistoryStep, Rules, TaskId, TaskState, TaskStep, Transition};

use super::{Model, Observed};

/// What a key needs that the live futures cannot show.
pub trait Record: Default {
	/// How many tasks contend for the permit.
	const TASKS: usize;
	/// The most events any history holds.
	const DEPTH: usize;

	/// What tells two histories apart.
	type Key: Clone + Eq + Hash + Send + 'static;

	/// Note an accepted `step`, which led to `observed`.
	fn note(&mut self, step: TaskStep, observed: &Observed);

	fn key(state: &Recorded<Self>) -> Self::Key;
}

/// A live history, and the record its key reads.
pub struct Recorded<R> {
	observed: Observed,
	record: R,
}

/// Every step taken, so no two of [`Model`]'s histories share a key.
#[derive(Default)]
pub struct Path(Vec<TaskStep>);

impl Record for Path {
	const TASKS: usize = 3;
	const DEPTH: usize = super::DEPTH;

	type Key = Vec<TaskStep>;

	fn note(&mut self, step: TaskStep, _: &Observed) {
		self.0.push(step);
	}

	fn key(state: &Recorded<Self>) -> Vec<TaskStep> {
		state.record.0.clone()
	}
}

/// Where each of `N` futures stopped, so that histories which can only continue alike merge.
pub struct Progress<const N: usize> {
	/// Each task's state right after its latest poll: ready once it holds the permit, as it yields
	/// by waking itself, and parked while it waits for one.
	polled: [Option<TaskState>; N],
	/// The task behind each waiter id, which the semaphore counts up as tasks first park.
	waiters: Vec<TaskId>,
}

/// All that what follows a history depends on.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct Snapshot {
	permits: usize,
	/// Each task's state now, and right after its latest poll.
	tasks: Vec<(Option<TaskState>, Option<TaskState>)>,
	/// The tasks waiting for the permit, the next to be woken first.
	queue: Vec<TaskId>,
}

impl<const N: usize> Default for Progress<N> {
	fn default() -> Self {
		Self {
			polled: [None; N],
			waiters: Vec::new(),
		}
	}
}

impl<const N: usize> Record for Progress<N> {
	const TASKS: usize = N;
	/// Each task polls once to ask for the permit, and then once per wakeup: `N` by tasks that yield
	/// while they hold it, and at most `N - 1` by those giving it back, as the last leaves none waiting.
	const DEPTH: usize = 3 * N - 1;

	type Key = Snapshot;

	fn note(&mut self, step: TaskStep, observed: &Observed) {
		let TaskStep::Poll(id) = step else { return };
		self.polled[id.index()] = observed.tasks.state(id);
		if observed.sem.0.borrow().next_waiter > self.waiters.len() {
			self.waiters.push(id);
		}
	}

	fn key(Recorded { observed, record }: &Recorded<Self>) -> Snapshot {
		let sem = observed.sem.0.borrow();
		Snapshot {
			permits: sem.permits,
			tasks: (observed.tasks.ids())
				.map(|id| (observed.tasks.state(id), record.polled[id.index()]))
				.collect(),
			queue: sem.waiters.iter().map(|waiter| record.waiters[waiter.id]).collect(),
		}
	}
}

/// [`Model`] for as many tasks as `R` says, keeping an `R` beside it.
pub struct Keyed<R>(PhantomData<fn() -> R>);

impl<R> Keyed<R> {
	pub fn new() -> Self {
		Self(PhantomData)
	}
}

impl<R: Record> History for Keyed<R> {
	type Event = TaskStep;
	type State = Recorded<R>;

	fn init(&self, _: &mut Rules) -> Recorded<R> {
		Recorded {
			observed: Observed::new(R::TASKS),
			record: R::default(),
		}
	}

	fn events(&self, path: &[TaskStep], state: &Recorded<R>, out: &mut Vec<TaskStep>) {
		Model.events(path, &state.observed, out);
	}

	fn step(&self, mut state: Recorded<R>, event: &TaskStep, cx: HistoryStep<'_, Recorded<R>>) -> Transition {
		if state.observed.apply(*event).is_err() {
			return cx.refuse();
		}
		state.record.note(*event, &state.observed);
		cx.accept(state)
	}

	fn invariant(&self, state: &Recorded<R>) -> Result<(), &'static str> {
		Model.invariant(&state.observed)
	}

	fn quiet(&self, state: &Recorded<R>) -> Result<(), &'static str> {
		Model.quiet(&state.observed)
	}
}

#[cfg(test)]
mod test;
