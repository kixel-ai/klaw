//! One breadth-first expansion per level for safety, reachability and graph properties.
//! The crew grows with the frontier. Each worker batches lookups by visited partition
//! and keeps the states it discovers.
//! Only the level boundary orders workers: prefix sums give their next frontiers dense indices.
//! A parent link names a state of an earlier level, so stealing work never changes a path.
//!
//! A plain check omits the links until it needs a trace. Searches for witnesses keep them from
//! the start. In either case events stay local, including events that aren't Send.

use std::ops::ControlFlow;
use std::panic::AssertUnwindSafe;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicUsize, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use crate::builder::Parallel;
use crate::coverage::Offer;
use crate::hash::{Engine, Fingerprint};
use crate::matching::{Canonical, Fingerprints, Note, Number, Prefix, Probe, SHARDS, Set, Visited, fingerprint, part};
use crate::progress::Hook;
use crate::search::{At, End, Mode, Names, Node, ReplayLimit, Run, Search};
use crate::step::Taken;
use crate::{Bound, Machine, Stats, ViolationKind};

mod crew;

pub(crate) use crew::{Crew, lock};
use crew::{Halt, Padded, try_lock};

/// Release an empty scratch buffer whose retained capacity far exceeds recent usage, keeping peak
/// memory bounded once wide BFS levels narrow.
#[inline]
pub(crate) fn trim_vec<T>(vec: &mut Vec<T>, keep: usize) {
	const MIN_BYTES: usize = 64 * 1024;
	if vec.is_empty()
		&& vec.capacity().saturating_mul(size_of::<T>()) > MIN_BYTES
		&& vec.capacity() > keep.saturating_mul(4)
	{
		*vec = Vec::new();
	}
}

/// Chunked LIFO/level frontier that drops extra chunks mid-level as states are claimed,
/// keeping at most one reusable base chunk per station to avoid per-level realloc churn while
/// eliminating `Vec` doubling waste and simultaneous 2x–3x frontier capacity retention.
struct Frontier<M> {
	chunks: Vec<Vec<M>>,
	len: usize,
}

impl<M> Default for Frontier<M> {
	fn default() -> Self {
		Self {
			chunks: Vec::new(),
			len: 0,
		}
	}
}

impl<M> Frontier<M> {
	const CHUNK: usize = {
		let size = if size_of::<M>() == 0 { 1 } else { size_of::<M>() };
		let count = (64 * 1024) / size;
		if count < 64 {
			64
		} else if count > 4096 {
			4096
		} else {
			count
		}
	};

	#[inline]
	fn len(&self) -> usize {
		self.len
	}

	#[inline]
	fn is_empty(&self) -> bool {
		self.len == 0
	}

	#[inline]
	fn first(&self) -> Option<&M> {
		self.chunks.first()?.first()
	}

	#[inline]
	fn push(&mut self, value: M) {
		let need_new = self.chunks.last().is_none_or(|c| c.len() == Self::CHUNK);
		if need_new {
			let cap = if self.chunks.is_empty() { 0 } else { Self::CHUNK };
			self.chunks.push(Vec::with_capacity(cap));
		}
		self.chunks.last_mut().expect("chunk pushed").push(value);
		self.len += 1;
	}

	/// Drain up to `grain` states from the tail in original order, freeing every emptied chunk
	/// past the first immediately, and return the base index of the first drained state.
	fn drain_tail(&mut self, grain: usize, out: &mut Vec<M>) -> Option<usize> {
		while self.chunks.last().is_some_and(Vec::is_empty) {
			if self.chunks.len() == 1 {
				return None;
			}
			self.chunks.pop();
		}
		let last = self.chunks.last_mut()?;
		let start = last.len().saturating_sub(grain);
		let before = out.len();
		out.extend(last.drain(start..));
		self.len -= out.len() - before;
		if last.is_empty() && self.chunks.len() > 1 {
			self.chunks.pop();
		}
		Some(self.len)
	}

	fn append(&mut self, other: &mut Self) {
		if self.is_empty() {
			std::mem::swap(self, other);
			return;
		}
		for mut chunk in other.chunks.drain(..) {
			for state in chunk.drain(..) {
				self.push(state);
			}
		}
		other.len = 0;
	}

	fn clear_empty(&mut self) {
		debug_assert_eq!(self.len, 0);
		self.chunks.clear();
	}
}

type Panic = crate::panic::Payload;
type Pass<M, H, N> = Result<(Search<M, H>, Visited<N>), Restart>;

/// Observations of expanded states and enabled edges. A worker owns its local recorder across
/// levels. An edge identifies its source even when a bin delays the offer until after admission.
pub(crate) trait Observe<M: Machine>: Sync {
	type Local: Default;

	/// Only a check with nothing to observe may omit the tree.
	const LINKS: bool = true;

	fn empty(&self) -> bool {
		false
	}

	fn steps(&self) -> bool;
	fn offer(&self, local: &mut Self::Local, offer: &Offer<'_, M>, depth: usize, index: u32, at: Option<&At>) -> bool;

	/// A graph reserves its edges in event order before their bins can be looked up
	/// out of order. Only admitted steps fill a slot.
	fn expand(&self, _: &mut Self::Local, _: u32, _: &M) {}
	fn reserve(&self, _: &mut Self::Local) -> usize {
		0
	}
	fn edge(&self, _: &mut Self::Local, _: usize, _: u32, _: Number, _: &Offer<'_, M>) {}

	/// Exchange a worker's level buffer at the start and end of a turn. A progress
	/// callback can split one level into several turns.
	fn exchange(&self, _: &mut Self::Local, _: usize) {}

	/// Whether a state numbered `index` fits within this observer's limit.
	fn fits(&self, index: usize) -> bool {
		u32::try_from(index).is_ok()
	}

	/// What a search panics with when a new state exceeds [`fits`](Observe::fits).
	fn overflow(&self) -> &'static str {
		"more than 2^32 states"
	}

	/// # Panics
	///
	/// If it may not hold a state numbered `index`, the last of those found so far. Asked at
	/// each level's end, before [`level`](Observe::level).
	fn admit(&self, index: usize) {
		u32::try_from(index).expect("more than 2^32 states");
	}

	/// Prepare to commit the completed level across `active` workers. Return `true` to run
	/// [`level_index`](Self::level_index) during the resolve barrier and
	/// [`level_commit`](Self::level_commit) in a second parallel turn before [`level`](Self::level).
	fn level_prepare(&self, _: usize, _: &[u32]) -> bool {
		false
	}

	fn level_index(&self, _: usize) {}

	fn level_commit(&self, _: usize, _: usize, _: &[u32]) {}

	fn level(&self, _: &[u32], _: usize) {}

	/// Discard speculative observations before reconstructing serial order.
	fn reset(&mut self) {}
}

/// Specialize the same expansion loop for a plain check. No per-edge branch, event
/// position or parent storage is needed until a failure requires a trace.
struct Bare;

impl<M: Machine> Observe<M> for Bare {
	type Local = ();
	const LINKS: bool = false;

	fn steps(&self) -> bool {
		false
	}

	fn offer(&self, _: &mut (), _: &Offer<'_, M>, _: usize, _: u32, _: Option<&At>) -> bool {
		false
	}
}

impl<M: Machine, F: Fn(&Offer<'_, M>) -> bool + Sync> Observe<M> for F {
	type Local = ();

	fn steps(&self) -> bool {
		false // A find asks even about steps past a bound, before admission.
	}

	fn offer(&self, _: &mut (), offer: &Offer<'_, M>, _: usize, _: u32, _: Option<&At>) -> bool {
		self(offer)
	}
}

/// A state already numbered, or the last step out of one. Keep the reached state so that
/// replay checks it, without sending an event between threads.
struct Target<M> {
	index: u32,
	event: Option<u32>,
	state: M,
}

impl<M: Machine> Target<M> {
	fn end(self, nodes: &mut Vec<Node>) -> End<M> {
		let index = match self.event {
			None => self.index,
			Some(event) => {
				let index = u32::try_from(nodes.len()).expect("more than 2^32 states");
				nodes.push(Node {
					parent: self.index,
					event,
				});
				index
			}
		};
		End {
			index,
			state: self.state,
			last: None,
		}
	}
}

/// A broken quiet rule is a step shorter than any failure on an outgoing edge. A bound
/// yields to either.
enum Stop<M, H> {
	Hit(H, Target<M>),
	// Without links, only the bound is known until the replay.
	Past(Bound, Option<Target<M>>),
}

/// A worker panic, possibly in a speculative goal, an observer state limit, or a cut through a level.
pub(crate) enum Restart {
	Panic {
		payload: Panic,
		depth: usize,
		speculative: bool,
	},
	Overflow(&'static str),
	Boundary,
	Trace(usize, Option<Bound>),
	Stopped(Stats, Vec<usize>),
}

impl Restart {
	pub(crate) fn resume<'a, 'b, 'c, M, C, D>(
		&self,
		run: Run<'a, M, C, D>,
		progress: &'b mut Hook<'c>,
		silent: &'b mut Hook<'c>,
	) -> (Run<'a, M, C, D>, &'b mut Hook<'c>) {
		// A model panic or a find must stop by the next level (the remaining
		// admitted prefix at a state cap). Never search indefinitely for a panic
		// that fails to reproduce. A coverage goal might already have been met
		// in serial order, in which case the search can legitimately continue.
		match *self {
			Restart::Panic {
				depth,
				speculative: false,
				..
			} => (run.until(ReplayLimit::Verdict(depth + 1)), silent),
			Restart::Panic { .. } | Restart::Boundary => {
				// Still exploring: the caller can cancel even while we rebuild the prefix.
				progress.restart();
				(run, progress)
			}
			Restart::Overflow(..) => unreachable!("overflow is reported without replay"),
			Restart::Stopped(..) | Restart::Trace(..) => unreachable!("reconstruction keeps links"),
		}
	}

	pub(crate) fn completed(self) {
		match self {
			Restart::Overflow(..) => unreachable!("overflow is reported without replay"),
			Restart::Trace(..) | Restart::Stopped(..) | Restart::Boundary => {
				panic!("a second search did not reach the bound: check determinism")
			}
			Restart::Panic {
				payload,
				speculative: false,
				..
			} => std::panic::resume_unwind(payload),
			Restart::Panic { speculative: true, .. } => {} // A goal reached earlier wasn't asked again.
		}
	}
}

impl<M, C, D> Run<'_, M, C, D>
where
	M: Machine + Send + Sync,
	C: Canonical<M> + Sync,
	D: Mode + Sync,
{
	pub(crate) fn parallel(
		self,
		workers: Parallel,
		goal: &mut impl Observe<M>,
		names: Names<'_>,
		nodes: &mut Vec<Node>,
		progress: &mut Hook<'_>,
	) -> Search<M, D::Hit> {
		let mut result = if goal.empty() {
			self.pass::<(), _>(workers, &Bare, names, nodes, progress)
				.map(|(search, _)| search)
		} else {
			self.pass::<(), _>(workers, goal, names, nodes, progress)
				.map(|(search, _)| search)
		};
		if let Err(Restart::Stopped(stats, levels)) = result {
			// Rebuild in parallel up to the interrupted level. Only our own hook runs
			// here. Keep the original counts, including work done inside the level.
			let mut stop = Hook::new(|p| {
				if p.stats.depth == stats.depth {
					ControlFlow::Break(())
				} else {
					ControlFlow::Continue(())
				}
			});
			let replay = self.pass::<(), _>(workers, goal, names, nodes, &mut stop);
			let Ok((Search::Exceeded(Bound::Stopped, _, replayed, end), _)) = replay else {
				panic!("a second search missed the interrupted level: check determinism")
			};
			assert_eq!(replayed, levels, "the interrupted level changed: check determinism");
			return Search::Exceeded(Bound::Stopped, stats, levels, end);
		}
		if let Err(Restart::Trace(depth, bound)) = result {
			// The interrupted turn has incomplete counts and may have raced a panic
			// or a state limit. Only checked() announces the confirmed verdict.
			let mut run = self;
			run.bounds.depth = Some(self.bounds.depth.map_or(depth + 1, |d| d.min(depth + 1)));
			result = run
				.pass::<(), _>(workers, goal, names, nodes, &mut Hook::default())
				.map(|(search, _)| search);
			assert!(
				match &result {
					Ok(Search::Done(_)) => false,
					Ok(Search::Exceeded(replayed, ..)) => Some(*replayed) == bound,
					Ok(Search::Hit(..)) => bound.is_none(),
					Err(_) => true,
				},
				"a second search found no violation where the first stopped: check determinism, \
				 agreement of states sharing a key, and whether `Hash` feeds unequal states the same input"
			);
		}
		let restart = match result {
			Ok(result) => return result,
			Err(Restart::Overflow(message)) => panic!("{message}"),
			Err(restart) => restart,
		};
		// Earlier levels were unordered too. Reconstruct the prefix from the root only on
		// overflow: sorting the last frontier alone would keep arbitrary representatives
		// of merged keys. A panic likewise needs the serial order to distinguish speculative
		// calls from ones the model must answer. The crew and its visited set are gone.
		nodes.clear();
		goal.reset();
		let mut local = Default::default();
		let mut silent = Hook::default();
		let (run, resumed) = restart.resume(self, progress, &mut silent);
		let observe =
			|offer: &Offer<'_, M>, depth, index, at: Option<&At>| goal.offer(&mut local, offer, depth, index, at);
		let result = run.search((!goal.empty()).then_some(observe), names, &mut (), nodes, resumed);
		if let Search::Done(_) = result {
			restart.completed();
		}
		result
	}

	pub(crate) fn pass<N: Note, G: Observe<M>>(
		self,
		workers: Parallel,
		goal: &G,
		names: Names<'_>,
		nodes: &mut Vec<Node>,
		progress: &mut Hook<'_>,
	) -> Pass<M, D::Hit, N> {
		let start = match self.blame(nodes, names, |tree, at| {
			if G::LINKS {
				self.start(tree, at)
			} else {
				self.start(&mut (), at)
			}
		}) {
			Ok(level) => level,
			Err(search) => return Ok((search, Visited::undealt())),
		};
		let threads = workers.threads.min(SHARDS);
		let shared = Shared {
			run: self,
			engine: Engine::detect(),
			goal,
			stations: (0..threads).map(|_| Station::default()).collect(),
			level: Padded(Level::default()),
			unclaimed: Padded(AtomicUsize::new(1)),
			admitted: Padded(AtomicUsize::new(1)),
			reached: Padded::default(),
			limit_overflow: Padded::default(),
			counts: progress.is_set().then(|| Mutex::new(NONE)),
			crew: Crew::new(threads),
			stop: Mutex::new(None),
			panic: Mutex::new(None),
		};
		lock(&shared.stations[0].frontier[0]).push(self.init.clone());

		let mut stats = start.stats;
		let mut levels = start.levels;
		thread::scope(|scope| {
			let halt = Halt(&shared.crew);
			let mut handles = Vec::new();
			let mut own = Worker::new(&shared, 0);
			own.prefix = Some(start.prefix);
			let mut spread = Spread::new(workers.spread);
			let mut parts = 1;
			let mut len = 1;
			let mut offsets = Vec::new();
			loop {
				let before = stats.distinct;
				if progress.is_set() && progress.explore(stats, &levels) {
					return shared.interrupt(stats, levels).map(|s| (s, Visited::undealt()));
				}
				let active = spread.active(len, threads);
				if active != parts {
					own.shard();
					shared.deal(parts, active);
					parts = active;
				}
				while handles.len() + 1 < active {
					let (shared, index) = (&shared, handles.len() + 1);
					handles.push(scope.spawn(move || Worker::new(shared, index).run()));
				}
				shared.level.before.store(before, Ordering::Relaxed);
				let steps = goal.steps();
				own.busy = spread.learns(len, threads).then_some(Duration::ZERO);
				loop {
					shared.start(stats.depth, len, active, steps);
					own.level();
					if shared.crew.stopped() {
						return Err(match lock(&shared.panic).take() {
							Some((payload, observing)) => Restart::Panic {
								payload,
								depth: stats.depth,
								speculative: observing && self.mode.found().is_none(),
							},
							None if shared.limit_overflow.load(Ordering::Relaxed)
								&& !shared.overflowed()
								&& !matches!(*lock(&shared.stop), Some(Stop::Hit(..))) =>
							{
								Restart::Overflow(goal.overflow())
							}
							None if G::LINKS || shared.overflowed() => Restart::Boundary,
							None => Restart::Trace(stats.depth, None),
						});
					}
					let Some(counts) = &shared.counts else { break };
					stats.add_steps(std::mem::replace(&mut *lock(counts), NONE));
					if shared.unclaimed.load(Ordering::Relaxed) == 0 {
						break;
					}
					let reached = shared.reached.load(Ordering::Relaxed);
					stats.distinct = before + reached;
					stats.queue = stats.queue.max(reached);
					if progress.explore(stats, &levels) && !matches!(*lock(&shared.stop), Some(Stop::Hit(..))) {
						return shared.interrupt(stats, levels).map(|s| (s, Visited::undealt()));
					}
				}
				if let Some(busy) = own.busy {
					spread.learn(len, active, busy);
				}
				len = shared.reached.swap(0, Ordering::Relaxed);
				stats.distinct = before + len;
				stats.queue = stats.queue.max(len);
				let stop = if G::LINKS || len == 0 {
					lock(&shared.stop).take()
				} else {
					None
				};
				if !G::LINKS && own.prefix.is_some() {
					// Worker zero's next level starts at the previous distinct
					// count. A bare pass still needs global parents for replay.
					shared.stations[0].first.store(before, Ordering::Relaxed);
				}
				let mut visited = Visited::undealt();
				if G::LINKS && stop.is_none() {
					// Check the observer's limit before truncating level offsets to u32.
					goal.admit(stats.distinct - 1);
					offsets.clear();
					for station in &shared.stations[..active] {
						// Appending this block advances nodes.len() to the next worker's base.
						if N::NUMBERED {
							offsets.push(u32::try_from(nodes.len() - before).expect("level fits in u32"));
						}
						station.first.store(nodes.len(), Ordering::Relaxed);
						nodes.append(&mut lock(&station.parents));
					}
					debug_assert_eq!(nodes.len(), stats.distinct);
					if N::NUMBERED {
						let parallel_commit = active > 1 && goal.level_prepare(active, &offsets);
						if active > 1 && (len != 0 || parallel_commit) {
							*lock(&shared.level.offsets) = offsets.clone();
							shared.level.resolve_visited.store(len != 0, Ordering::Relaxed);
							shared.level.parallel_commit.store(parallel_commit, Ordering::Relaxed);
							shared.level.phase.store(PHASE_RESOLVE, Ordering::Release);
							shared.crew.start(active);
							own.level();
							if shared.crew.stopped() {
								shared.level.phase.store(PHASE_EXPAND, Ordering::Release);
								return Err(match lock(&shared.panic).take() {
									Some((payload, observing)) => Restart::Panic {
										payload,
										depth: stats.depth,
										speculative: observing && self.mode.found().is_none(),
									},
									None => Restart::Boundary,
								});
							}
							if parallel_commit {
								shared.level.phase.store(PHASE_COMMIT, Ordering::Release);
								shared.crew.start(active);
								own.level();
								if shared.crew.stopped() {
									shared.level.phase.store(PHASE_EXPAND, Ordering::Release);
									return Err(match lock(&shared.panic).take() {
										Some((payload, observing)) => Restart::Panic {
											payload,
											depth: stats.depth,
											speculative: observing && self.mode.found().is_none(),
										},
										None => Restart::Boundary,
									});
								}
							}
							shared.level.phase.store(PHASE_EXPAND, Ordering::Release);
						}
						goal.level(&offsets, len);
					}
					let keep = len.div_ceil(active);
					for station in &shared.stations {
						trim_vec(&mut lock(&station.parents), keep);
						if len == 0 {
							lock(&station.frontier[stats.depth % 2]).clear_empty();
							lock(&station.frontier[(stats.depth + 1) % 2]).clear_empty();
						}
					}
					if N::NUMBERED && len == 0 {
						own.shard();
						visited = Visited::join(
							shared.stations[..active]
								.iter()
								.map(|station| lock(&station.partition).visited.take()),
						);
					}
				}
				if len == 0 || stop.is_some() {
					drop(halt);
					for handle in handles {
						stats.add_steps(handle.join().unwrap_or_else(|panic| std::panic::resume_unwind(panic)));
					}
					stats.add_steps(own.stats);
					return match stop {
						None => Ok((Search::Done(stats), visited)),
						Some(Stop::Hit(hit, target)) => Ok((Search::Hit(hit, stats, target.end(nodes)), visited)),
						Some(Stop::Past(bound, None)) => Err(Restart::Trace(stats.depth, Some(bound))),
						// The whole level is done, so a violation in it won over the cut,
						// and no edge that precedes the cut in serial order panicked.
						Some(Stop::Past(bound, Some(target))) => {
							Ok((Search::Exceeded(bound, stats, levels, target.end(nodes)), visited))
						}
					};
				}
				if G::LINKS || progress.is_set() {
					levels.push(len);
				}
				stats.depth += 1;
				shared.unclaimed.store(len, Ordering::Relaxed);
			}
		})
	}
}

/// How many of `threads` threads expand a level of `len` states: one for each `spread`, up to
/// 16, past which their number grows with the root of the level. Each thread fills a bin for
/// every part, so the bins grow with the square of the threads and must not outgrow the states
/// filling them.
fn active(len: usize, spread: usize, threads: usize) -> usize {
	let share = len / spread;
	share.min(share.saturating_mul(16).isqrt()).clamp(1, threads)
}

/// How many states of a level are worth another thread: `max`, or fewer once stepping one proves
/// expensive.
struct Spread {
	max: usize,
	/// The nanoseconds a state takes one thread, rising only as far as two narrow levels in a row
	/// agree, so one slowed by the host spreads nothing unless it is the first. It falls by halves,
	/// so one of cheap states hardly hides that the rest are expensive.
	cost: u128,
	/// What a state of the last narrow level took, if any was timed.
	last: Option<u128>,
}

impl Spread {
	/// The nanoseconds of work worth another thread: several times what waking a parked one
	/// takes, yet less than one millisecond step.
	const WORTH: u128 = 200_000;

	fn new(max: usize) -> Self {
		Self {
			max,
			cost: 0,
			last: None,
		}
	}

	fn get(&self) -> usize {
		usize::try_from(Self::WORTH / self.cost.max(1)).map_or(self.max, |spread| spread.clamp(1, self.max))
	}

	/// How many of `threads` threads expand a level of `len` states.
	fn active(&self, len: usize, threads: usize) -> usize {
		active(len, self.get(), threads)
	}

	/// Whether to time a level of `len` states: only if a smaller spread could give it more
	/// threads, so one thread never reads the clock, nor do levels wide enough for them all.
	fn learns(&self, len: usize, threads: usize) -> bool {
		self.max > 1 && active(len, self.max, threads) < threads
	}

	/// `active` threads expanded a level of `len` states, which kept the first `busy`. Its wait
	/// for the others does not count, or a host slow to wake them would make any step look
	/// expensive, and so keep waking them.
	fn learn(&mut self, len: usize, active: usize, busy: Duration) {
		let cost = busy.as_nanos() * active as u128 / len as u128;
		let agreed = self.last.replace(cost).map_or(cost, |last| last.min(cost));
		self.cost = agreed.max((self.cost + agreed) / 2);
	}
}

/// How many successors a [`Bin`] carries, at most the bits of [`Bin::new`]: enough that
/// locking a part costs little per successor, and that their lookups overlap in memory, yet few
/// enough that a thread's bins for every part stay in its cache.
// Keep Miri's scheduler cases small enough to reach the hand-off path without changing native
// batching or cache behavior.
const BIN: usize = if cfg!(miri) { 8 } else { 64 };

/// How many full bins a thread sets aside for each part, on average, before it waits for one
/// another thread holds.
const AHEAD: usize = 2;

/// How many states a thread keeps to clone over.
const SPARES: usize = 4 * BIN;

/// Successors to look up in one part of the visited set together.
struct Bin<M: Machine> {
	/// The part their fingerprints belong to.
	part: usize,
	prints: Vec<Fingerprint>,
	parents: Vec<Node>,
	states: Vec<M>,
	/// The expanded source slot and event of the step into each, if steps are offered, or else empty.
	from: Vec<(u32, M::Event)>,
	/// For graph recording only, the reserved edge and its target.
	edges: Vec<(usize, Number)>,
	/// A bit for each state, set if it was not visited before.
	new: u64,
	/// Edges into rejected entries, including duplicates. Never offer them after unlocking.
	rejected: u64,
}

impl<M: Machine> Bin<M> {
	fn empty(part: usize) -> Self {
		Self {
			part,
			prints: Vec::with_capacity(BIN),
			parents: Vec::new(),
			states: Vec::with_capacity(BIN),
			from: Vec::new(),
			edges: Vec::new(),
			new: 0,
			rejected: 0,
		}
	}

	/// With an edge observer, check each new entry before releasing the lock and withhold
	/// edges into rejected entries. Otherwise check new states just outside the lock.
	fn look_up<C: Canonical<M>, N: Note, D: Mode, G: Observe<M>>(
		&mut self,
		part: &mut Partition<N>,
		shared: &Shared<'_, M, C, N, D, G>,
		last: Option<Bound>,
		worker: usize,
		mut next: usize,
	) -> Result<(), Stopped> {
		let steps = !self.from.is_empty();
		for (i, (&print, state)) in self.prints.iter().zip(&self.states).enumerate() {
			let to = if let Some(bound) = last {
				let Some(to) = part.visited.find(print) else {
					shared.past(bound, || self.parents[i], state);
					continue;
				};
				to
			} else if N::NUMBERED && !shared.goal.fits(next) {
				let Some(to) = part.visited.find(print) else {
					let pending = if steps { 1 } else { self.new.count_ones() as usize + 1 };
					shared.admit(pending)?;
					shared.limit_overflow.store(true, Ordering::Relaxed);
					return Err(Stopped);
				};
				to
			} else {
				let number = N::new(worker, next);
				match part.visited.note(print, number) {
					Err(to) => to,
					Ok(()) => {
						if steps {
							part.validate(print, || {
								shared.admit(1)?;
								shared.keeps(state, || self.parents[i])
							})?;
						}
						self.new |= 1 << i;
						next += 1;
						number
					}
				}
			};
			if steps && part.rejects(print) {
				self.rejected |= 1 << i;
			}
			if N::NUMBERED {
				self.edges[i].1 = to.number();
			}
		}
		Ok(())
	}
}

/// Rejections need no space per visited state. They exist only in a failing level, so
/// they never have to move when the visited set is dealt again between levels.
struct Partition<N: Note> {
	visited: Visited<N>,
	// Rejections are local to this partition and never need shards.
	rejected: Option<Box<Fingerprints>>,
	unchecked: bool,
}

impl<N: Note> Default for Partition<N> {
	fn default() -> Self {
		Self {
			visited: Visited::undealt(),
			rejected: None,
			unchecked: false,
		}
	}
}

impl<N: Note> Partition<N> {
	/// Under the partition lock, before any other worker can see this new entry. A cut
	/// or unwind leaves the partition closed to observations even after poison recovery.
	fn validate(&mut self, print: Fingerprint, check: impl FnOnce() -> Result<bool, Stopped>) -> Result<(), Stopped> {
		let unchecked = std::mem::replace(&mut self.unchecked, true);
		if !check()? {
			let _ = self.rejected.get_or_insert_default().note(print, ());
		}
		self.unchecked = unchecked;
		Ok(())
	}

	/// Only the broken target is off limits. An unrelated step in the same bin or
	/// another worker's next turn can precede the violation in serial order and panic.
	fn rejects(&self, print: Fingerprint) -> bool {
		self.unchecked || self.rejected.as_ref().is_some_and(|bad| bad.find(print).is_some())
	}
}

/// A link-free pass failed, the level overflowed the remaining state budget, or another worker halted.
struct Stopped;

struct Shared<'a, M, C, N: Note, D: Mode, G> {
	run: Run<'a, M, C, D>,
	engine: Engine,
	goal: &'a G,
	stations: Vec<Station<M, N>>,
	level: Padded<Level>,
	unclaimed: Padded<AtomicUsize>,
	admitted: Padded<AtomicUsize>,
	reached: Padded<AtomicUsize>,
	limit_overflow: Padded<AtomicBool>,
	counts: Option<Mutex<Stats>>,
	crew: Crew,
	stop: Mutex<Option<Stop<M, D::Hit>>>,
	panic: Mutex<Option<(Panic, bool)>>,
}

const PHASE_EXPAND: u8 = 0;
const PHASE_RESOLVE: u8 = 1;
const PHASE_COMMIT: u8 = 2;

/// The level being expanded, set before any thread starts it and left alone until all are done.
#[derive(Default)]
struct Level {
	before: AtomicUsize,
	depth: AtomicUsize,
	len: AtomicUsize,
	/// How many threads expand it, from the first.
	active: AtomicUsize,
	/// Whether its steps are offered to the goal.
	steps: AtomicBool,
	/// Which phase the crew is executing (`PHASE_EXPAND`, `PHASE_RESOLVE`, or `PHASE_COMMIT`).
	phase: AtomicU8,
	/// Whether `PHASE_RESOLVE` resolves numbered visited records.
	resolve_visited: AtomicBool,
	/// Whether `PHASE_RESOLVE` indexes observer batches for `PHASE_COMMIT`.
	parallel_commit: AtomicBool,
	/// Worker offsets used by the current numbered resolution and commit phases.
	offsets: Mutex<Vec<u32>>,
}

/// One thread's side of what it shares with the others.
#[repr(align(128))]
struct Station<M, N: Note> {
	/// A part of the visited set, for any thread to use. Every fingerprint belongs to one of the parts
	/// of the threads expanding the level, dealt again between two.
	partition: Padded<Mutex<Partition<N>>>,
	/// The states it reached for even levels and for odd ones, of which one is being claimed, by
	/// any thread, as the other is filled.
	frontier: [Mutex<Frontier<M>>; 2],
	/// The current block's base index, and the links for the next block.
	first: AtomicUsize,
	parents: Mutex<Vec<Node>>,
}

impl<M, N: Note> Default for Station<M, N> {
	fn default() -> Self {
		Self {
			partition: Padded::default(),
			frontier: [Mutex::default(), Mutex::default()],
			first: AtomicUsize::new(0),
			parents: Mutex::default(),
		}
	}
}

impl<M: Machine, C: Canonical<M>, N: Note, D: Mode, G: Observe<M>> Shared<'_, M, C, N, D, G> {
	/// Split the visited set, in `from` parts, into `to`, between two levels.
	fn deal(&self, from: usize, to: usize) {
		let whole = Visited::join(
			self.stations[..from]
				.iter()
				.map(|station| lock(&station.partition).visited.take()),
		);
		for (station, part) in self.stations.iter().zip(whole.split(to)) {
			lock(&station.partition).visited = part;
		}
	}

	/// Tell the first `active` threads to expand the level at `depth`, of `len` states, offering
	/// its steps to the goal if `steps`.
	fn start(&self, depth: usize, len: usize, active: usize, steps: bool) {
		self.level.depth.store(depth, Ordering::Relaxed);
		self.level.len.store(len, Ordering::Relaxed);
		self.level.active.store(active, Ordering::Relaxed);
		self.level.steps.store(steps, Ordering::Relaxed);
		self.crew.start(active);
	}

	fn interrupt(&self, stats: Stats, levels: Vec<usize>) -> Result<Search<M, D::Hit>, Restart> {
		if !G::LINKS {
			return Err(Restart::Stopped(stats, levels));
		}
		for station in &self.stations {
			let frontier = lock(&station.frontier[stats.depth % 2]);
			if let Some(state) = frontier.first() {
				let index = station.first.load(Ordering::Relaxed) as u32;
				return Ok(Search::Exceeded(
					Bound::Stopped,
					stats,
					levels,
					End {
						index,
						state: state.clone(),
						last: None,
					},
				));
			}
		}
		unreachable!("interrupted with unclaimed states")
	}

	fn admit(&self, new: usize) -> Result<(), Stopped> {
		if new != 0
			&& let Some(limit) = self.run.bounds.states
			&& self.admitted.fetch_add(new, Ordering::Relaxed) + new > limit
		{
			return Err(Stopped);
		}
		Ok(())
	}

	fn overflowed(&self) -> bool {
		self.run
			.bounds
			.states
			.is_some_and(|n| self.admitted.load(Ordering::Relaxed) > n)
	}

	fn past(&self, bound: Bound, via: impl FnOnce() -> Node, state: &M) {
		if lock(&self.stop).is_some() {
			return;
		}
		// Clone outside `self.stop` so panicking user Clone/Drop never poisons the mutex.
		let target = G::LINKS.then(|| {
			let node = via();
			Target {
				index: node.parent,
				event: Some(node.event),
				state: state.clone(),
			}
		});
		let mut discard = Some(Stop::Past(bound, target));
		{
			let mut stop = lock(&self.stop);
			if stop.is_none() {
				std::mem::swap(&mut *stop, &mut discard);
			}
		}
		drop(discard);
	}

	fn hit(&self, hit: D::Hit, index: u32, event: Option<u32>, state: &M) {
		let supersedes = |stop: &Option<Stop<M, D::Hit>>| !matches!(stop, Some(Stop::Hit(_, old)) if old.event.is_none() || event.is_some());
		if !supersedes(&lock(&self.stop)) {
			return;
		}
		// Clone and drop outside `self.stop` so panicking user code never poisons the mutex.
		let mut discard = Some(Stop::Hit(
			hit,
			Target {
				index,
				event,
				state: state.clone(),
			},
		));
		{
			let mut stop = lock(&self.stop);
			if supersedes(&stop) {
				std::mem::swap(&mut *stop, &mut discard);
			}
		}
		drop(discard);
	}

	fn keeps(&self, state: &M, via: impl FnOnce() -> Node) -> Result<bool, Stopped> {
		if let Some(hit) = self.run.mode.rule(ViolationKind::Invariant, || state.invariant()) {
			if !G::LINKS {
				return Err(Stopped);
			}
			let Node { parent, event } = via();
			self.hit(hit, parent, Some(event), state);
			return Ok(false);
		}
		Ok(true)
	}
}

/// No steps, for each thread to count from.
const NONE: Stats = Stats {
	distinct: 0,
	queue: 0,
	..Stats::START
};

impl Stats {
	fn add_steps(&mut self, steps: Self) {
		self.generated += steps.generated;
		self.refused += steps.refused;
		self.quiet += steps.quiet;
	}
}

/// One thread, with what it reuses from state to state and level to level.
struct Worker<'s, 'a, M: Machine, C: Canonical<M>, N: Note, D: Mode, G: Observe<M>> {
	/// Only worker zero can own the table before the first deal.
	prefix: Option<Prefix<C::Key, M>>,
	shared: &'s Shared<'a, M, C, N, D, G>,
	index: usize,
	local: G::Local,
	parents: Vec<Node>,
	/// The steps it took, the offered events refused, and the quiet states it expanded.
	stats: Stats,
	/// How long it took to expand the level, but for waiting on the others, if that is timed.
	busy: Option<Duration>,
	/// Whether it is asking the goal.
	observing: bool,
	/// The states it claimed and has yet to expand.
	claimed: Vec<M>,
	/// The new states it reached, for the next level.
	next: Frontier<M>,
	/// The bin it is filling for each part.
	bins: Vec<Bin<M>>,
	/// Emptied bins.
	idle: Vec<Bin<M>>,
	/// Full bins yet to be looked up.
	full: Vec<Bin<M>>,
	/// States to clone over, reusing what they allocated.
	spares: Vec<M>,
	/// Expanded source states retained while bins still refer to them. Slots are stable so a
	/// source can be released as soon as its last outgoing bin edge is consumed.
	sources: Vec<Option<M>>,
	source_refs: Vec<u32>,
	source_free: Vec<usize>,
	/// What a step builds its next state in, taken once that state is kept or binned.
	spare: Option<M>,
	events: Vec<M::Event>,
}

/// What a thread needs of the level it is expanding.
struct Turn<'v, N: Note> {
	/// The previous state count plus what this worker admitted in earlier turns of this level.
	base: usize,
	depth: usize,
	/// How many threads expand it.
	active: usize,
	/// Whether it is at the depth bound, so admits nothing, and any new state is past the bound.
	last: Option<Bound>,
	/// Whether its steps are offered to the goal.
	steps: bool,
	/// The visited set, held for the whole level by a thread expanding it alone.
	partition: Option<&'v mut Partition<N>>,
}

impl<'s, 'a, M, C, N, D, G> Worker<'s, 'a, M, C, N, D, G>
where
	M: Machine,
	C: Canonical<M>,
	N: Note,
	D: Mode,
	G: Observe<M>,
{
	fn new(shared: &'s Shared<'a, M, C, N, D, G>, index: usize) -> Self {
		Self {
			prefix: None,
			shared,
			index,
			local: Default::default(),
			parents: Vec::new(),
			stats: NONE,
			busy: None,
			observing: false,
			claimed: Vec::new(),
			next: Frontier::default(),
			bins: Vec::new(),
			idle: Vec::new(),
			full: Vec::new(),
			spares: Vec::new(),
			sources: Vec::new(),
			source_refs: Vec::new(),
			source_free: Vec::new(),
			spare: None,
			events: Vec::new(),
		}
	}

	/// At a barrier no worker holds the table. Finish rehashing and dropping
	/// keys on the caller before publishing the replacement to the stations.
	fn shard(&mut self) {
		if let Some(prefix) = self.prefix.take() {
			let table = prefix.split(self.shared.engine, |_, _| {});
			lock(&self.station().partition).visited = table;
		}
	}

	fn station(&self) -> &'s Station<M, N> {
		&self.shared.stations[self.index]
	}

	/// Expand each level this thread is told to until the pass is over, returning the steps taken.
	fn run(mut self) -> Stats {
		let crew = &self.shared.crew;
		crew.work(self.index, || self.level());
		self.stats
	}

	/// Expand the current level with the other threads until all are done or the pass must stop.
	fn level(&mut self) {
		// The pass stops once a thread panics, so no broken invariant is observed.
		match std::panic::catch_unwind(AssertUnwindSafe(|| {
			match self.shared.level.phase.load(Ordering::Acquire) {
				PHASE_RESOLVE => {
					self.resolve();
					Ok(())
				}
				PHASE_COMMIT => {
					self.commit();
					Ok(())
				}
				_ => self.expand(),
			}
		})) {
			Ok(Ok(())) => {}
			Ok(Err(Stopped)) => self.shared.crew.halt(),
			Err(panic) => {
				// The thread's own panic, so its message can reach the caller as a one-thread
				// search's would.
				lock(&self.shared.panic).get_or_insert((panic, self.observing));
				self.shared.crew.halt();
			}
		}
	}

	/// Resolve this worker's numbered visited records and index its level batch during the
	/// level barrier, reusing the existing crew threads.
	fn resolve(&mut self) {
		if self.shared.level.resolve_visited.load(Ordering::Relaxed) {
			let before = self.shared.level.before.load(Ordering::Relaxed);
			let offsets = lock(&self.shared.level.offsets).clone();
			lock(&self.station().partition).visited.resolve(before, &offsets);
		}
		if self.shared.level.parallel_commit.load(Ordering::Relaxed) {
			self.shared.goal.level_index(self.index);
		}
		let active = self.shared.level.active.load(Ordering::Relaxed);
		self.shared.crew.finish(self.index, active);
	}

	/// Pack this worker's contiguous partition of the completed level into observer output.
	fn commit(&mut self) {
		let active = self.shared.level.active.load(Ordering::Relaxed);
		let offsets = lock(&self.shared.level.offsets).clone();
		self.shared.goal.level_commit(self.index, active, &offsets);
		self.shared.crew.finish(self.index, active);
	}

	fn expand(&mut self) -> Result<(), Stopped> {
		let shared = self.shared;
		let station = self.station();
		let depth = shared.level.depth.load(Ordering::Relaxed);
		let active = shared.level.active.load(Ordering::Relaxed);
		let mut partition = (active == 1).then(|| lock(&station.partition));
		let turn = &mut Turn {
			base: if N::NUMBERED {
				shared.level.before.load(Ordering::Relaxed) + lock(&station.parents).len()
			} else {
				0
			},
			depth,
			active,
			last: shared
				.run
				.bounds
				.passed(shared.level.before.load(Ordering::Relaxed), depth),
			steps: shared.level.steps.load(Ordering::Relaxed),
			partition: partition.as_deref_mut(),
		};
		let start = self.busy.map(|_| Instant::now());
		shared.goal.exchange(&mut self.local, self.index);
		self.sweep(turn)?;
		shared.goal.exchange(&mut self.local, self.index);
		if let (Some(busy), Some(start)) = (&mut self.busy, start) {
			*busy += start.elapsed();
		}
		self.finish(turn);
		Ok(())
	}

	/// Expand states of the level until none are left to claim, and look up what they reach.
	fn sweep(&mut self, turn: &mut Turn<'_, N>) -> Result<(), Stopped> {
		let shared = self.shared;
		let Turn { depth, active, .. } = *turn;
		while self.bins.len() < active {
			self.bins.push(Bin::empty(self.bins.len()));
		}
		// Small claims balance the threads at the level's end, large ones contend less.
		let grain = (shared.level.len.load(Ordering::Relaxed) / (active * 16)).clamp(1, 256);
		// Its own states first, which are likely in its cache.
		let mut source = self.index;
		while let Some(first) = self.claim(depth, grain, &mut source) {
			while let Some(state) = self.claimed.pop() {
				let index = (first + self.claimed.len()) as u32;
				if shared.crew.stopped() {
					return Err(Stopped);
				}
				shared.goal.expand(&mut self.local, index, &state);
				if G::LINKS && (N::NUMBERED || turn.steps) && turn.active > 1 && turn.last.is_none() {
					// Keep one worker-local arena slot until every bin edge from this state is
					// consumed. This avoids an allocation for each source state.
					let source = self.reserve_source();
					self.step::<true>(index, &state, Some(source), turn)?;
					self.sources[source] = Some(state);
					if self.source_refs[source] == 0 {
						self.discard_source(source);
					}
					if !self.full.is_empty() {
						self.look_up(AHEAD * turn.active, turn)?;
					}
				} else {
					if N::NUMBERED || turn.steps {
						self.step::<true>(index, &state, None, turn)?;
					} else {
						self.step::<false>(index, &state, None, turn)?;
					}
					self.reuse(state);
				}
			}
			if shared.counts.is_some() {
				break;
			}
		}
		for i in 0..active {
			// Each thread from another part on, so they start apart.
			let part = (self.index + i) % active;
			if !self.bins[part].states.is_empty() {
				self.fill(part);
			}
		}
		self.look_up(0, turn)
	}

	/// Claim up to `grain` states of the level at `depth`, looking from thread `source`'s on;
	/// return the first index of the claim, or `None` when the frontier is empty.
	fn claim(&mut self, depth: usize, grain: usize, source: &mut usize) -> Option<usize> {
		let shared = self.shared;
		while shared.unclaimed.load(Ordering::Relaxed) > 0 {
			let claimed = lock(&shared.stations[*source].frontier[depth % 2]).drain_tail(grain, &mut self.claimed);
			if let Some(start) = claimed {
				shared.unclaimed.fetch_sub(self.claimed.len(), Ordering::Relaxed);
				return Some(shared.stations[*source].first.load(Ordering::Relaxed) + start);
			}
			*source = (*source + 1) % shared.stations.len();
		}
		None
	}

	fn step<const STEPS: bool>(
		&mut self,
		index: u32,
		state: &M,
		source: Option<usize>,
		turn: &mut Turn<'_, N>,
	) -> Result<(), Stopped> {
		let shared = self.shared;
		let mode = shared.run.mode;
		let mut events = std::mem::take(&mut self.events);
		events.clear();
		state.events(&mut events);
		let mut quiet = true;
		let mut past = false;
		for (position, event) in events.drain(..).enumerate() {
			if self.spare.is_none() {
				self.spare = self.spares.pop();
			}
			let Some(taken) = Taken::counted(state, &event, &mut self.spare, &mut self.stats) else {
				continue;
			};
			quiet = false;
			let after = taken.next.unwrap_or(state);
			let via = || Node {
				parent: index,
				event: u32::try_from(position).expect("more than 2^32 events"),
			};
			if let Some(hit) = mode.rule(taken.kind(), || taken.check(state, &event)) {
				if !G::LINKS {
					return Err(Stopped);
				}
				shared.hit(hit, index, Some(via().event), after);
				break;
			}
			let mut offer = |local: &mut G::Local| {
				self.observing = true;
				let hit = shared
					.goal
					.offer(local, &Offer::step(state, &event, after), turn.depth + 1, index, None);
				self.observing = false;
				hit
			};
			if let Some(hit) = mode.found()
				&& offer(&mut self.local)
			{
				shared.hit(hit, index, Some(via().event), after);
				break;
			}
			// This source's own cut is in event order. Only transitions and
			// find goals still matter, exactly as in a serial search.
			if STEPS && past {
				continue;
			}
			let Some(next) = taken.next else {
				// A stay targets the source, checked in an earlier level.
				if STEPS && turn.steps {
					offer(&mut self.local);
				}
				continue;
			};
			// When a bound can cut the observed steps, look them up in event order.
			// A later bin could otherwise hide an earlier edge or publish one past the cut.
			if turn.partition.is_some() || (STEPS && turn.last.is_some()) {
				let next_index = turn.base + self.next.len();
				let fits = !N::NUMBERED || shared.goal.fits(next_index);
				let print;
				let mut exact = None;
				if let Some(prefix) = &mut self.prefix {
					debug_assert_eq!(turn.active, 1);
					let key = shared.run.canonical.key(next);
					print = shared.engine.digest(&*key);
					match prefix.probe(
						key,
						print,
						shared.engine,
						turn.last.is_none() && fits,
						None,
						|| (turn.depth + 1, via(), next),
						|target, cp_index, start, steps| shared.run.restore(target, cp_index, start, steps, None),
					) {
						Probe::Hit(i) => exact = Some(Err(N::new(0, i as usize))),
						Probe::New => exact = Some(Ok(())),
						Probe::Miss if turn.last.is_some() => exact = Some(Ok(())),
						Probe::Miss if !fits => {
							shared.admit(1)?;
							shared.limit_overflow.store(true, Ordering::Relaxed);
							return Err(Stopped);
						}
						Probe::Miss => {
							let prefix = self.prefix.take().expect("worker zero owns the prefix");
							let table = prefix.split(shared.engine, |_, _| {});
							turn.partition.as_mut().expect("worker zero owns the table").visited = table;
						}
					}
				} else {
					print = fingerprint(shared.run.canonical, shared.engine, next);
				}
				let (to, new) = if let Some(bound) = turn.last {
					let to = match &turn.partition {
						Some(part) => exact.map_or_else(|| part.visited.find(print), Result::err),
						None => lock(&shared.stations[part(print, turn.active)].partition)
							.visited
							.find(print),
					};
					let Some(to) = to else {
						shared.past(bound, via, next);
						past = true;
						continue;
					};
					(to, false)
				} else if !fits {
					let part = turn.partition.as_mut().expect("only a single worker admits inline");
					let Some(to) = exact.map_or_else(|| part.visited.find(print), Result::err) else {
						shared.admit(1)?;
						shared.limit_overflow.store(true, Ordering::Relaxed);
						return Err(Stopped);
					};
					(to, false)
				} else {
					let part = turn.partition.as_mut().expect("only a single worker admits inline");
					let number = N::new(self.index, next_index);
					match exact.unwrap_or_else(|| part.visited.note(print, number)) {
						Ok(()) => {
							part.validate(print, || {
								shared.admit(1)?;
								shared.keeps(next, via)
							})?;
							(number, true)
						}
						Err(to) => (to, false),
					}
				};
				if STEPS && turn.partition.as_ref().is_none_or(|part| !part.rejects(print)) {
					if N::NUMBERED {
						let slot = shared.goal.reserve(&mut self.local);
						shared.goal.edge(
							&mut self.local,
							slot,
							index,
							to.number(),
							&Offer::step(state, &event, next),
						);
					}
					if turn.steps {
						offer(&mut self.local);
					}
				}
				if new {
					if G::LINKS {
						self.parents.push(via());
					}
					self.next.push(self.spare.take().expect("stepped"));
				}
				continue;
			}
			let print = fingerprint(shared.run.canonical, shared.engine, next);
			let part = part(print, turn.active);
			let bin = &mut self.bins[part];
			bin.prints.push(print);
			if G::LINKS {
				bin.parents.push(via());
			}
			bin.states.push(self.spare.take().expect("stepped"));
			if N::NUMBERED {
				bin.edges
					.push((shared.goal.reserve(&mut self.local), Number::default()));
			}
			if let Some(source) = source {
				self.source_refs[source] += 1;
				bin.from
					.push((u32::try_from(source).expect("more than 2^32 source states"), event));
			}
			if bin.states.len() == BIN {
				self.fill(part);
				if source.is_none() {
					self.look_up(AHEAD * turn.active, turn)?;
				}
			}
		}
		self.events = events;
		self.stats.quiet += usize::from(quiet);
		self.observing = true;
		let found = shared
			.goal
			.offer(&mut self.local, &Offer::State { state, quiet }, turn.depth, index, None);
		self.observing = false;
		if found && let Some(hit) = mode.found() {
			shared.hit(hit, index, None, state);
		}
		if quiet && let Some(hit) = mode.rule(ViolationKind::Quiet, || state.quiet()) {
			if !G::LINKS {
				return Err(Stopped);
			}
			shared.hit(hit, index, None, state);
		}
		Ok(())
	}

	/// Keep `state` to clone over, unless it holds nothing worth reusing.
	fn reuse(&mut self, state: M) {
		if std::mem::needs_drop::<M>() && self.spares.len() < SPARES {
			self.spares.push(state);
		}
	}

	fn reserve_source(&mut self) -> usize {
		if let Some(source) = self.source_free.pop() {
			self.source_refs[source] = 0;
			return source;
		}
		let source = self.sources.len();
		self.sources.push(None);
		self.source_refs.push(0);
		source
	}

	/// Release one bin's reference to an expanded state, returning it to the spare arena once
	/// the final reference is consumed.
	fn release_source(&mut self, source: usize) {
		self.source_refs[source] -= 1;
		if self.source_refs[source] == 0 {
			self.discard_source(source);
		}
	}

	fn discard_source(&mut self, source: usize) {
		if let Some(state) = self.sources[source].take() {
			self.source_free.push(source);
			self.reuse(state);
		}
	}

	/// Set the bin for `part` aside to look up, starting another.
	fn fill(&mut self, part: usize) {
		let mut empty = self.idle.pop().unwrap_or_else(|| Bin::empty(part));
		empty.part = part;
		self.full.push(std::mem::replace(&mut self.bins[part], empty));
	}

	/// Look up the full bins whose part no other thread holds, then wait for the parts of others
	/// until at most `ahead` are left.
	fn look_up(&mut self, ahead: usize, turn: &Turn<'_, N>) -> Result<(), Stopped> {
		let shared = self.shared;
		for i in (0..self.full.len()).rev() {
			if let Some(mut part) = try_lock(&shared.stations[self.full[i].part].partition) {
				let mut bin = self.full.swap_remove(i);
				bin.look_up(&mut part, shared, turn.last, self.index, turn.base + self.next.len())?;
				drop(part);
				self.keep(bin, turn.depth, turn.steps)?;
			}
		}
		while self.full.len() > ahead {
			if shared.crew.stopped() {
				return Err(Stopped);
			}
			let mut bin = self.full.pop().expect("more than `ahead`");
			bin.look_up(
				&mut lock(&shared.stations[bin.part].partition),
				shared,
				turn.last,
				self.index,
				turn.base + self.next.len(),
			)?;
			self.keep(bin, turn.depth, turn.steps)?;
		}
		Ok(())
	}

	fn keep(&mut self, mut bin: Bin<M>, depth: usize, steps: bool) -> Result<(), Stopped> {
		let shared = self.shared;
		let new = std::mem::take(&mut bin.new);
		let rejected = std::mem::take(&mut bin.rejected);
		let checked = !bin.from.is_empty();
		if !checked {
			shared.admit(new.count_ones() as usize)?;
		}
		for (i, state) in bin.states.iter().enumerate() {
			if !checked && new >> i & 1 != 0 {
				shared.keeps(state, || bin.parents[i])?;
			}
		}
		for (i, ((source, event), after)) in bin.from.drain(..).zip(&bin.states).enumerate() {
			let source = source as usize;
			if rejected >> i & 1 == 0 {
				let before = self.sources[source].as_ref().expect("source arena slot");
				if N::NUMBERED {
					let (slot, to) = bin.edges[i];
					shared.goal.edge(
						&mut self.local,
						slot,
						bin.parents[i].parent,
						to,
						&Offer::step(before, &event, after),
					);
				}
				if steps {
					self.observing = true;
					shared.goal.offer(
						&mut self.local,
						&Offer::step(before, &event, after),
						depth + 1,
						bin.parents[i].parent,
						None,
					);
					self.observing = false;
				}
			}
			self.release_source(source);
		}
		for (i, state) in bin.states.drain(..).enumerate() {
			if new >> i & 1 == 0 {
				self.reuse(state);
				continue;
			}
			if G::LINKS {
				self.parents.push(bin.parents[i]);
			}
			self.next.push(state);
		}
		bin.prints.clear();
		bin.parents.clear();
		bin.edges.clear();
		self.idle.push(bin);
		Ok(())
	}

	/// Hand over the next level's states, then wait on the first thread until every one is done.
	fn finish(&mut self, turn: &mut Turn<'_, N>) {
		let shared = self.shared;
		let reached = self.next.len();
		if G::LINKS {
			lock(&self.station().parents).append(&mut self.parents);
			trim_vec(&mut self.parents, reached);
		}
		{
			let mut next = lock(&self.station().frontier[(turn.depth + 1) % 2]);
			next.append(&mut self.next);
		}
		if let Some(counts) = &shared.counts {
			lock(counts).add_steps(std::mem::replace(&mut self.stats, NONE));
		}
		shared.reached.fetch_add(reached, Ordering::Relaxed);
		shared.crew.finish(self.index, turn.active);
	}
}

#[cfg(test)]
mod test;
