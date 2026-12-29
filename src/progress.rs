//! What a search tells its caller as it runs, and how the caller stops it.

use std::ops::ControlFlow;

use crate::Stats;

/// How far a running search is, as given to [`Checker::on_progress`](crate::Checker::on_progress)
/// and [`Histories::on_progress`](crate::Histories::on_progress).
#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Progress<'a> {
	/// The counts so far. [`depth`](Stats::depth) is the depth being expanded, though
	/// [`distinct`](Stats::distinct) already counts what that reached a level deeper.
	pub stats: Stats,
	/// The states, or histories, at each depth from the initial one's through
	/// [`stats.depth`](Stats::depth).
	pub levels: &'a [usize],
	/// What the search does next.
	pub phase: SearchPhase,
}

/// What a running search is doing.
#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SearchPhase {
	/// Exploring states or histories. Parallel exploration can restart from the
	/// initial state when a state bound cuts a level or a speculative goal panics.
	Explore,
	/// Rebuilding a trace for a verdict already reached, from recorded links or by a
	/// second search. The callback's answer changes nothing here.
	Replay,
	/// Checking the properties of the state graph, now complete.
	Analyze,
}

type Callback<'a> = dyn FnMut(&Progress<'_>) -> ControlFlow<()> + 'a;

/// A caller's callback, if any, which is never called again once it breaks.
#[derive(Default)]
pub(crate) struct Hook<'a> {
	callback: Option<Box<Callback<'a>>>,
	/// The levels it was last told of while exploring, which the later phases tell again.
	levels: Vec<usize>,
	/// Whether the callback was called and never returned.
	calling: bool,
	/// Whether the replay phase was already announced before a reconstruction pass.
	replay: bool,
}

impl<'a> Hook<'a> {
	pub(crate) fn new(callback: impl FnMut(&Progress<'_>) -> ControlFlow<()> + 'a) -> Self {
		Self {
			callback: Some(Box::new(callback)),
			levels: Vec::new(),
			calling: false,
			replay: false,
		}
	}

	pub(crate) fn is_set(&self) -> bool {
		self.callback.is_some()
	}

	/// Restart progress bookkeeping for a fresh fallback search.
	pub(crate) fn restart(&mut self) {
		self.levels.clear();
		self.calling = false;
		self.replay = false;
	}

	/// When to call back next, `count` states or histories in, to do so at once: past every one
	/// if there is nothing to call.
	pub(crate) fn now(&self, count: usize) -> usize {
		if self.is_set() { count } else { usize::MAX }
	}

	/// As [`now`](Hook::now), at the next multiple of `every`, a power of two.
	pub(crate) fn due(&self, count: usize, every: usize) -> usize {
		self.now((count | (every - 1)) + 1)
	}

	/// Whether a panic came from the callback.
	pub(crate) fn panicked(&self) -> bool {
		self.calling
	}

	/// Tell the callback how far exploring got, returning whether it breaks.
	#[cold]
	pub(crate) fn explore(&mut self, stats: Stats, levels: &[usize]) -> bool {
		// Levels only grow, so this costs a deep search no more than keeping them does.
		self.levels.extend_from_slice(&levels[self.levels.len()..]);
		self.tell(stats, SearchPhase::Explore)
	}

	/// Tell the callback of a later `phase`, returning whether it breaks.
	pub(crate) fn tell(&mut self, stats: Stats, phase: SearchPhase) -> bool {
		if phase == SearchPhase::Replay {
			self.replay = true;
		}
		if self.levels.is_empty() {
			// The search ended at the initial state, before exploring.
			self.levels.push(stats.distinct);
		}
		let Some(callback) = &mut self.callback else {
			return false;
		};
		let progress = Progress {
			stats,
			levels: &self.levels,
			phase,
		};
		self.calling = true;
		let breaks = callback(&progress).is_break();
		self.calling = false;
		if breaks {
			self.callback = None;
		}
		breaks
	}

	pub(crate) fn replayed(&self) -> bool {
		self.replay
	}

	/// The levels last told of, once the search is over.
	pub(crate) fn into_levels(self) -> Vec<usize> {
		self.levels
	}
}

#[cfg(test)]
mod test;
