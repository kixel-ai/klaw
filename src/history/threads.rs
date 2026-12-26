//! Extending a level's histories on several threads ahead of the [search](super::search), which
//! alone decides what they mean.

use std::num::NonZeroUsize;
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::thread;

use super::{Evaluator, Extended, Histories, History, Level, Limit, Outcome, Report, Scratch, Verdict};
use super::{broken, distinct, offered, search, write_path};
use crate::Error;
use crate::error::Breach;
use crate::progress::Hook;
use crate::search::Check;

/// The histories a level needs for each further thread.
const SPREAD: usize = 4;

/// A bounded history check on several threads, configured by [`Histories::threads`] or
/// [`Histories::parallel`].
#[must_use = "a history search runs only when checked"]
pub struct Threaded<H> {
	pub(super) model: H,
	pub(super) audit: bool,
	pub(super) limit: Limit,
	pub(super) histories: Option<usize>,
	pub(super) threads: NonZeroUsize,
	/// The histories a level needs for each further thread.
	pub(super) spread: usize,
}

impl<H: History> Histories<'_, H> {
	/// [Check](Threaded::check) on as many threads as the host runs at once
	/// ([`available_parallelism`](std::thread::available_parallelism), or one where that is
	/// unknown, as on WASM), as [`threads`](Histories::threads) does.
	///
	/// Inside `cargo test`, those threads compete with the other tests it runs at once, so they
	/// may slow those by as much as they speed up this check.
	pub fn parallel(self) -> Threaded<H> {
		self.threads(thread::available_parallelism().unwrap_or(NonZeroUsize::MIN))
	}

	/// [Check](Threaded::check) on up to `n` threads, for the result one thread returns.
	///
	/// This pays off where a replay takes milliseconds: a MoQ check replaying for 6 ms at a time
	/// ran six times as fast on eight threads for the same CPU. Replays of a few microseconds
	/// can lose, as threads contend for the allocator: some took twice the CPU to finish no
	/// sooner on two threads. See
	/// [the measurements](https://github.com/kixel-ai/klaw/blob/main/bench/history-baseline/README.md#on-several-threads).
	///
	/// Each level's histories are extended on up to `n` threads, one for every few histories,
	/// before the next level's. So the check needs a `Sync` model and `Send + Sync` events, while
	/// an observation stays on the thread that replayed it. Replays must not rely on the
	/// caller's thread-local state, such as an entered async runtime. The threads get Rust's
	/// default stack size, which `RUST_MIN_STACK` raises.
	///
	/// ```
	/// use klaw::{Disabled, History, ReplayCx};
	///
	/// /// A counter of at most two.
	/// struct Counter;
	///
	/// impl History for Counter {
	///     type Event = i32;
	///     type Observation = i32;
	///
	///     fn events(&self, _: &[i32], _: &i32, out: &mut Vec<i32>) {
	///         out.extend([1, -1]);
	///     }
	///
	///     fn replay(&self, history: &[i32], _: &mut ReplayCx) -> Result<i32, Disabled> {
	///         Ok(history.iter().sum())
	///     }
	///
	///     fn invariant(&self, count: &i32) -> Result<(), &'static str> {
	///         if *count > 2 { Err("AtMostTwo") } else { Ok(()) }
	///     }
	/// }
	///
	/// let threads = std::num::NonZeroUsize::new(4).unwrap();
	/// let passed = klaw::history(Counter).up_to(2).threads(threads).check();
	/// assert_eq!(passed, klaw::history(Counter).up_to(2).check());
	/// let broken = klaw::history(Counter).up_to(5).audit().parallel().check();
	/// assert_eq!(broken.unwrap_err().violation().unwrap().trace(), &[1, 1, 1]);
	/// ```
	///
	/// [`find`](Histories::find) and [`cover`](Histories::cover) run on one thread only, so they
	/// are not offered here:
	///
	/// ```compile_fail,E0599
	/// # use klaw::{Disabled, History, ReplayCx};
	/// # struct Idle;
	/// # impl History for Idle {
	/// #     type Event = ();
	/// #     type Observation = ();
	/// #     fn events(&self, _: &[()], _: &(), _: &mut Vec<()>) {}
	/// #     fn replay(&self, _: &[()], _: &mut ReplayCx) -> Result<(), Disabled> {
	/// #         Ok(())
	/// #     }
	/// # }
	/// let _ = klaw::history(Idle).up_to(1).parallel().find(|_, _| true);
	/// ```
	///
	/// ```compile_fail,E0599
	/// # use klaw::{Disabled, History, ReplayCx};
	/// # struct Idle;
	/// # impl History for Idle {
	/// #     type Event = ();
	/// #     type Observation = ();
	/// #     fn events(&self, _: &[()], _: &(), _: &mut Vec<()>) {}
	/// #     fn replay(&self, _: &[()], _: &mut ReplayCx) -> Result<(), Disabled> {
	/// #         Ok(())
	/// #     }
	/// # }
	/// let _ = klaw::history(Idle).up_to(1).parallel().cover("idle", |_, _| true);
	/// ```
	///
	/// # Panics
	///
	/// If [`cover`](Histories::cover) or [`cover_quiet`](Histories::cover_quiet) registered a
	/// goal, which this would not check, or [`on_progress`](Histories::on_progress) a callback, which
	/// it would not call.
	///
	/// If `n` is more than one on WASM without the `atomics` target feature, which has no threads.
	pub fn threads(self, n: NonZeroUsize) -> Threaded<H> {
		assert!(
			self.goals.is_empty(),
			"a history check on several threads does not check registered `.cover*()` goals: check \
			 them on one thread"
		);
		assert!(
			!self.progress.is_set(),
			"a history check on several threads does not call `.on_progress()`: check on one thread"
		);
		#[cfg(all(target_family = "wasm", not(target_feature = "atomics")))]
		assert!(
			n.get() == 1,
			"this WASM target cannot start threads: check on one, as `.parallel()` does here, not {n}"
		);
		Threaded {
			model: self.model,
			audit: self.audit,
			limit: self.depth.0,
			histories: self.histories,
			threads: n,
			spread: SPREAD,
		}
	}
}

impl<H> Threaded<H>
where
	H: History + Sync,
	H::Event: Send + Sync,
{
	/// As [`Histories::check`] on one thread: the same [`Report`] where every rule holds, and
	/// otherwise the same [`Error`], whichever thread finishes first.
	///
	/// A pass replays exactly what one thread does. A failing check may also replay histories
	/// past the broken rule, up to the rest of its level.
	///
	/// # Panics
	///
	/// As [`Histories::check`], for the history one thread would panic at. A panic from a history
	/// one thread would not evaluate changes nothing, though its message is still printed.
	pub fn check(self) -> Result<Report<H::Event>, Error<Vec<H::Event>>> {
		// Only `cover` and `find` ask goals, so there is none, but the type must be `Sync`.
		type Goal<H> = fn(&H, &<H as History>::Observation, bool) -> bool;
		let evaluator: Evaluator<'_, H, Check, Goal<H>> = Evaluator {
			model: &self.model,
			audit: self.audit,
			mode: Check,
			settles: true,
			goals: &[],
		};
		let ahead = |level: &Level<'_, H::Event>| spread(&evaluator, level, self.threads, self.spread);
		match search(&evaluator, self.limit, self.histories, &mut Hook::default(), ahead) {
			Outcome::Complete(stats, _) => Ok(Report {
				stats,
				witnesses: Vec::new(),
			}),
			Outcome::Hit(breach, stats, events) => Err(broken(breach, stats, events)),
			Outcome::Exceeded(exceeded) => Err(Error::Exceeded(exceeded)),
		}
	}
}

/// Extend `level`'s first parents, in order, on up to `threads` threads, one for each `spread` of
/// them: all of them unless one breaks a rule or panics or they fill the bound, and none where one thread is enough.
fn spread<H, G>(
	evaluator: &Evaluator<'_, H, Check, G>,
	level: &Level<'_, H::Event>,
	threads: NonZeroUsize,
	spread: usize,
) -> Vec<Extended<H::Event, Breach>>
where
	H: History + Sync,
	H::Event: Send + Sync,
	G: Fn(&H, &H::Observation, bool) -> bool + Sync,
{
	let parents = level.parents.len();
	let workers = (parents / spread).clamp(1, threads.get());
	if workers == 1 {
		return Vec::new();
	}
	// Small claims balance the threads at the level's end.
	let grain = (parents / (workers * 16)).clamp(1, 64);
	let cursor = AtomicUsize::new(0);
	// Once a rule breaks or a history panics, every parent still unclaimed comes later, where the
	// search needs little or nothing, so it is left to the search.
	let stop = AtomicBool::new(false);
	// Likewise once the first parents' children pass the bound on histories.
	let accepted = AtomicUsize::new(0);
	let work = || {
		let mut runs = Vec::new();
		let mut path = Vec::new();
		let mut scratch = Scratch::default();
		while !stop.load(Ordering::Relaxed) {
			let first = cursor.fetch_add(grain, Ordering::Relaxed);
			if first >= parents {
				break;
			}
			let run: Vec<_> = (first..(first + grain).min(parents))
				.map(|slot| {
					let extended = extend(evaluator, level, slot, &mut path, &mut scratch);
					let children = accepted.fetch_add(extended.accepted(), Ordering::Relaxed) + extended.accepted();
					if extended.stops() || !level.past && children > level.room {
						stop.store(true, Ordering::Relaxed);
					}
					extended
				})
				.collect();
			runs.push((first, run));
		}
		runs
	};
	let mut runs = thread::scope(|scope| {
		let others: Vec<_> = (1..workers).map(|_| scope.spawn(work)).collect();
		let mut runs = work();
		for other in others {
			runs.extend(other.join().unwrap_or_else(|payload| resume_unwind(payload)));
		}
		runs
	});
	// Every claim is finished, so in order the runs are the level's first parents without a gap.
	runs.sort_unstable_by_key(|&(first, _)| first);
	runs.into_iter().flat_map(|(_, run)| run).collect()
}

/// Extend `level`'s `slot`th parent, stopping where one thread would.
fn extend<H: History, G: Fn(&H, &H::Observation, bool) -> bool>(
	evaluator: &Evaluator<'_, H, Check, G>,
	level: &Level<'_, H::Event>,
	slot: usize,
	path: &mut Vec<H::Event>,
	scratch: &mut Scratch<H::Event>,
) -> Extended<H::Event, Breach> {
	let mut extended = Extended::default();
	// Only `extended` is read after a panic, and a verdict enters it whole.
	let caught = catch_unwind(AssertUnwindSafe(|| {
		write_path(level.nodes, level.parents.start + slot, path);
		let mut enabled = false;
		for event in distinct(offered(level.offers, level.ends, slot)) {
			path.push(event.clone());
			let mut offers = Vec::new();
			let verdict = if !level.past {
				evaluator.evaluate(path, level.keep, &[], scratch, &mut offers)
			} else if evaluator.accepts(path) {
				Verdict::Accepted(Vec::new())
			} else {
				Verdict::Disabled
			};
			let enough = level.past || matches!(verdict, Verdict::Broken(_));
			let refused = verdict == Verdict::Disabled;
			enabled |= !refused;
			extended.children.push((verdict, offers));
			if enough && !refused {
				return;
			}
			path.pop();
		}
		if !enabled {
			extended.quiet = Some(evaluator.settle_quiet(path, &[]).0);
		}
	}));
	extended.panic = caught.err();
	extended
}

impl<E, H> Extended<E, H> {
	fn accepted(&self) -> usize {
		(self.children.iter())
			.filter(|(verdict, _)| matches!(verdict, Verdict::Accepted(_)))
			.count()
	}

	/// Whether the search ends by this level, if it reaches this parent.
	fn stops(&self) -> bool {
		let broken = matches!(self.children.last(), Some((Verdict::Broken(_), _)));
		broken || self.panic.is_some() || matches!(self.quiet, Some(Err(_)))
	}
}
