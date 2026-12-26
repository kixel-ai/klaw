//! One search timed by the worker's monotonic clock, or a test clock.

use std::ops::ControlFlow;

use klaw::Progress;
use klaw_trace::{Exporter, Source};

/// The playground gives each search five seconds.
const BUDGET_MS: f64 = 5_000.0;

/// Backstops for a runaway search if a model changes.
pub(crate) const MAX_STATES: usize = 500_000;
pub(crate) const MAX_HISTORIES: usize = 50_000;

pub(crate) struct Driver<'a> {
	now_ms: &'a dyn Fn() -> f64,
	started_ms: f64,
}

impl<'a> Driver<'a> {
	pub(crate) fn new(now_ms: &'a dyn Fn() -> f64) -> Self {
		Self {
			now_ms,
			started_ms: now_ms(),
		}
	}

	pub(crate) fn watch(&self) -> impl Fn(&Progress<'_>) -> ControlFlow<()> + '_ {
		|_| {
			if (self.now_ms)() - self.started_ms >= BUDGET_MS {
				ControlFlow::Break(())
			} else {
				ControlFlow::Continue(())
			}
		}
	}

	pub(crate) fn finish<'r, R: Source>(&self, result: &'r R, title: &str) -> Exporter<'r, R> {
		let elapsed = (self.now_ms)() - self.started_ms;
		Exporter::new(result)
			.model_name(title)
			.matching("exact")
			.elapsed_ms(elapsed.round() as u64)
	}
}
