//! Extending a level's histories on several threads ahead of the [search](super::search), which
//! alone decides what they mean.

use std::marker::PhantomData;
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::thread;

use super::{
	Ahead, Child, DepthPolicy, Evaluator, Extended, Found, Histories, History, Level, Outcome, POLL, Scratch, Tag,
	Verdict, Visit, any, broken, distinct, offered, quiet, search, write_path,
};
use crate::Error;
use crate::builder::Parallel;
use crate::search::{Check, Find, Mode};

/// The histories a level needs for each further thread.
const SPREAD: usize = 4;

impl<'a, H: History, D, S, G, A> Histories<'a, H, D, S, G, A> {
	/// Run a history [check](Histories::check) or [goal search](Histories::find) on as many
	/// threads as the host runs at once
	/// ([`available_parallelism`](std::thread::available_parallelism), or one where that is
	/// unknown, as on WASM), as [`threads`](Histories::threads) does.
	///
	/// Inside `cargo test`, those threads compete with the other tests it runs at once, so they
	/// may slow those by as much as they speed up this check.
	pub fn parallel(self) -> Histories<'a, H, D, Parallel, G, A> {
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
	pub fn threads(self, n: usize) -> Histories<'a, H, D, Parallel, G, A> {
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

impl<H, G, A: crate::audit::policy::AuditReady> Histories<'_, H, DepthPolicy, Parallel, G, A>
where
	H: History + Sync,
	H::Event: Send + Sync,
{
	/// As [`Histories::check`] on one thread: the same [`crate::Report`] where every rule holds, and
	/// otherwise the same [`Error`], whichever thread finishes first.
	///
	/// A pass returns exactly what one thread does. Workers may advance histories ahead of the
	/// committed parent, and a deferred goal panic may cause one child to advance again when an
	/// earlier history already reached that goal. A failing check may also advance histories past
	/// the broken rule, up to the rest of its level and, on any number of threads, the first offer
	/// of each history in it. Whatever those longer histories break or panic with is ignored.
	///
	/// # Panics
	///
	/// As [`Histories::check`], for the history one thread would panic at. On any number of threads, a
	/// panic found past the history the check ends at changes nothing, though its message is still
	/// printed.
	pub fn check(mut self) -> super::CheckResult<H::Event> {
		let evaluator = Evaluator::new(
			&self.model,
			self.key.as_deref(),
			self.audit,
			self.histories,
			Check,
			true,
			&self.goals.0,
		)
		.watched_by(&self.progress);
		let ahead = |level: &Level<'_, H::Event>| spread(&evaluator, level, self.searches);
		let outcome = search(
			&evaluator,
			self.depth.0,
			self.histories,
			&mut self.progress,
			self.searches,
			ahead,
		);
		match outcome {
			Outcome::Complete(stats, hits) => self.goals.histories(stats, hits),
			Outcome::Hit(breach, stats, events) => Err(broken(breach, stats, events)),
			Outcome::Exceeded(exceeded) => Err(Error::Exceeded(exceeded)),
		}
	}
}

impl<H, A: crate::audit::policy::AuditReady> Histories<'_, H, DepthPolicy, Parallel, crate::builder::NoGoals, A>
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

	fn seek(mut self, settles: bool, goal: impl Fn(&H, &H::State, bool) -> bool + Sync) -> Found<H::Event> {
		let goals = [(std::borrow::Cow::Borrowed("find"), goal)];
		let evaluator = Evaluator::new(
			&self.model,
			self.key.as_deref(),
			self.audit,
			self.histories,
			Find,
			settles,
			&goals,
		)
		.watched_by(&self.progress);
		let ahead = |level: &Level<'_, H::Event>| spread(&evaluator, level, self.searches);
		let outcome = search(
			&evaluator,
			self.depth.0,
			self.histories,
			&mut self.progress,
			self.searches,
			ahead,
		);
		match outcome {
			Outcome::Complete(_, mut hits) => Ok(hits.pop().flatten()),
			Outcome::Hit((), _, events) => Ok(Some(events)),
			Outcome::Exceeded(exceeded) => Err(exceeded),
		}
	}
}

/// How many threads extend `parents` histories: one for each `spread` of them, up to `threads`.
pub(super) fn workers(parents: usize, Parallel { threads, spread }: Parallel) -> usize {
	(parents / spread).clamp(1, threads)
}

/// Extend `level`'s first parents, in order, on up to `threads` threads, one for each `spread` of
/// them: all of them unless one breaks a rule or panics or they fill the bound, and none where one thread is enough.
fn spread<'a, H, D, G>(
	evaluator: &Evaluator<'a, H, D, G>,
	level: &Level<'_, H::Event>,
	searches: Parallel,
) -> Vec<Extended<'a, H::Event, D::Hit>>
where
	H: History + Sync,
	H::Event: Send + Sync,
	D: Mode + Sync,
	G: Fn(&H, &H::State, bool) -> bool + Sync,
{
	// Reserve one step evaluation for every offer and one per parent in case it is terminal.
	// A single parent over budget stays with the caller, which can poll between children.
	let start = level.slot;
	let before = if start == 0 { 0 } else { level.ends[start - 1] as usize };
	let budget = level.budget.max(POLL.saturating_mul(searches.threads));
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
	let parents = if evaluator.key.is_some() && level.room > 0 && level.room < level.offers.len() - before {
		level.ends[start..start + parents].partition_point(|&end| end as usize - before <= level.room)
	} else {
		parents
	};
	let workers = workers(parents, searches);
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
					let extended = extend(evaluator, level, start + slot, &mut path, &mut scratch);
					let count = extended.accepted();
					let children = accepted.fetch_add(count, Ordering::Relaxed) + count;
					let stop_on_goal = evaluator.found().is_some();
					if level.tag(start + slot).ends(stop_on_goal)
						|| extended.stops(stop_on_goal)
						|| level.visit != Visit::Probe && children > level.room
					{
						stop.store(true, Ordering::Relaxed);
					}
					extended
				})
				.collect();
			runs.push((first, run));
		}
		runs
	};
	// The scope joins all workers before releasing the borrowed level, even on unwind.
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
fn extend<'a, H: History, D: Mode, G: Fn(&H, &H::State, bool) -> bool>(
	evaluator: &Evaluator<'a, H, D, G>,
	level: &Level<'_, H::Event>,
	slot: usize,
	path: &mut Vec<H::Event>,
	scratch: &mut Scratch<H::Event>,
) -> Extended<'a, H::Event, D::Hit> {
	let mut extended = Extended::default();
	let tag = level.tag(slot);
	// The search already holds all it needs of a settled parent, or one it likely ends at. Past a stale
	// goal panic it tries the first offer again, which the children found here would leave out.
	if matches!(tag, Tag::Passed | Tag::Settled | Tag::GoalPanic) || tag.ends(evaluator.found().is_some()) {
		return extended;
	}
	// It holds the first offer's verdict too, which may be enough.
	let accepted = matches!(tag, Tag::Accepted | Tag::Goals);
	if accepted && level.visit == Visit::Probe {
		return extended;
	}
	// Only `extended` is read after a panic, and a verdict enters it whole.
	let caught = catch_unwind(AssertUnwindSafe(|| {
		write_path(level.nodes, level.parents.start + slot, path);
		let mut enabled = accepted;
		let visit = level.visit;
		for event in distinct(offered(level.offers, level.ends, slot)).skip(usize::from(tag != Tag::Unknown)) {
			path.push(event.clone());
			let (verdict, state, key, quiet) = match evaluator.evaluate(path, None, visit, level.hits, scratch) {
				Ok(result) => result,
				Err(panic) => {
					extended.goal_panic = Some(panic);
					return;
				}
			};
			let enough = visit == Visit::Probe
				|| matches!(verdict, Verdict::Broken(_))
				|| (evaluator.found().is_some()
					&& matches!(&verdict, Verdict::Accepted(holding) if !holding.is_empty()));
			let refused = verdict == Verdict::Disabled;
			enabled |= !refused;
			let ahead = match state {
				Some(state) if evaluator.lookahead && !enough && !scratch.offered.is_empty() => {
					let peeked = evaluator.peek(path, state, level.peek, level.hits, scratch);
					Some(Ahead::Peeked(peeked, std::mem::take(&mut scratch.peeked)))
				}
				// Its drop may panic, which must be found before its verdict is published.
				state => {
					drop(state);
					quiet.map(Ahead::Quiet)
				}
			};
			extended.children.push(Child {
				verdict,
				offers: std::mem::take(&mut scratch.offered),
				key,
				ahead,
			});
			if enough && !refused {
				return;
			}
			path.pop();
		}
		if !enabled && evaluator.settles {
			match evaluator.settle(path, None, level.hits) {
				Ok(settled) => extended.quiet = Some(settled),
				Err(panic) => extended.goal_panic = Some(panic),
			}
		}
	}));
	extended.panic = caught.err();
	extended
}

impl<E> Level<'_, E> {
	fn tag(&self, slot: usize) -> Tag {
		self.tags.get(slot).copied().unwrap_or(Tag::Unknown)
	}
}

impl<E, H> Extended<'_, E, H> {
	fn accepted(&self) -> usize {
		(self.children.iter())
			.filter(|child| matches!(child.verdict, Verdict::Accepted(_)))
			.count()
	}

	fn found(&self) -> bool {
		self.children
			.iter()
			.any(|child| matches!(&child.verdict, Verdict::Accepted(holding) if !holding.is_empty()))
			|| self.quiet.as_ref().is_some_and(|(_, holding)| !holding.is_empty())
	}

	/// Whether the search ends by this level, if it reaches this parent.
	fn stops(&self, stop_on_goal: bool) -> bool {
		let broken = matches!(self.children.last(), Some(child) if matches!(child.verdict, Verdict::Broken(_)));
		broken
			|| self.panic.is_some()
			|| self.goal_panic.is_some()
			|| matches!(self.quiet, Some((Err(_), _)))
			|| stop_on_goal && self.found()
	}
}

#[cfg(test)]
mod test;
