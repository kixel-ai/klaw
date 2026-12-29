//! Extending a level's histories on several threads ahead of the [search](super::search), which
//! alone decides what they mean.

use std::marker::PhantomData;
use std::num::NonZeroUsize;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;

use super::{
	DepthPolicy, Evaluator, Extended, Found, Histories, History, Level, Outcome, POLL, Report, Verdict, any, broken,
	distinct, offered, quiet, search, write_path,
};
use crate::parallel::crew::Crew;
use crate::search::{Check, Find, Mode};
use crate::{Error, Parallel};

/// The histories a level needs for each further thread.
const SPREAD: usize = 4;

/// A worker crew that stays alive for the complete history search. The level and evaluator are
/// borrowed only for one turn. The raw pointers in [`HistoryJob`] are safe because `run` waits for
/// every active worker before returning, so neither borrow can end while a worker is using it.
struct HistoryPool<'scope, H: History, D: Mode, G> {
	shared: Arc<HistoryPoolShared<H, D, G>>,
	_handles: Vec<thread::ScopedJoinHandle<'scope, ()>>,
}

struct HistoryPoolShared<H: History, D: Mode, G> {
	crew: Crew,
	job: Mutex<Option<Arc<HistoryJob<H, D, G>>>>,
}

type HistoryRuns<E, H> = Vec<(usize, Vec<Extended<E, H>>)>;

struct HistoryJob<H: History, D: Mode, G> {
	evaluator: *const (),
	level: *const (),
	parents: usize,
	grain: usize,
	active: usize,
	cursor: AtomicUsize,
	stop: AtomicBool,
	accepted: AtomicUsize,
	runs: Mutex<HistoryRuns<H::Event, D::Hit>>,
	_marker: PhantomData<fn() -> G>,
}

// The pointers are used only while the caller is synchronously waiting for this job to finish.
unsafe impl<H: History + Sync, D: Mode + Sync, G: Sync> Send for HistoryJob<H, D, G> {}
unsafe impl<H: History + Sync, D: Mode + Sync, G: Sync> Sync for HistoryJob<H, D, G> {}

impl<'scope, H, D, G> HistoryPool<'scope, H, D, G>
where
	H: History + Sync + 'scope,
	H::Event: Send + Sync,
	D: Mode + Sync + 'scope,
	D::Hit: Send,
	G: Fn(&H, &H::State, bool) -> bool + Sync + 'scope,
{
	fn new(scope: &'scope thread::Scope<'scope, '_>, threads: usize) -> Self {
		let shared = Arc::new(HistoryPoolShared {
			crew: Crew::new(threads),
			job: Mutex::new(None),
		});
		let handles = (1..threads)
			.map(|index| {
				let shared = Arc::clone(&shared);
				scope.spawn(move || {
					shared.crew.work(index, || {
						let job = shared.job.lock().unwrap().as_ref().expect("history crew job").clone();
						run_history_job(&job, index, &shared);
						shared.crew.finish(index, job.active);
					});
				})
			})
			.collect();
		Self {
			shared,
			_handles: handles,
		}
	}

	fn run<'a>(
		&self,
		evaluator: &Evaluator<'a, H, D, G>,
		level: &Level<'a, H::Event>,
		active: usize,
		grain: usize,
	) -> Vec<Extended<H::Event, D::Hit>> {
		let start = level.slot;
		let before = if start == 0 { 0 } else { level.ends[start - 1] };
		let budget = level.budget.max(POLL.saturating_mul(self.shared.crew.posts_len()));
		let parents = if budget >= level.offers.len() + level.parents.len() {
			level.parents.len() - start
		} else {
			let mut end = start;
			while end < level.parents.len() && level.ends[end] - before + end - start < budget {
				end += 1;
			}
			end - start
		};
		let job = Arc::new(HistoryJob {
			evaluator: evaluator as *const _ as *const (),
			level: level as *const _ as *const (),
			parents,
			grain,
			active,
			cursor: AtomicUsize::new(0),
			stop: AtomicBool::new(false),
			accepted: AtomicUsize::new(0),
			runs: Mutex::new(Vec::new()),
			_marker: PhantomData,
		});
		*self.shared.job.lock().unwrap() = Some(Arc::clone(&job));
		self.shared.crew.start(active);
		run_history_job(&job, 0, &self.shared);
		self.shared.crew.finish(0, active);
		self.shared.job.lock().unwrap().take();
		let mut runs = job.runs.lock().unwrap().drain(..).collect::<Vec<_>>();
		runs.sort_unstable_by_key(|&(first, _)| first);
		runs.into_iter().flat_map(|(_, run)| run).collect()
	}
}

impl<H: History, D: Mode, G> Drop for HistoryPool<'_, H, D, G> {
	fn drop(&mut self) {
		self.shared.crew.halt();
	}
}

fn run_history_job<H, D, G>(job: &HistoryJob<H, D, G>, _index: usize, _shared: &HistoryPoolShared<H, D, G>)
where
	H: History + Sync,
	H::Event: Send + Sync,
	D: Mode + Sync,
	D::Hit: Send,
	G: Fn(&H, &H::State, bool) -> bool + Sync,
{
	let evaluator: &Evaluator<'_, H, D, G> = unsafe { &*(job.evaluator as *const Evaluator<'_, H, D, G>) };
	let level: &Level<'_, H::Event> = unsafe { &*(job.level as *const Level<'_, H::Event>) };
	let mut runs = Vec::new();
	let mut path = Vec::new();
	while !job.stop.load(Ordering::Relaxed) {
		let first = job.cursor.fetch_add(job.grain, Ordering::Relaxed);
		if first >= job.parents {
			break;
		}
		let run: Vec<_> = (first..(first + job.grain).min(job.parents))
			.map(|slot| {
				let extended = extend(evaluator, level, level.slot + slot, &mut path);
				let children = job.accepted.fetch_add(extended.accepted(), Ordering::Relaxed) + extended.accepted();
				if extended.stops(evaluator.mode) || !level.past && children > level.room {
					job.stop.store(true, Ordering::Relaxed);
				}
				extended
			})
			.collect();
		runs.push((first, run));
	}
	if !runs.is_empty() {
		job.runs.lock().unwrap().extend(runs);
	}
}

impl<'a, H: History, D, S> Histories<'a, H, D, S> {
	/// Run a history [check](Histories::check) or [goal search](Histories::find) on as many
	/// threads as the host runs at once
	/// ([`available_parallelism`](std::thread::available_parallelism), or one where that is
	/// unknown, as on WASM), as [`threads`](Histories::threads) does.
	///
	/// Inside `cargo test`, those threads compete with the other tests it runs at once, so they
	/// may slow those by as much as they speed up this check.
	pub fn parallel(self) -> Histories<'a, H, D, Parallel> {
		self.threads(thread::available_parallelism().unwrap_or(NonZeroUsize::MIN))
	}

	/// Run a history check or goal search on up to `n` threads, for the result one thread returns.
	///
	/// This pays off where advancing a history takes milliseconds: a MoQ check taking 6 ms per event
	/// ran six times as fast on eight threads for the same CPU. Replays of a few microseconds
	/// can lose, as threads contend for the allocator: some took twice the CPU to finish no
	/// sooner on two threads.
	///
	/// Each level's histories are extended on up to `n` threads, one for every few histories,
	/// before the next level's. So the search needs a `Sync` model and `Send + Sync` events, while
	/// coverage and find goals must also be `Sync`.
	///
	/// An accepted history's coverage goals and a find goal are evaluated in the workers. The
	/// parent and offer order remains the same as a one-thread search, so reports and witnesses
	/// are byte-for-byte identical unless [`on_progress`](Histories::on_progress) stops the search.
	///
	/// A live state stays on the thread that created it. History callbacks must not rely on the
	/// caller's thread-local state, such as an entered async runtime. The threads get Rust's
	/// default stack size, which `RUST_MIN_STACK` raises.
	///
	/// ```
	/// use klaw::{History, HistoryStep, Rules, Transition};
	/// struct Counter;
	/// impl History for Counter {
	///     type Event = i32;
	///     type State = i32;
	///     fn init(&self, _: &mut Rules) -> i32 { 0 }
	///     fn events(&self, _: &[i32], _: &i32, out: &mut Vec<i32>) { out.extend([1, -1]); }
	///     fn step(&self, count: i32, event: &i32, cx: HistoryStep<'_, i32>) -> Transition {
	///         if *event == -1 && count == 0 { cx.refuse() } else { cx.accept(count + *event) }
	///     }
	///     fn invariant(&self, count: &i32) -> Result<(), &'static str> {
	///         if *count > 2 { Err("AtMostTwo") } else { Ok(()) }
	///     }
	/// }
	/// let threads = std::num::NonZeroUsize::new(4).unwrap();
	/// let passed = klaw::history(Counter).up_to(2).threads(threads).check();
	/// assert_eq!(passed, klaw::history(Counter).up_to(2).check());
	/// let broken = klaw::history(Counter).up_to(5).audit().parallel().check();
	/// assert_eq!(broken.unwrap_err().violation().unwrap().trace(), &[1, 1, 1]);
	/// ```
	///
	/// # Panics
	///
	/// If `n` is more than one on WASM without the `atomics` target feature, which has no threads.
	pub fn threads(self, n: NonZeroUsize) -> Histories<'a, H, D, Parallel> {
		#[cfg(all(target_family = "wasm", not(target_feature = "atomics")))]
		assert!(
			n.get() == 1,
			"this WASM target cannot start threads: check on one, as `.parallel()` does here, not {n}"
		);
		Histories {
			goals: self.goals,
			model: self.model,
			audit: self.audit,
			histories: self.histories,
			progress: self.progress,
			depth: self.depth,
			searches: Parallel {
				threads: n,
				spread: SPREAD,
			},
		}
	}
}

impl<H> Histories<'_, H, DepthPolicy, Parallel>
where
	H: History + Sync,
	H::Event: Send + Sync,
{
	/// As [`Histories::check`] on one thread: the same [`Report`] where every rule holds, and
	/// otherwise the same [`Error`], whichever thread finishes first.
	///
	/// A pass returns exactly what one thread does. Workers may advance histories ahead of the
	/// committed parent, and a deferred goal panic may cause one child to advance again when an
	/// earlier history already reached that goal. A failing check may also advance histories past
	/// the broken rule, up to the rest of its level.
	///
	/// # Panics
	///
	/// As [`Histories::check`], for the history one thread would panic at. A panic from a history
	/// one thread would not evaluate changes nothing, though its message is still printed.
	pub fn check(mut self) -> Result<Report<H::Event>, Error<Vec<H::Event>>> {
		let evaluator = Evaluator {
			model: &self.model,
			audit: self.audit,
			mode: Check,
			settles: true,
			goals: &self.goals.0,
		};
		let outcome = thread::scope(|scope| {
			let pool = HistoryPool::new(scope, self.searches.threads.get());
			let ahead = |level: &Level<'_, H::Event>| {
				if level.parents.is_empty() {
					(self.searches.threads.get() > 1)
						.then(Extended::default)
						.into_iter()
						.collect()
				} else {
					spread(&evaluator, level, self.searches, &pool)
				}
			};
			search(&evaluator, self.depth.0, self.histories, &mut self.progress, ahead)
		});
		match outcome {
			Outcome::Complete(stats, hits) => {
				let depths = hits.iter().map(|hit| hit.as_ref().map(Vec::len));
				self.goals.require(stats, depths)?;
				let names = self.goals.0.into_iter().map(|(name, _)| name);
				let witnesses = names
					.zip(hits.into_iter().flatten())
					.map(|(name, path)| super::Witness { name, path })
					.collect();
				Ok(Report { stats, witnesses })
			}
			Outcome::Hit(breach, stats, events) => Err(broken(breach, stats, events)),
			Outcome::Exceeded(exceeded) => Err(Error::Exceeded(exceeded)),
		}
	}

	/// As [`Histories::find`] on one thread, with state advancement and goal evaluation spread across threads.
	pub fn find(self, goal: impl Fn(&H, &H::State) -> bool + Sync) -> Found<H::Event> {
		self.seek(false, any(goal))
	}

	/// As [`Histories::find_quiet`] on one thread, with state advancement and goal evaluation spread across threads.
	pub fn find_quiet(self, goal: impl Fn(&H, &H::State) -> bool + Sync) -> Found<H::Event> {
		self.seek(true, quiet(goal))
	}

	fn seek(mut self, settles: bool, goal: impl Fn(&H, &H::State, bool) -> bool + Sync) -> Found<H::Event> {
		assert!(
			self.goals.is_empty(),
			"`.find*()` does not check registered `.cover*()` goals: run it on a search without \
				them, or end this one with `.check()`"
		);
		let goals = [(std::borrow::Cow::Borrowed("find"), goal)];
		let evaluator = Evaluator {
			model: &self.model,
			audit: self.audit,
			mode: Find,
			settles,
			goals: &goals,
		};
		let outcome = thread::scope(|scope| {
			let pool = HistoryPool::new(scope, self.searches.threads.get());
			let ahead = |level: &Level<'_, H::Event>| {
				if level.parents.is_empty() {
					(self.searches.threads.get() > 1)
						.then(Extended::default)
						.into_iter()
						.collect()
				} else {
					spread(&evaluator, level, self.searches, &pool)
				}
			};
			search(&evaluator, self.depth.0, self.histories, &mut self.progress, ahead)
		});
		match outcome {
			Outcome::Complete(..) => Ok(None),
			Outcome::Hit((), _, events) => Ok(Some(events)),
			Outcome::Exceeded(exceeded) => Err(exceeded),
		}
	}
}

/// Extend `level`'s first parents, in order, on up to `threads` threads, one for each `spread` of
/// them: all of them unless one breaks a rule or panics or they fill the bound, and none where one thread is enough.
fn spread<H, D, G>(
	evaluator: &Evaluator<'_, H, D, G>,
	level: &Level<'_, H::Event>,
	Parallel { threads, spread }: Parallel,
	pool: &HistoryPool<'_, H, D, G>,
) -> Vec<Extended<H::Event, D::Hit>>
where
	H: History + Sync,
	H::Event: Send + Sync,
	D: Mode + Sync,
	G: Fn(&H, &H::State, bool) -> bool + Sync,
{
	// Reserve one step evaluation for every offer and one per parent in case it is terminal.
	// A single parent over budget stays with the caller, which can poll between children.
	let start = level.slot;
	let before = if start == 0 { 0 } else { level.ends[start - 1] };
	let budget = level.budget.max(POLL.saturating_mul(threads.get()));
	let parents = if budget >= level.offers.len() + level.parents.len() {
		level.parents.len() - start
	} else {
		let mut end = start;
		while end < level.parents.len() && level.ends[end] - before + end - start < budget {
			end += 1;
		}
		end - start
	};
	let workers = (parents / spread).clamp(1, threads.get());
	if workers == 1 {
		return Vec::new();
	}
	// Small claims balance the threads at the level's end. The pool keeps its worker threads and
	// thread-local scratch buffers alive for the following breadth-first level.
	let grain = (parents / (workers * 16)).clamp(1, 64);
	pool.run(evaluator, level, workers, grain)
}

/// Extend `level`'s `slot`th parent, stopping where one thread would.
fn extend<H: History, D: Mode, G: Fn(&H, &H::State, bool) -> bool>(
	evaluator: &Evaluator<'_, H, D, G>,
	level: &Level<'_, H::Event>,
	slot: usize,
	path: &mut Vec<H::Event>,
) -> Extended<H::Event, D::Hit> {
	let mut extended = Extended::default();
	// Only `extended` is read after a panic, and a verdict enters it whole.
	let caught = catch_unwind(AssertUnwindSafe(|| {
		write_path(level.nodes, level.parents.start + slot, path);
		let mut enabled = false;
		let events: Vec<_> = distinct(offered(level.offers, level.ends, slot))
			.into_iter()
			.cloned()
			.collect();
		let offer_count = events.len();
		let mut parent_state = (!evaluator.audit).then(|| evaluator.replay_native_clean(path));
		for (index, event) in events.into_iter().enumerate() {
			path.push(event.clone());
			let mut offers = Vec::new();
			let verdict = if evaluator.audit {
				if level.past {
					if evaluator.accepts(path) {
						Verdict::Accepted(Vec::new())
					} else {
						Verdict::Disabled
					}
				} else {
					match evaluator.evaluate(
						path,
						level.keep,
						level.hits,
						&mut super::Scratch::default(),
						&mut offers,
					) {
						Ok(verdict) => verdict,
						Err(panic) => {
							extended.goal_panics.push(panic);
							return;
						}
					}
				}
			} else {
				let state = if index + 1 == offer_count {
					parent_state
						.take()
						.unwrap_or_else(|| evaluator.replay_native_clean(&path[..path.len() - 1]))
				} else {
					evaluator.replay_native_clean(&path[..path.len() - 1])
				};
				match evaluator.step_native(
					path,
					state,
					&event,
					!level.past,
					level.keep && !level.past,
					level.hits,
					&mut offers,
				) {
					Ok((verdict, _)) => verdict,
					Err(panic) => {
						extended.goal_panics.push(panic);
						return;
					}
				}
			};
			let enough = level.past
				|| matches!(verdict, Verdict::Broken(_))
				|| (evaluator.mode.found().is_some()
					&& matches!(&verdict, Verdict::Accepted(holding) if !holding.is_empty()));
			let refused = verdict == Verdict::Disabled;
			enabled |= !refused;
			extended.children.push((verdict, offers));
			if enough && !refused {
				return;
			}
			path.pop();
		}
		if !enabled && evaluator.settles {
			let settled = match parent_state.take() {
				Some(state) => evaluator.settle_native(path, &state, level.hits),
				None => evaluator.settle_quiet(path, level.hits),
			};
			match settled {
				Ok(settled) => extended.quiet = Some(settled),
				Err(panic) => extended.goal_panics.push(panic),
			}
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

	fn found<D: Mode>(&self, mode: D) -> bool {
		if mode.found().is_none() {
			return false;
		}
		self.children
			.iter()
			.any(|(verdict, _)| matches!(verdict, Verdict::Accepted(holding) if !holding.is_empty()))
			|| self.quiet.as_ref().is_some_and(|(_, holding)| !holding.is_empty())
	}

	/// Whether the search ends by this level, if it reaches this parent.
	fn stops<D: Mode>(&self, mode: D) -> bool {
		let broken = matches!(self.children.last(), Some((Verdict::Broken(_), _)));
		broken
			|| self.panic.is_some()
			|| !self.goal_panics.is_empty()
			|| matches!(self.quiet, Some((Err(_), _)))
			|| self.found(mode)
	}
}
