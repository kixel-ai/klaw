//! Extending a level's histories on several threads ahead of the [search](super::search::search), which
//! alone decides what they mean.

use std::marker::PhantomData;
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;

use super::batch::{Arena, End};
use super::key::Projected;
use super::search::{Ahead, Dispatch, Level, POLL, QuietTag, distinct, offered, write_path};
use super::{DepthPolicy, Evaluator, Found, Histories, History, Verdict, Visit, any, quiet};
use crate::builder::Parallel;
use crate::parallel::{Crew, lock};
use crate::search::Mode;

/// The histories a level needs for each further thread.
const SPREAD: usize = 4;

impl<'a, H: History, D, S, G, A, K> Histories<'a, H, D, S, G, A, K> {
	/// Run a history [check](Histories::check) or [goal search](Histories::find) on as many
	/// threads as the host runs at once
	/// ([`available_parallelism`](std::thread::available_parallelism), or one where that is
	/// unknown, as on WASM), as [`threads`](Histories::threads) does.
	///
	/// Inside `cargo test`, those threads compete with the other tests it runs at once, so they
	/// may slow those by as much as they speed up this check.
	pub fn parallel(self) -> Histories<'a, H, D, Parallel, G, A, K> {
		self.threads(thread::available_parallelism().map_or(1, |n| n.get()))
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
	/// let threads = 4usize;
	/// let passed = klaw::history(Counter).up_to(2).threads(threads).check();
	/// assert_eq!(passed, klaw::history(Counter).up_to(2).check());
	/// let broken = klaw::history(Counter).up_to(5).audit().parallel().check();
	/// assert_eq!(broken.unwrap_err().violation().unwrap().trace(), &[1, 1, 1]);
	/// ```
	///
	/// # Panics
	///
	/// If `n` is zero, or if `n` is more than one on WASM without the `atomics` target feature,
	/// which has no threads.
	pub fn threads(self, n: usize) -> Histories<'a, H, D, Parallel, G, A, K> {
		assert!(n > 0, "`threads` must be greater than zero");
		#[cfg(all(target_family = "wasm", not(target_feature = "atomics")))]
		assert!(
			n == 1,
			"this WASM target cannot start threads: check on one, as `.parallel()` does here, not {n}"
		);
		Histories {
			goals: self.goals,
			model: self.model,
			audit: self.audit,
			key: self.key,
			histories: self.histories,
			progress: self.progress,
			depth: self.depth,
			searches: Parallel {
				threads: n,
				spread: SPREAD,
			},
			_marker: PhantomData,
		}
	}
}

impl<H, G, A: crate::audit::policy::AuditReady, K> Histories<'_, H, DepthPolicy, Parallel, G, A, K>
where
	H: History + Sync,
	H::Event: Send + Sync,
{
	/// As [`Histories::check`] on one thread: the same [`crate::Report`] where every rule holds, and
	/// otherwise the same [`Error`](crate::Error), whichever thread finishes first.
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
	pub fn check(self) -> super::CheckResult<H::Event> {
		self.verify()
	}
}

impl<H, A: crate::audit::policy::AuditReady, K> Histories<'_, H, DepthPolicy, Parallel, crate::builder::NoGoals, A, K>
where
	H: History + Sync,
	H::Event: Send + Sync,
{
	/// As [`Histories::find`] on one thread, with state advancement and goal evaluation spread across threads.
	pub fn find(self, goal: impl Fn(&H, &H::State) -> bool + Sync) -> Found<H::Event> {
		self.seek(false, any(goal))
	}

	/// As [`Histories::find_quiet`] on one thread, with state advancement and goal evaluation spread across threads.
	pub fn find_quiet(self, goal: impl Fn(&H, &H::State) -> bool + Sync) -> Found<H::Event> {
		self.seek(true, quiet(goal))
	}
}

impl<H, D, G> Ahead<H, D, G> for Parallel
where
	H: History + Sync,
	H::Event: Send + Sync,
	D: Mode + Sync,
	G: Fn(&H, &H::State, bool) -> bool + Sync,
{
	const ALONE: bool = false;
	fn workers(&self) -> usize {
		self.threads
	}

	fn with_workers<R>(
		&self,
		evaluator: &Evaluator<'_, H, D, G>,
		run: impl FnOnce(&mut Dispatch<'_, H::Event, D::Hit>) -> R,
	) -> R {
		if self.threads == 1 {
			return run(&mut |level, _| level);
		}
		thread::scope(|scope| {
			// Drop inside the scope, even on unwind, before the scope joins.
			let mut workers = Vec::new();
			run(&mut |level, batch| {
				let parents = width(&level, *self, evaluator.key.is_some());
				let active = (parents / self.spread).clamp(1, self.threads);
				if active == 1 {
					return level;
				}
				while workers.len() + 1 < active {
					let worker = Arc::new(Station {
						crew: Crew::new(2),
						job: Mutex::new(None),
						arena: Mutex::new(Arena::default()),
						panic: Mutex::new(None),
					});
					workers.push(Worker(worker.clone()));
					scope.spawn(move || worker.run(evaluator));
				}
				batch.arenas.resize_with(active.max(batch.arenas.len()), Arena::default);
				let turn = Arc::new(Job {
					level,
					parents,
					active,
					cursor: AtomicUsize::new(0),
					stop: AtomicBool::new(false),
					accepted: AtomicUsize::new(0),
				});
				for (arena, Worker(worker)) in batch.arenas[1..active].iter_mut().zip(&workers) {
					std::mem::swap(arena, &mut lock(&worker.arena));
					*lock(&worker.job) = Some(turn.clone());
					worker.crew.start(2);
				}
				turn.work(evaluator, &mut batch.arenas[0]);
				for (arena, Worker(worker)) in batch.arenas[1..active].iter_mut().zip(&workers) {
					worker.crew.finish(0, 2);
					if worker.crew.stopped() {
						let payload = lock(&worker.panic).take().expect("worker panic");
						resume_unwind(payload);
					}
					std::mem::swap(arena, &mut lock(&worker.arena));
				}
				batch.collect();
				Arc::into_inner(turn).expect("all workers finished").level
			})
		})
	}
}

/// Pair the caller with each additional worker independently. The crew grows
/// with actual parallel work, even if the requested upper bound is usize::MAX.
struct Worker<E, H>(Arc<Station<E, H>>);

impl<E, H> Drop for Worker<E, H> {
	fn drop(&mut self) {
		self.0.crew.halt();
	}
}

struct Station<E, H> {
	crew: Crew,
	job: Mutex<Option<Arc<Job<E>>>>,
	arena: Mutex<Arena<E, H>>,
	panic: Mutex<Option<crate::panic::Payload>>,
}

impl<E: Clone + Eq, T> Station<E, T> {
	fn run<H: History<Event = E>, D: Mode<Hit = T>, G: Fn(&H, &H::State, bool) -> bool>(
		&self,
		evaluator: &Evaluator<'_, H, D, G>,
	) {
		// A panic outside the per-parent boundary must also release the
		// leader. No model code runs under a station lock.
		let result = catch_unwind(AssertUnwindSafe(|| {
			self.crew.work(1, || {
				let job = lock(&self.job).take().expect("active job");
				let mut arena = std::mem::take(&mut *lock(&self.arena));
				job.work(evaluator, &mut arena);
				*lock(&self.arena) = arena;
				drop(job);
				self.crew.finish(1, 2);
			});
		}));
		if let Err(payload) = result {
			*lock(&self.panic) = Some(payload);
			self.crew.halt();
		}
	}
}

fn width<E>(level: &Level<E>, Parallel { threads, .. }: Parallel, keyed: bool) -> usize {
	// Reserve one step evaluation for every offer and one per parent in case it is terminal.
	// A single parent over budget stays with the caller, which can poll between children.
	let start = level.slot;
	let before = if start == 0 { 0 } else { level.ends[start - 1] as usize };
	let budget = level.budget.max(POLL.saturating_mul(threads));
	let parents = if budget >= level.offers.len() + level.parents.len() {
		level.parents.len() - start
	} else {
		let mut end = start;
		while end < level.parents.len() && level.ends[end] as usize - before + end - start < budget {
			end += 1;
		}
		end - start
	};
	// A reduced search switches to lookups when it fills the table. Don't
	// speculate across that change: a panic in a skipped callback cannot be
	// distinguished from a real failure by replaying a potentially faulty model.
	if keyed && level.room > 0 && level.room < level.offers.len() - before {
		level.ends[start..start + parents].partition_point(|&end| end as usize - before <= level.room)
	} else {
		parents
	}
}

struct Job<E> {
	level: Level<E>,
	active: usize,
	parents: usize,
	cursor: AtomicUsize,
	stop: AtomicBool,
	accepted: AtomicUsize,
}

impl<E> Job<E> {
	fn work<H: History<Event = E>, D: Mode, G: Fn(&H, &H::State, bool) -> bool>(
		&self,
		evaluator: &Evaluator<'_, H, D, G>,
		arena: &mut Arena<E, D::Hit>,
	) where
		E: Clone + Eq,
	{
		let level = &self.level;
		let parents = self.parents;
		// As the end approaches small claims keep the last few workers busy.
		let grain = (parents / (self.active * 16)).clamp(1, 64);
		while !self.stop.load(Ordering::Relaxed) {
			let first = self.cursor.fetch_add(grain, Ordering::Relaxed);
			if first >= parents {
				break;
			}
			arena.runs.push(first);
			for slot in first..(first + grain).min(parents) {
				let (stop, count) = extend(evaluator, level, level.slot + slot, arena);
				let exceeded = matches!(level.visit, Visit::Check | Visit::Extend)
					&& level.room != usize::MAX
					&& self.accepted.fetch_add(count, Ordering::Relaxed).saturating_add(count) > level.room;
				if stop || exceeded {
					self.stop.store(true, Ordering::Relaxed);
				}
			}
		}
	}
}

/// Publish only complete verdicts. Keep the first panic after the prefix that
/// succeeded so the search can raise or ignore it in serial order.
fn extend<H: History, D: Mode, G: Fn(&H, &H::State, bool) -> bool>(
	evaluator: &Evaluator<'_, H, D, G>,
	level: &Level<H::Event>,
	slot: usize,
	arena: &mut Arena<H::Event, D::Hit>,
) -> (bool, usize) {
	let mut end = End::default();
	let mut children = 0;
	let mut accepted = 0;
	let mut stop = false;
	if level
		.quiet_tags
		.get(slot)
		.is_some_and(|&tag| tag != QuietTag::Unsettled)
	{
		arena.finish(0, end);
		return (false, 0);
	}
	let caught = catch_unwind(AssertUnwindSafe(|| {
		write_path(&level.nodes, level.parents.start + slot, &mut arena.path);
		let mut enabled = false;
		let visit = level.visit;
		for event in distinct(offered(&level.offers, &level.ends, slot)) {
			arena.path.push(event.clone());
			let (verdict, state, key, quiet) =
				match evaluator.evaluate(&arena.path, None, visit, &level.hits, &mut arena.scratch) {
					Ok(result) => result,
					Err(panic) => {
						end.goal_panic = Some(panic);
						return;
					}
				};
			let refused = verdict == Verdict::Disabled;
			let stops = matches!(verdict, Verdict::Broken(_))
				|| matches!(key, Some(Projected::Capped(_, None)))
				|| (evaluator.found().is_some()
					&& matches!(&verdict,Verdict::Accepted(holding) if !holding.is_empty()));
			drop(state);
			accepted += usize::from(matches!(verdict, Verdict::Accepted(_)));
			enabled |= !refused;
			arena.push(verdict, key, quiet);
			children += 1;
			stop = stops;
			if stops || visit == Visit::Probe && !refused {
				return;
			}
			arena.path.pop();
		}
		if !enabled && evaluator.settles {
			match evaluator.settle(&arena.path, None, &level.hits) {
				Ok(settled) => {
					stop = settled.0.is_err() || evaluator.found().is_some() && !settled.1.is_empty();
					end.quiet = Some(settled);
				}
				Err(panic) => end.goal_panic = Some(panic),
			}
		}
	}));
	end.panic = caught.err();
	stop |= end.panic.is_some() || end.goal_panic.is_some();
	arena.finish(children, end);
	(stop, accepted)
}

#[cfg(test)]
mod test;
