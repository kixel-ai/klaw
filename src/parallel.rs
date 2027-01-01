//! One breadth-first expansion per level for safety, reachability and graph properties.
//! The crew grows with the frontier. Each worker batches lookups by visited partition
//! and keeps the states it discovers.
//! Only the level boundary orders workers: prefix sums give their next frontiers dense indices.
//! A parent link names a state of an earlier level, so stealing work never changes a path.
//!
//! A plain check omits the links until it needs a trace. Searches for witnesses keep them from
//! the start. In either case events stay local, including events that aren't Send.

use std::borrow::Cow;
use std::ops::ControlFlow;
use std::panic::AssertUnwindSafe;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use crate::builder::Parallel;
use crate::coverage::Offer;
use crate::hash::Engine;
use crate::matching::{Canonical, Matching, Note, Number, SHARDS, Visited, part};
use crate::progress::Hook;
use crate::search::{At, End, Mode, Names, Node, ReplayLimit, Run, Search};
use crate::step::Taken;
use crate::{Bound, Machine, Stats, ViolationKind};

mod crew;

pub(crate) use crew::lock;
use crew::{Crew, Halt, Padded, try_lock};

type Panic = crate::panic::Payload;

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
	fn level(&self, _: usize, _: &[u32]) {}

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
/// yields to either, even if the bound cut off observations from another state.
enum Stop<M, H> {
	Hit(H, Target<M>),
	// Without links, only the bound is known until the replay.
	Past(Bound, Option<Target<M>>),
}

/// A worker panic, possibly in a speculative goal, or a cut through a level.
pub(crate) enum Restart {
	Panic {
		payload: Panic,
		depth: usize,
		speculative: bool,
	},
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
			Restart::Stopped(..) | Restart::Trace(..) => unreachable!("reconstruction keeps links"),
		}
	}

	pub(crate) fn completed(self) {
		match self {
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
	C::Key: Send,
	D: Mode + Sync,
{
	pub(crate) fn parallel<K>(
		self,
		workers: Parallel,
		goal: &mut impl Observe<M>,
		names: Names<'_>,
		nodes: &mut Vec<Node>,
		progress: &mut Hook<'_>,
	) -> Search<M, D::Hit>
	where
		K: Matching<C::Key>,
		K::Shard: Send,
	{
		let mut visited = Visited::<C::Key, K>::default();
		let mut result = if goal.empty() {
			self.pass::<K, _>(workers, &Bare, names, nodes, progress, &mut visited)
		} else {
			self.pass::<K, _>(workers, goal, names, nodes, progress, &mut visited)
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
			let replay = self.pass::<K, _>(workers, goal, names, nodes, &mut stop, &mut visited);
			let Ok(Search::Exceeded(Bound::Stopped, _, replayed, end)) = replay else {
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
			result = run.pass::<K, _>(workers, goal, names, nodes, &mut Hook::default(), &mut visited);
			assert!(
				match &result {
					Ok(Search::Done(_)) => false,
					Ok(Search::Exceeded(replayed, ..)) => Some(*replayed) == bound,
					Ok(Search::Hit(..)) => bound.is_none(),
					Err(_) => true,
				},
				"a second search found no violation where the first stopped: check determinism, \
				 agreement of states sharing a key, and whether `Hash` skips fields compared by `Eq` under `fingerprint`"
			);
		}
		let restart = match result {
			Ok(result) => return result,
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
		let result = run.search(
			(!goal.empty()).then_some(observe),
			names,
			&mut Visited::<C::Key, K>::default(),
			nodes,
			resumed,
		);
		if let Search::Done(_) = result {
			restart.completed();
		}
		result
	}

	pub(crate) fn pass<K, G: Observe<M>>(
		self,
		workers: Parallel,
		goal: &G,
		names: Names<'_>,
		nodes: &mut Vec<Node>,
		progress: &mut Hook<'_>,
		visited: &mut Visited<C::Key, K>,
	) -> Result<Search<M, D::Hit>, Restart>
	where
		K: Matching<C::Key>,
		K::Shard: Send,
	{
		let start = match self.blame(nodes, names, |tree, at| {
			if G::LINKS {
				self.start(visited, tree, at)
			} else {
				self.start(visited, &mut (), at)
			}
		}) {
			Ok(level) => level,
			Err(search) => return Ok(search),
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
			counts: progress.is_set().then(|| Mutex::new(NONE)),
			crew: Crew::new(threads),
			stop: Mutex::new(None),
			invalid: Padded::default(),
			missed: AtomicBool::new(false),
			panic: Mutex::new(None),
		};
		*lock(&shared.stations[0].visited) = std::mem::take(visited);
		*lock(&shared.stations[0].frontier[0]) = start.queue.into();

		let mut stats = start.stats;
		let mut levels = start.levels;
		thread::scope(|scope| {
			let halt = Halt(&shared.crew);
			let mut handles = Vec::new();
			let mut own = Worker::new(&shared, 0);
			let mut spread = Spread::new(workers.spread);
			let mut parts = 1;
			let mut len = 1;
			let mut offsets = Vec::new();
			loop {
				let before = stats.distinct;
				if progress.is_set() && progress.explore(stats, &levels) {
					return shared.interrupt(stats, levels);
				}
				let active = spread.active(len, threads);
				if active != parts {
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
						return shared.interrupt(stats, levels);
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
				if G::LINKS && stop.is_none() {
					offsets.clear();
					for station in &shared.stations[..active] {
						// Appending this block advances nodes.len() to the next worker's base.
						if K::Note::NUMBERED {
							offsets.push((nodes.len() - before) as u32);
						}
						station.first.store(nodes.len(), Ordering::Relaxed);
						nodes.append(&mut lock(&station.parents));
					}
					debug_assert_eq!(nodes.len(), stats.distinct);
					u32::try_from(stats.distinct - 1).expect("more than 2^32 states");
					if K::Note::NUMBERED {
						if active > 1 && len != 0 {
							*lock(&shared.level.offsets) = offsets.clone();
							shared.level.resolve.store(true, Ordering::Release);
							shared.crew.start(active);
							own.level();
							shared.level.resolve.store(false, Ordering::Release);
							if shared.crew.stopped() {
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
						goal.level(stats.distinct, &offsets);
						if len == 0 {
							*visited = Visited::join(
								shared.stations[..active]
									.iter()
									.map(|station| std::mem::take(&mut *lock(&station.visited))),
							);
						}
					}
				}
				if len == 0 || stop.is_some() {
					drop(halt);
					for handle in handles {
						stats.add_steps(handle.join().unwrap_or_else(|panic| std::panic::resume_unwind(panic)));
					}
					stats.add_steps(own.stats);
					return match stop {
						None => Ok(Search::Done(stats)),
						Some(Stop::Hit(hit, target)) => Ok(Search::Hit(hit, stats, target.end(nodes))),
						Some(Stop::Past(bound, None)) => Err(Restart::Trace(stats.depth, Some(bound))),
						// A different state may precede the cut in serial order.
						// Don't lose a panic on its suppressed edge. Wait for the
						// whole level so a known violation still wins over the cut.
						Some(Stop::Past(_, Some(_))) if shared.missed.load(Ordering::Relaxed) => Err(Restart::Boundary),
						Some(Stop::Past(bound, Some(target))) => {
							Ok(Search::Exceeded(bound, stats, levels, target.end(nodes)))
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
struct Bin<M: Machine, C: Canonical<M>, K: Matching<C::Key>> {
	/// The part their probes belong to.
	part: usize,
	probes: Vec<K::Probe>,
	parents: Vec<Node>,
	states: Vec<M>,
	/// The key of each state, unless the state is its own.
	keys: Vec<C::Key>,
	/// The expanded source slot and event of the step into each, if steps are offered, or else empty.
	from: Vec<(u32, M::Event)>,
	/// For graph recording only, the reserved edge and its target.
	edges: Vec<(usize, Number)>,
	/// A bit for each state, set if it was not visited before.
	new: u64,
}

impl<M: Machine, C: Canonical<M>, K: Matching<C::Key>> Bin<M, C, K> {
	fn empty(part: usize) -> Self {
		Self {
			part,
			probes: Vec::with_capacity(BIN),
			parents: Vec::new(),
			states: Vec::with_capacity(BIN),
			keys: Vec::new(),
			from: Vec::new(),
			edges: Vec::new(),
			new: 0,
		}
	}

	/// With an edge observer the invariant must hold before another worker can see the
	/// entry. Otherwise check new states just outside the lock, keeping critical sections short.
	fn look_up<D: Mode, G: Observe<M>>(
		&mut self,
		visited: &mut Visited<C::Key, K>,
		shared: &Shared<'_, M, C, K, D, G>,
		last: Option<Bound>,
		worker: usize,
		mut next: usize,
	) -> Result<(), Stopped> {
		let steps = !self.from.is_empty();
		for (i, &probe) in self.probes.iter().enumerate() {
			let state = &self.states[i];
			let key = match self.keys.get(i) {
				Some(key) => Cow::Borrowed(key),
				None => shared.run.canonical.key(state),
			};
			let to = if let Some(bound) = last {
				let Some(to) = visited.find(&key, probe) else {
					shared.past(bound, || self.parents[i], state);
					continue;
				};
				to
			} else {
				let number = K::Note::new(worker, next);
				match visited.note(&key, probe, number) {
					Err(to) => to,
					Ok(()) => {
						// No other thread sees the entry until we unlock. Validate it here
						// before publishing any edge or goal observation for this state.
						// A cut through the level or an unwind must invalidate it too.
						if steps {
							let pending = Unchecked(&shared.invalid);
							shared.admit(1)?;
							shared.keeps(state, || self.parents[i])?;
							std::mem::forget(pending);
						}
						self.new |= 1 << i;
						next += 1;
						number
					}
				}
			};
			if K::Note::NUMBERED {
				self.edges[i].1 = to.number();
			}
		}
		Ok(())
	}
}

/// Invalidate observations before releasing the bin lock if admission or invariant validation
/// cuts this level partway through. Forgotten once the entry has been checked.
struct Unchecked<'a>(&'a AtomicBool);

impl Drop for Unchecked<'_> {
	fn drop(&mut self) {
		self.0.store(true, Ordering::Relaxed);
	}
}

/// A link-free pass failed, the level overflowed the remaining state budget, or another worker halted.
struct Stopped;

struct Shared<'a, M, C: Canonical<M>, K: Matching<C::Key>, D: Mode, G> {
	run: Run<'a, M, C, D>,
	engine: Engine,
	goal: &'a G,
	stations: Vec<Station<M, C, K>>,
	level: Padded<Level>,
	unclaimed: Padded<AtomicUsize>,
	admitted: Padded<AtomicUsize>,
	reached: Padded<AtomicUsize>,
	counts: Option<Mutex<Stats>>,
	crew: Crew,
	stop: Mutex<Option<Stop<M, D::Hit>>>,
	/// Stop offering steps once a bound is passed or an entry may be unchecked.
	invalid: Padded<AtomicBool>,
	/// A cut prevented a different source from offering a visited edge.
	missed: AtomicBool,
	panic: Mutex<Option<(Panic, bool)>>,
}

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
	/// Whether the crew is resolving numbered visited records at the level barrier.
	resolve: AtomicBool,
	/// Worker offsets used by the current numbered resolution phase.
	offsets: Mutex<Vec<u32>>,
}

/// One thread's side of what it shares with the others.
#[repr(align(128))]
struct Station<M, C: Canonical<M>, K: Matching<C::Key>> {
	/// A part of the visited set, for any thread to use. Every probe belongs to one of the parts
	/// of the threads expanding the level, dealt again between two.
	visited: Padded<Mutex<Visited<C::Key, K>>>,
	/// The states it reached for even levels and for odd ones, of which one is being claimed, by
	/// any thread, as the other is filled.
	frontier: [Mutex<Vec<M>>; 2],
	/// The current block's base index, and the links for the next block.
	first: AtomicUsize,
	parents: Mutex<Vec<Node>>,
}

impl<M, C: Canonical<M>, K: Matching<C::Key>> Default for Station<M, C, K> {
	fn default() -> Self {
		Self {
			visited: Padded::default(),
			frontier: [Mutex::default(), Mutex::default()],
			first: AtomicUsize::new(0),
			parents: Mutex::default(),
		}
	}
}

impl<M: Machine, C: Canonical<M>, K: Matching<C::Key>, D: Mode, G: Observe<M>> Shared<'_, M, C, K, D, G> {
	/// Split the visited set, in `from` parts, into `to`, between two levels.
	fn deal(&self, from: usize, to: usize) {
		let whole = Visited::join(
			self.stations[..from]
				.iter()
				.map(|station| std::mem::take(&mut *lock(&station.visited))),
		);
		for (station, part) in self.stations.iter().zip(whole.split(to)) {
			*lock(&station.visited) = part;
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
		lock(&self.stop).get_or_insert_with(|| {
			let target = G::LINKS.then(|| {
				let node = via();
				Target {
					index: node.parent,
					event: Some(node.event),
					state: state.clone(),
				}
			});
			Stop::Past(bound, target)
		});
		self.invalid.store(true, Ordering::Relaxed);
	}

	fn hit(&self, hit: D::Hit, index: u32, event: Option<u32>, state: &M) {
		let mut stop = lock(&self.stop);
		match &*stop {
			Some(Stop::Hit(_, old)) if old.event.is_none() || event.is_some() => return,
			_ => {}
		}
		*stop = Some(Stop::Hit(
			hit,
			Target {
				index,
				event,
				state: state.clone(),
			},
		));
	}

	fn keeps(&self, state: &M, via: impl FnOnce() -> Node) -> Result<(), Stopped> {
		if let Some(hit) = self.run.mode.rule(ViolationKind::Invariant, || state.invariant()) {
			if !G::LINKS {
				return Err(Stopped);
			}
			self.invalid.store(true, Ordering::Relaxed);
			let Node { parent, event } = via();
			self.hit(hit, parent, Some(event), state);
		}
		Ok(())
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
struct Worker<'s, 'a, M: Machine, C: Canonical<M>, K: Matching<C::Key>, D: Mode, G: Observe<M>> {
	shared: &'s Shared<'a, M, C, K, D, G>,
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
	next: Vec<M>,
	/// The bin it is filling for each part.
	bins: Vec<Bin<M, C, K>>,
	/// Emptied bins.
	idle: Vec<Bin<M, C, K>>,
	/// Full bins yet to be looked up.
	full: Vec<Bin<M, C, K>>,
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
struct Turn<'v, M, K: Matching<M>> {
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
	visited: Option<&'v mut Visited<M, K>>,
}

impl<'s, 'a, M, C, K, D, G> Worker<'s, 'a, M, C, K, D, G>
where
	M: Machine,
	C: Canonical<M>,
	K: Matching<C::Key>,
	D: Mode,
	G: Observe<M>,
{
	fn new(shared: &'s Shared<'a, M, C, K, D, G>, index: usize) -> Self {
		Self {
			shared,
			index,
			local: Default::default(),
			parents: Vec::new(),
			stats: NONE,
			busy: None,
			observing: false,
			claimed: Vec::new(),
			next: Vec::new(),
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

	fn station(&self) -> &'s Station<M, C, K> {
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
			if self.shared.level.resolve.load(Ordering::Acquire) {
				self.resolve();
				Ok(())
			} else {
				self.expand()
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

	/// Resolve this worker's numbered visited records during the level barrier. The existing crew
	/// threads perform this phase, avoiding a fresh OS thread for every level.
	fn resolve(&mut self) {
		let before = self.shared.level.before.load(Ordering::Relaxed);
		let offsets = lock(&self.shared.level.offsets).clone();
		lock(&self.station().visited).resolve(before, &offsets);
		let active = self.shared.level.active.load(Ordering::Relaxed);
		self.shared.crew.finish(self.index, active);
	}

	fn expand(&mut self) -> Result<(), Stopped> {
		let shared = self.shared;
		let station = self.station();
		let depth = shared.level.depth.load(Ordering::Relaxed);
		let active = shared.level.active.load(Ordering::Relaxed);
		let mut visited = (active == 1).then(|| lock(&station.visited));
		let turn = &mut Turn {
			base: if K::Note::NUMBERED {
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
			visited: visited.as_deref_mut(),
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
	fn sweep(&mut self, turn: &mut Turn<'_, C::Key, K>) -> Result<(), Stopped> {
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
				if G::LINKS && (K::Note::NUMBERED || turn.steps) && turn.active > 1 && turn.last.is_none() {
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
					if K::Note::NUMBERED || turn.steps {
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
			let mut states = lock(&shared.stations[*source].frontier[depth % 2]);
			let start = states.len().saturating_sub(grain);
			self.claimed.extend(states.drain(start..));
			drop(states);
			if !self.claimed.is_empty() {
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
		turn: &mut Turn<'_, C::Key, K>,
	) -> Result<(), Stopped> {
		let shared = self.shared;
		let mode = shared.run.mode;
		let mut events = std::mem::take(&mut self.events);
		events.clear();
		state.events(&mut events);
		let mut quiet = true;
		let mut past = false;
		let observe = || {
			if !shared.invalid.load(Ordering::Relaxed) {
				return true;
			}
			if turn.last.is_some() {
				shared.missed.store(true, Ordering::Relaxed);
			}
			false
		};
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
				if STEPS && turn.steps && observe() {
					offer(&mut self.local);
				}
				continue;
			};
			let key = shared.run.canonical.key(next);
			let probe = K::probe(shared.engine, &key);
			// When a bound can cut the observed steps, look them up in event order.
			// A later bin could otherwise hide an earlier edge or publish one past the cut.
			if turn.visited.is_some() || (STEPS && turn.last.is_some()) {
				let (to, new) = if let Some(bound) = turn.last {
					let to = match &turn.visited {
						Some(visited) => visited.find(&key, probe),
						None => {
							let part = part::<C::Key, K>(probe, turn.active);
							lock(&shared.stations[part].visited).find(&key, probe)
						}
					};
					let Some(to) = to else {
						shared.past(bound, via, next);
						past = true;
						continue;
					};
					(to, false)
				} else {
					let visited = turn.visited.as_mut().expect("only a single worker admits inline");
					let number = K::Note::new(self.index, turn.base + self.next.len());
					match visited.note(&key, probe, number) {
						Ok(()) => {
							shared.admit(1)?;
							shared.keeps(next, via)?;
							(number, true)
						}
						Err(to) => (to, false),
					}
				};
				drop(key);
				if STEPS && observe() {
					if K::Note::NUMBERED {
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
			let key = match key {
				Cow::Borrowed(_) => None,
				Cow::Owned(key) => Some(key),
			};
			let part = part::<C::Key, K>(probe, turn.active);
			let bin = &mut self.bins[part];
			bin.probes.push(probe);
			if G::LINKS {
				bin.parents.push(via());
			}
			bin.states.push(self.spare.take().expect("stepped"));
			bin.keys.extend(key);
			if K::Note::NUMBERED {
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
	fn look_up(&mut self, ahead: usize, turn: &Turn<'_, C::Key, K>) -> Result<(), Stopped> {
		let shared = self.shared;
		for i in (0..self.full.len()).rev() {
			if let Some(mut visited) = try_lock(&shared.stations[self.full[i].part].visited) {
				let mut bin = self.full.swap_remove(i);
				bin.look_up(&mut visited, shared, turn.last, self.index, turn.base + self.next.len())?;
				drop(visited);
				self.keep(bin, turn.depth, turn.steps)?;
			}
		}
		while self.full.len() > ahead {
			if shared.crew.stopped() {
				return Err(Stopped);
			}
			let mut bin = self.full.pop().expect("more than `ahead`");
			bin.look_up(
				&mut lock(&shared.stations[bin.part].visited),
				shared,
				turn.last,
				self.index,
				turn.base + self.next.len(),
			)?;
			self.keep(bin, turn.depth, turn.steps)?;
		}
		Ok(())
	}

	fn keep(&mut self, mut bin: Bin<M, C, K>, depth: usize, steps: bool) -> Result<(), Stopped> {
		let shared = self.shared;
		let new = std::mem::take(&mut bin.new);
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
			if !shared.invalid.load(Ordering::Relaxed) {
				let before = self.sources[source].as_ref().expect("source arena slot");
				if K::Note::NUMBERED {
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
		bin.probes.clear();
		bin.keys.clear();
		bin.parents.clear();
		bin.edges.clear();
		self.idle.push(bin);
		Ok(())
	}

	/// Hand over the next level's states, then wait on the first thread until every one is done.
	fn finish(&mut self, turn: &mut Turn<'_, C::Key, K>) {
		let shared = self.shared;
		let reached = self.next.len();
		if G::LINKS {
			lock(&self.station().parents).append(&mut self.parents);
		}
		{
			let mut next = lock(&self.station().frontier[(turn.depth + 1) % 2]);
			if next.is_empty() {
				std::mem::swap(&mut *next, &mut self.next);
			} else {
				debug_assert!(shared.counts.is_some(), "a state left unclaimed");
				next.append(&mut self.next);
			}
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
