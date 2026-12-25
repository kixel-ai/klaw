//! The first pass of a safety search on several threads: level by level, each level's states
//! expanded by every thread at once into one shared visited set.
//!
//! The pass keeps no way into any state. Where it stops, the caller searches again on one
//! thread, keeping them, so a trace and every reported count are the one-thread search's own.

use std::any::Any;
use std::panic::AssertUnwindSafe;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::thread;

use crate::coverage::Offer;
use crate::hash::Engine;
use crate::matching::{Canonical, Matching, Seen};
use crate::step::Taken;
use crate::{Machine, Mode, Parallel, Run, Stats};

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

impl<M, C, D> Run<'_, M, C, D>
where
	M: Machine + Send + Sync,
	C: Canonical<M> + Sync,
	D: Mode + Sync,
{
	/// Visit every reachable state level by level on the threads of `workers`, matching states
	/// by their canonical keys, until the [`Mode`] or a bound stops the search.
	pub(crate) fn pass<K>(self, workers: Parallel, goal: &(impl Fn(&Offer<'_, M>, usize) -> bool + Sync)) -> Pass
	where
		K: Matching<C::Key>,
		K::Key: Send,
	{
		let Parallel { threads, spread } = workers;
		if self.bounds.full(0).is_some() {
			return Pass::Stopped(Stop { level: 0, panic: None });
		}
		let engine = Engine::detect();
		let seen = Seen::<C::Key, K>::default();
		// A panic here stops the pass, as a thread's does, for the search on one thread to name.
		let admit = std::panic::catch_unwind(AssertUnwindSafe(|| {
			if self.mode.rule(|| self.init.invariant()).is_some() {
				return false;
			}
			let key = self.canonical.key(self.init);
			seen.insert(&key, K::probe(engine, &key));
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
			run: self,
			depth: 0,
			engine,
			seen: &seen,
			admitted: AtomicUsize::new(1),
			stop: AtomicBool::new(false),
			goal,
		};
		let mut level = Level::new(vec![vec![self.init.clone()]]);
		let mut stats = Stats::START;
		loop {
			let workers = (level.len / spread).clamp(1, threads.get());
			let stop = |panic| {
				Pass::Stopped(Stop {
					level: stats.depth,
					panic,
				})
			};
			shared.depth = stats.depth;
			let (batches, steps) = match shared.level(&level, workers) {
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
}

/// What every thread of a pass shares.
struct Shared<'a, M, C: Canonical<M>, K: Matching<C::Key>, D, G> {
	run: Run<'a, M, C, D>,
	depth: usize,
	engine: Engine,
	seen: &'a Seen<C::Key, K>,
	/// The states marked visited, counting any past the state bound.
	admitted: AtomicUsize,
	/// Whether the pass must stop, set by the thread that stops it.
	stop: AtomicBool,
	goal: &'a G,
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

/// No steps, for each thread to count from and the level to sum.
const NONE: Stats = Stats {
	distinct: 0,
	queue: 0,
	..Stats::START
};

/// What one thread reuses from state to state.
struct Scratch<M: Machine> {
	/// The new states it reached, for the next level.
	next: Vec<M>,
	/// The steps it took, the offered events refused, and the quiet states it expanded.
	stats: Stats,
	events: Vec<M::Event>,
	/// What a step builds its next state in, taken once that state is admitted.
	spare: Option<M>,
}

impl<M, C, K, D, G> Shared<'_, M, C, K, D, G>
where
	M: Machine + Send + Sync,
	C: Canonical<M> + Sync,
	K: Matching<C::Key>,
	K::Key: Send,
	D: Mode + Sync,
	G: Fn(&Offer<'_, M>, usize) -> bool + Sync,
{
	/// Expand every state of `level` on `workers` threads, returning the new states each
	/// reached and the steps taken, or the first thread's panic.
	fn level(&self, level: &Level<M>, workers: usize) -> Result<(Vec<Vec<M>>, Stats), Panic> {
		let cursor = AtomicUsize::new(0);
		// Small claims balance the threads at the level's end, large ones touch the cursor less.
		let grain = (level.len / (workers * 16)).clamp(1, 256);
		if workers == 1 {
			// The search is left unused once a thread panics, so no broken invariant is observed.
			let expand = AssertUnwindSafe(|| self.expand(level, &cursor, grain));
			let (next, steps) = std::panic::catch_unwind(expand)?;
			return Ok((vec![next], steps));
		}
		thread::scope(|scope| {
			let handles: Vec<_> = (0..workers)
				.map(|_| scope.spawn(|| self.expand(level, &cursor, grain)))
				.collect();
			let mut batches = Vec::with_capacity(workers);
			let mut total = NONE;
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
	fn expand(&self, level: &Level<M>, cursor: &AtomicUsize, grain: usize) -> (Vec<M>, Stats) {
		let _halt = Halt(&self.stop);
		let mut scratch = Scratch {
			next: Vec::new(),
			stats: NONE,
			events: Vec::new(),
			spare: None,
		};
		loop {
			let start = cursor.fetch_add(grain, Ordering::Relaxed);
			if start >= level.len {
				return (scratch.next, scratch.stats);
			}
			for state in level.range(start, (start + grain).min(level.len)) {
				if self.stop.load(Ordering::Relaxed) {
					return (scratch.next, scratch.stats);
				}
				if !self.step(state, &mut scratch) {
					self.stop.store(true, Ordering::Relaxed);
					return (scratch.next, scratch.stats);
				}
			}
		}
	}

	/// Expand `state`, pushing each new state it reaches onto `scratch.next`; `false` once a
	/// rule breaks, the goal holds, or a step reaches past a bound, so the pass must stop.
	fn step(&self, state: &M, scratch: &mut Scratch<M>) -> bool {
		let Run {
			bounds,
			canonical,
			mode,
			..
		} = self.run;
		// At the depth bound, a level admits nothing, so any new state it reaches is past it.
		let last = bounds.deepest(self.depth).is_some();
		scratch.events.clear();
		state.events(&mut scratch.events);
		let mut quiet = true;
		let ask = |event: &M::Event, after: &M| (self.goal)(&Offer::step(state, event, after), self.depth + 1);
		// As in the one-thread search, a check asks only once `next` keeps the invariant.
		let finding = mode.found().is_some();
		for event in scratch.events.drain(..) {
			let Some(taken) = Taken::counted(state, &event, &mut scratch.spare, &mut scratch.stats) else {
				continue;
			};
			quiet = false;
			if mode.rule(|| taken.check(state, &event)).is_some() {
				return false;
			}
			let after = taken.next.unwrap_or(state);
			if finding && ask(&event, after) {
				return false;
			}
			let Some(next) = taken.next else {
				// Still in `state`, which is visited.
				if !finding {
					ask(&event, after);
				}
				continue;
			};
			let key = canonical.key(next);
			let probe = K::probe(self.engine, &key);
			if last {
				if !self.seen.contains(&key, probe) {
					return false;
				}
				if !finding {
					ask(&event, next);
				}
				continue;
			}
			if !self.seen.insert(&key, probe) {
				if !finding {
					ask(&event, next);
				}
				continue;
			}
			drop(key);
			let admitted = self.admitted.fetch_add(1, Ordering::Relaxed);
			if bounds.full(admitted).is_some() {
				return false;
			}
			let next = scratch.spare.take().expect("stepped");
			if mode.rule(|| next.invariant()).is_some() {
				return false;
			}
			if !finding {
				ask(&event, &next);
			}
			scratch.next.push(next);
		}
		scratch.stats.quiet += usize::from(quiet);
		let found = (self.goal)(&Offer::State { state, quiet }, self.depth) && finding;
		!(found || quiet && mode.rule(|| state.quiet()).is_some())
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
