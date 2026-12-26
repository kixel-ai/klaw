//! Runs a search for a host that watches it and may stop it.

use std::cell::RefCell;
use std::ops::ControlFlow;

use klaw::{Error, Progress, SearchPhase, Stats};
use klaw_trace::{Exporter, Source};

/// What runs a search and shows it: the Web Worker, or a test.
pub trait Host {
	/// The time in milliseconds, from any fixed start.
	fn now_ms(&mut self) -> f64;

	/// Hear how far the search is, returning whether to stop it.
	fn progress(&mut self, tick: &Tick<'_>) -> bool;
}

/// How far a search is.
#[derive(Clone, Copy, Debug)]
pub struct Tick<'a> {
	/// The counts so far.
	pub stats: Stats,
	/// The states at each depth.
	pub levels: &'a [usize],
	/// What the search does next.
	pub phase: Phase,
}

/// What a search is doing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
	/// Visiting new states.
	Explore,
	/// Rebuilding the trace of a verdict.
	Replay,
	/// Checking the properties of the state graph.
	Analyze,
	/// The search is over, and these are its final counts.
	Done,
}

/// The most states a search may visit, so that a tab never runs out of memory.
pub(crate) const MAX_STATES: usize = 500_000;
/// The most histories a search may replay.
pub(crate) const MAX_HISTORIES: usize = 50_000;

struct State<'h> {
	host: &'h mut dyn Host,
	levels: Vec<usize>,
}

/// One search, from the moment this is made.
pub(crate) struct Driver<'h> {
	started_ms: f64,
	state: RefCell<State<'h>>,
}

impl<'h> Driver<'h> {
	pub(crate) fn new(host: &'h mut dyn Host) -> Self {
		Self {
			started_ms: host.now_ms(),
			state: RefCell::new(State {
				host,
				levels: Vec::new(),
			}),
		}
	}

	/// The callback for `on_progress`.
	pub(crate) fn watch(&self) -> impl FnMut(&Progress<'_>) -> ControlFlow<()> + '_ {
		|progress| {
			let state = &mut *self.state.borrow_mut();
			state.levels.clear();
			state.levels.extend_from_slice(progress.levels);
			let stop = state.host.progress(&Tick {
				stats: progress.stats,
				levels: &state.levels,
				phase: match progress.phase {
					SearchPhase::Explore => Phase::Explore,
					SearchPhase::Replay => Phase::Replay,
					SearchPhase::Analyze => Phase::Analyze,
					_ => unreachable!("a phase newer than this crate, which is built with the klaw beside it"),
				},
			});
			if stop {
				ControlFlow::Break(())
			} else {
				ControlFlow::Continue(())
			}
		}
	}

	/// End the clock on a search that ended with `stats`, and start the document of its `result`.
	pub(crate) fn finish<'r, R: Source>(
		&self,
		stats: Stats,
		result: &'r R,
		name: impl Into<String>,
		matching: &str,
	) -> Exporter<'r, R> {
		let elapsed_ms = self.done(stats);
		Exporter::new(result)
			.model_name(name)
			.matching(matching)
			.elapsed_ms(elapsed_ms)
	}

	/// Tell the host that the search ended with `stats`, returning how many milliseconds it took.
	fn done(&self, stats: Stats) -> u64 {
		let state = &mut *self.state.borrow_mut();
		let elapsed = state.host.now_ms() - self.started_ms;
		state.host.progress(&Tick {
			stats,
			levels: &state.levels,
			phase: Phase::Done,
		});
		// Rounds, and a clock that ran backwards gives 0.
		elapsed.round() as u64
	}
}

/// What a search counted, where `report` reads what it counted if it passed.
pub(crate) fn stats<R, P>(result: &Result<R, Error<P>>, report: impl Fn(&R) -> Stats) -> Stats {
	match result {
		Ok(passed) => report(passed),
		Err(Error::Violation(violation)) => violation.stats.expect("a search counts its states"),
		Err(Error::Exceeded(exceeded)) => exceeded.stats,
		Err(Error::Uncovered(uncovered)) => uncovered.stats,
		Err(_) => unreachable!("an error newer than this crate, which is built with the klaw beside it"),
	}
}
