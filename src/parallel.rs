//! The first pass of a safety search on several threads: level by level, each level's states
//! expanded by every thread at once into one shared visited set.
//!
//! The pass keeps no way into any state. Where it stops, the caller searches again on one
//! thread, keeping them, so a trace and every reported count are the one-thread search's own.

use std::any::Any;
use std::num::NonZeroUsize;
use std::panic::AssertUnwindSafe;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::thread;

use crate::matching::{Canonical, Matching, Seen};
use crate::{Bounds, Explore, Stats};

/// How a pass ended.
pub(crate) enum Pass {
	/// Every reachable state visited, with no rule broken and no goal met.
	Done(Stats),
	Stopped(Stop),
}

/// Where a pass stopped.
pub(crate) struct Stop {
	/// The level being expanded when a rule broke, the goal held, a step reached past a bound,
	/// or a thread panicked; 0 for the initial state.
	pub(crate) level: usize,
	/// The first panic of a thread, which one thread need not reach: it may stop first at a
	/// state of the level that comes earlier in its order.
	pub(crate) panic: Option<Panic>,
}

/// What a thread panicked with.
pub(crate) type Panic = Box<dyn Any + Send>;

/// Visit every state reachable from `init` level by level on up to `threads` threads, a level
/// getting a thread for each `spread` states, checking the rules if `rules`, matching states
/// by their `canonical` keys, until `goal` holds in one.
pub(crate) fn pass<M, C, K>(
	init: &M,
	bounds: Bounds,
	rules: bool,
	goal: &(impl Fn(&M, bool, usize) -> bool + Sync),
	canonical: &C,
	threads: NonZeroUsize,
	spread: usize,
) -> Pass
where
	M: Explore + Send + Sync,
	C: Canonical<M> + Sync,
	K: Matching<C::Key>,
	K::Key: Send,
{
	if bounds.states == Some(0) {
		return Pass::Stopped(Stop { level: 0, panic: None });
	}
	let seen = Seen::<C::Key, K>::default();
	// A panic here stops the pass, as a thread's does, for the search on one thread to name.
	let admit = std::panic::catch_unwind(AssertUnwindSafe(|| {
		if rules && init.invariant().is_err() {
			return false;
		}
		let key = canonical.key(init);
		seen.insert(&key, K::probe(&key));
		true
	}));
	match admit {
		Ok(true) => {}
		Ok(false) => return Pass::Stopped(Stop { level: 0, panic: None }),
		Err(panic) => {
			return Pass::Stopped(Stop {
				level: 0,
				panic: Some(panic),
			});
		}
	}
	let mut shared = Shared {
		depth: 0,
		seen: &seen,
		admitted: AtomicUsize::new(1),
		stop: AtomicBool::new(false),
		bounds,
		rules,
		goal,
		canonical,
	};
	let mut level = Level::new(vec![vec![init.clone()]]);
	let mut stats = Stats {
		distinct: 1,
		generated: 0,
		depth: 0,
		queue: 1,
		refused: 0,
		quiet: 0,
	};
	loop {
		// At the depth bound, a level admits nothing, so any new state it reaches is past it.
		let last = bounds.depth == Some(stats.depth);
		let workers = (level.len / spread).clamp(1, threads.get());
		let stop = |panic| {
			Pass::Stopped(Stop {
				level: stats.depth,
				panic,
			})
		};
		shared.depth = stats.depth;
		let (batches, steps) = match shared.level(&level, last, workers) {
			Ok(expanded) => expanded,
			Err(panic) => return stop(Some(panic)),
		};
		if shared.stop.load(Ordering::Relaxed) {
			return stop(None);
		}
		stats.generated += steps.generated;
		stats.refused += steps.refused;
		stats.quiet += steps.quiet;
		let next = Level::new(batches);
		if next.len == 0 {
			stats.distinct = shared.admitted.load(Ordering::Relaxed);
			return Pass::Done(stats);
		}
		stats.depth += 1;
		stats.queue = stats.queue.max(next.len);
		level = next;
	}
}

/// What every thread of a pass shares.
struct Shared<'a, M, C: Canonical<M>, K: Matching<C::Key>, G> {
	depth: usize,
	seen: &'a Seen<C::Key, K>,
	/// The states marked visited, counting any past the state bound.
	admitted: AtomicUsize,
	/// Whether the pass must stop, set by the thread that stops it.
	stop: AtomicBool,
	bounds: Bounds,
	rules: bool,
	goal: &'a G,
	canonical: &'a C,
}

/// One level's states, in the batches the threads that reached them produced.
struct Level<M> {
	batches: Vec<Vec<M>>,
	/// The position of each batch's first state in the level.
	starts: Vec<usize>,
	len: usize,
}

impl<M> Level<M> {
	fn new(mut batches: Vec<Vec<M>>) -> Self {
		batches.retain(|batch| !batch.is_empty());
		let mut len = 0;
		let starts = batches
			.iter()
			.map(|batch| {
				let start = len;
				len += batch.len();
				start
			})
			.collect();
		Self { batches, starts, len }
	}

	/// The states at positions `start..end`.
	fn range(&self, start: usize, end: usize) -> impl Iterator<Item = &M> {
		let first = self.starts.partition_point(|&s| s <= start) - 1;
		self.batches[first..]
			.iter()
			.zip(&self.starts[first..])
			.take_while(move |&(_, &s)| s < end)
			.flat_map(move |(batch, &s)| &batch[start.saturating_sub(s)..(end - s).min(batch.len())])
	}
}

/// The steps one or more threads took, the offered events refused, and the quiet states
/// expanded, summed in any order.
#[derive(Clone, Copy, Default)]
struct Steps {
	generated: usize,
	refused: usize,
	quiet: usize,
}

/// What one thread reuses from state to state.
struct Scratch<M: Explore> {
	/// The new states it reached, for the next level.
	next: Vec<M>,
	steps: Steps,
	events: Vec<M::Event>,
	out: Vec<M::Output>,
}

impl<M, C, K, G> Shared<'_, M, C, K, G>
where
	M: Explore + Send + Sync,
	C: Canonical<M> + Sync,
	K: Matching<C::Key>,
	K::Key: Send,
	G: Fn(&M, bool, usize) -> bool + Sync,
{
	/// Expand every state of `level` on `workers` threads, returning the new states each
	/// reached and the steps taken, or the first thread's panic.
	fn level(&self, level: &Level<M>, last: bool, workers: usize) -> Result<(Vec<Vec<M>>, Steps), Panic> {
		let cursor = AtomicUsize::new(0);
		// Small claims balance the threads at the level's end, large ones touch the cursor less.
		let grain = (level.len / (workers * 16)).clamp(1, 256);
		if workers == 1 {
			// The search is left unused once a thread panics, so no broken invariant is observed.
			let expand = AssertUnwindSafe(|| self.expand(level, &cursor, grain, last));
			let (next, steps) = std::panic::catch_unwind(expand)?;
			return Ok((vec![next], steps));
		}
		thread::scope(|scope| {
			let handles: Vec<_> = (0..workers)
				.map(|_| scope.spawn(|| self.expand(level, &cursor, grain, last)))
				.collect();
			let mut batches = Vec::with_capacity(workers);
			let mut total = Steps::default();
			let mut panic = None;
			for handle in handles {
				match handle.join() {
					Ok((next, steps)) => {
						batches.push(next);
						total.generated += steps.generated;
						total.refused += steps.refused;
						total.quiet += steps.quiet;
					}
					Err(payload) => {
						panic.get_or_insert(payload);
					}
				}
			}
			// The thread's own panic rather than the scope's, so its message can reach the caller
			// as a one-thread search's would.
			match panic {
				Some(payload) => Err(payload),
				None => Ok((batches, total)),
			}
		})
	}

	/// Claim states of `level` `grain` at a time from `cursor` and expand them until none are
	/// left or the pass must stop, returning the new states reached and the steps taken.
	fn expand(&self, level: &Level<M>, cursor: &AtomicUsize, grain: usize, last: bool) -> (Vec<M>, Steps) {
		let _halt = Halt(&self.stop);
		let mut scratch = Scratch {
			next: Vec::new(),
			steps: Steps::default(),
			events: Vec::new(),
			out: Vec::new(),
		};
		loop {
			let start = cursor.fetch_add(grain, Ordering::Relaxed);
			if start >= level.len {
				return (scratch.next, scratch.steps);
			}
			for state in level.range(start, (start + grain).min(level.len)) {
				if self.stop.load(Ordering::Relaxed) {
					return (scratch.next, scratch.steps);
				}
				if !self.step(state, last, &mut scratch) {
					self.stop.store(true, Ordering::Relaxed);
					return (scratch.next, scratch.steps);
				}
			}
		}
	}

	/// Expand `state`, pushing each new state it reaches onto `scratch.next`; `false` once a
	/// rule breaks, the goal holds, or a step reaches past a bound, so the pass must stop.
	fn step(&self, state: &M, last: bool, scratch: &mut Scratch<M>) -> bool {
		scratch.events.clear();
		state.events(&mut scratch.events);
		let mut quiet = true;
		// A copy of `state` to step, kept across refusals, as in the one-thread search.
		let mut spare: Option<M> = None;
		let mut stale = false;
		for event in scratch.events.drain(..) {
			if stale {
				spare.as_mut().expect("a stale copy").clone_from(state);
				stale = false;
			}
			let next = spare.get_or_insert_with(|| state.clone());
			scratch.out.clear();
			if next.step(event.clone(), &mut scratch.out).is_err() {
				assert!(
					*next == *state && scratch.out.is_empty(),
					"`step` refused {event:?} but changed the machine or its outputs"
				);
				scratch.steps.refused += 1;
				continue;
			}
			quiet = false;
			scratch.steps.generated += 1;
			stale = true;
			if self.rules && state.transition(&event, next, &scratch.out).is_err() {
				return false;
			}
			let key = self.canonical.key(next);
			let probe = K::probe(&key);
			if last {
				if !self.seen.contains(&key, probe) {
					return false;
				}
				continue;
			}
			if !self.seen.insert(&key, probe) {
				continue;
			}
			drop(key);
			let admitted = self.admitted.fetch_add(1, Ordering::Relaxed) + 1;
			if self.bounds.states.is_some_and(|n| admitted > n) {
				return false;
			}
			stale = false;
			let next = spare.take().expect("stepped");
			if self.rules && next.invariant().is_err() {
				return false;
			}
			scratch.next.push(next);
		}
		scratch.steps.quiet += usize::from(quiet);
		!((self.goal)(state, quiet, self.depth) || self.rules && quiet && state.quiet().is_err())
	}
}

/// Stops the pass if the thread holding it panics, so the other threads stop too rather than
/// finish the level first.
struct Halt<'a>(&'a AtomicBool);

impl Drop for Halt<'_> {
	fn drop(&mut self) {
		if thread::panicking() {
			self.0.store(true, Ordering::Relaxed);
		}
	}
}
