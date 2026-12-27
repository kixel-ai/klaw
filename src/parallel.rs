//! The first pass of a check on several threads: level by level, each level's states
//! expanded by every thread at once into a visited set split into a part for each.
//!
//! The threads are spawned once a level is first wide enough for them, and stay for the rest of
//! the pass. A thread stepping a state collects its successors in a [`Bin`] for each part, and
//! locks the part once for the whole bin, setting it aside while another thread holds the part.
//! So a thread the host suspends holds up the others only if it was looking a bin up, or at the
//! level's end. New states stay with the thread that reached them for the next level, and it
//! reuses the rest.
//!
//! The pass keeps no way into any state. Where it stops, the caller [searches again](record),
//! keeping them, so a trace and every reported count are the one-thread search's own.

use std::any::Any;
use std::borrow::Cow;
use std::panic::AssertUnwindSafe;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use crate::coverage::Offer;
use crate::hash::Engine;
use crate::matching::{Canonical, Matching, SHARDS, Visited, part};
use crate::progress::Hook;
use crate::search::{Check, Mode, Run};
use crate::step::Taken;
use crate::{Machine, Parallel, Stats, ViolationKind};

mod crew;
pub(crate) mod record;

use crew::{Crew, Halt, Padded, lock, try_lock};

/// How a pass ended.
pub(crate) enum Pass {
	/// Every reachable state visited, with no rule broken.
	Done(Stats),
	Stopped(Stop),
}

/// Where a pass stopped.
pub(crate) struct Stop {
	/// Counts through the last completed batch, at the depth where the pass stopped.
	pub(crate) stats: Stats,
	/// When interrupted by the caller, replay only to the first state of this level.
	pub(crate) interrupted: Option<u32>,
	/// The first panic of a thread, which one thread need not reach: it may stop first at a
	/// state of the level that comes earlier in its order.
	pub(crate) panic: Option<Panic>,
	/// Whether the goal is what panicked.
	pub(crate) observing: bool,
}

impl Stop {
	fn initial(panic: Option<Panic>) -> Self {
		Self {
			stats: Stats::START,
			interrupted: None,
			panic,
			observing: false,
		}
	}
}

/// What a thread panicked with.
pub(crate) type Panic = Box<dyn Any + Send>;

impl<M, C> Run<'_, M, C, Check>
where
	M: Machine + Send + Sync,
	C: Canonical<M> + Sync,
	C::Key: Send,
{
	/// Visit every reachable state level by level on up to the threads of `workers`, a level
	/// getting as many as its [`Spread`] says, matching states by their canonical keys, until
	/// a broken rule or a bound stops the search. `goal` is given a level's steps only if `steps`
	/// says so before it is expanded, each once the state it reaches is admitted and keeps the
	/// invariant.
	pub(crate) fn pass<K>(
		self,
		workers: Parallel,
		goal: &(impl Fn(&Offer<'_, M>, usize) + Sync),
		steps: impl Fn() -> bool,
		progress: &mut Hook<'_>,
	) -> Pass
	where
		K: Matching<C::Key>,
		K::Small: Send,
		K::Shard: Send,
	{
		let Parallel { threads, spread } = workers;
		if self.bounds.full(0).is_some() {
			return Pass::Stopped(Stop {
				stats: NONE,
				..Stop::initial(None)
			});
		}
		let engine = Engine::detect();
		let mut visited = Visited::<C::Key, K>::default();
		// A panic here stops the pass, as a thread's does, for the search on one thread to name.
		let admit = std::panic::catch_unwind(AssertUnwindSafe(|| {
			if self
				.mode
				.rule(ViolationKind::Invariant, || self.init.invariant())
				.is_some()
			{
				return false;
			}
			let key = self.canonical.key(self.init);
			visited.insert(&key, K::probe(engine, &key));
			true
		}));
		match admit {
			Ok(true) => {}
			Ok(false) => return Pass::Stopped(Stop::initial(None)),
			Err(panic) => {
				return Pass::Stopped(Stop::initial(Some(panic)));
			}
		}
		// A part past the last shard would hold none.
		let threads = threads.get().min(SHARDS);
		let shared = Shared {
			run: self,
			engine,
			goal,
			stations: (0..threads).map(|_| Station::default()).collect(),
			level: Padded(Level::default()),
			unclaimed: Padded(AtomicUsize::new(1)),
			admitted: Padded(AtomicUsize::new(1)),
			reached: Padded::default(),
			counts: progress.is_set().then(|| Mutex::new(NONE)),
			crew: Crew::new(threads),
			panic: Mutex::new(None),
		};
		*lock(&shared.stations[0].visited) = visited;
		lock(&shared.stations[0].frontier[0]).push(self.init.clone());

		let mut stats = Stats::START;
		let mut levels = Vec::new();
		let mut interrupted = None;
		let done = thread::scope(|scope| {
			// Release the other threads however this one leaves, or the scope would wait forever.
			let halt = Halt(&shared.crew);
			let mut handles = Vec::new();
			let mut own = Worker::new(&shared, 0);
			let mut spread = Spread::new(spread);
			let mut parts = 1;
			let mut len = 1;
			loop {
				let before = stats.distinct;
				let first = before - len;
				if progress.is_set() {
					levels.push(len);
					if progress.explore(stats, &levels) {
						interrupted = Some(u32::try_from(first).expect("more than 2^32 states"));
						return false;
					}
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
				let offer = steps();
				own.busy = spread.learns(len, threads).then_some(Duration::ZERO);
				loop {
					shared.start(stats.depth, len, active, offer);
					own.level();
					if shared.crew.stopped() {
						return false;
					}
					let Some(counts) = &shared.counts else { break };
					stats.add_steps(std::mem::replace(&mut *lock(counts), NONE));
					if shared.unclaimed.load(Ordering::Relaxed) == 0 {
						break;
					}
					let reached = shared.reached.load(Ordering::Relaxed);
					stats.distinct = before + reached;
					stats.queue = stats.queue.max(reached);
					if progress.explore(stats, &levels) {
						interrupted = Some(u32::try_from(first).expect("more than 2^32 states"));
						return false;
					}
				}
				if let Some(busy) = own.busy {
					spread.learn(len, active, busy);
				}
				len = shared.reached.swap(0, Ordering::Relaxed);
				if len == 0 {
					break;
				}
				stats.distinct = before + len;
				stats.depth += 1;
				stats.queue = stats.queue.max(len);
				shared.unclaimed.store(len, Ordering::Relaxed);
			}
			drop(halt);
			let others = handles.into_iter().map(|handle| match handle.join() {
				Ok(steps) => steps,
				Err(panic) => std::panic::resume_unwind(panic),
			});
			for steps in others.chain([own.stats]) {
				stats.add_steps(steps);
			}
			true
		});
		if done {
			return Pass::Done(stats);
		}
		let panic = shared.panic.into_inner().unwrap_or_else(PoisonError::into_inner);
		let (panic, observing) = panic.unzip();
		Pass::Stopped(Stop {
			stats,
			interrupted,
			panic,
			observing: observing.unwrap_or(false),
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
const BIN: usize = 64;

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
	states: Vec<M>,
	/// The key of each state, unless the state is its own.
	keys: Vec<C::Key>,
	/// The state and event of the step into each, if steps are offered, or else empty.
	from: Vec<(Rc<M>, M::Event)>,
	/// A bit for each state, set if it was not visited before.
	new: u64,
}

impl<M: Machine, C: Canonical<M>, K: Matching<C::Key>> Bin<M, C, K> {
	fn empty(part: usize) -> Self {
		Self {
			part,
			probes: Vec::with_capacity(BIN),
			states: Vec::with_capacity(BIN),
			keys: Vec::new(),
			from: Vec::new(),
			new: 0,
		}
	}

	/// Look every state up in `visited`, marking it visited unless `last`; `Err` if a state is
	/// new though `last`.
	///
	/// Where steps are offered, a new state is admitted and its invariant checked before it is
	/// marked, so that a thread finding it visited may offer its own step into it.
	fn look_up<G>(
		&mut self,
		visited: &mut Visited<C::Key, K>,
		shared: &Shared<'_, M, C, K, G>,
		last: bool,
	) -> Result<(), Stopped> {
		let steps = !self.from.is_empty();
		for (i, &probe) in self.probes.iter().enumerate() {
			let key = match self.keys.get(i) {
				Some(key) => Cow::Borrowed(key),
				None => shared.run.canonical.key(&self.states[i]),
			};
			if last {
				if !visited.contains(&key, probe) {
					return Err(Stopped);
				}
			} else if !steps {
				self.new |= u64::from(visited.insert(&key, probe)) << i;
			} else if !visited.contains(&key, probe) {
				shared.admit(1)?;
				shared.keeps(&self.states[i])?;
				visited.insert(&key, probe);
				self.new |= 1 << i;
			}
		}
		Ok(())
	}
}

/// The pass must stop: a rule broke, a step reached past a bound, or another
/// thread stopped it.
struct Stopped;

/// What every thread of a pass shares, each part they write often on cache lines of its own.
struct Shared<'a, M, C: Canonical<M>, K: Matching<C::Key>, G> {
	run: Run<'a, M, C, Check>,
	engine: Engine,
	goal: &'a G,
	/// One for each thread, the calling one's first.
	stations: Vec<Station<M, C, K>>,
	level: Padded<Level>,
	/// The states of the level no thread has claimed yet.
	unclaimed: Padded<AtomicUsize>,
	/// The states marked visited, counting any past the state bound, if there is one.
	admitted: Padded<AtomicUsize>,
	/// The states of the next level, counted by each thread as it finishes.
	reached: Padded<AtomicUsize>,
	/// With a callback, workers publish counts and wait after one claim apiece.
	counts: Option<Mutex<Stats>>,
	/// Takes a level or a batch a turn, halted when the pass ends.
	crew: Crew,
	/// The first panic of a thread, and whether the goal is what panicked.
	panic: Mutex<Option<(Panic, bool)>>,
}

/// The level being expanded, set before any thread starts it and left alone until all are done.
#[derive(Default)]
struct Level {
	depth: AtomicUsize,
	len: AtomicUsize,
	/// How many threads expand it, from the first.
	active: AtomicUsize,
	/// Whether its steps are offered to the goal.
	steps: AtomicBool,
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
}

impl<M, C: Canonical<M>, K: Matching<C::Key>> Default for Station<M, C, K> {
	fn default() -> Self {
		Self {
			visited: Padded::default(),
			frontier: [Mutex::default(), Mutex::default()],
		}
	}
}

impl<M: Machine, C: Canonical<M>, K: Matching<C::Key>, G> Shared<'_, M, C, K, G> {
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

	/// Count `new` states towards the state bound; `Err` once past it.
	fn admit(&self, new: usize) -> Result<(), Stopped> {
		let Self { run, admitted, .. } = self;
		if new == 0 || run.bounds.states.is_none() {
			return Ok(());
		}
		// The last of them is past the bound if those before it already fill it.
		if run
			.bounds
			.full(admitted.fetch_add(new, Ordering::Relaxed) + new - 1)
			.is_some()
		{
			return Err(Stopped);
		}
		Ok(())
	}

	/// `Err` if the new `state` breaks the invariant.
	fn keeps(&self, state: &M) -> Result<(), Stopped> {
		match self.run.mode.rule(ViolationKind::Invariant, || state.invariant()) {
			Some(_) => Err(Stopped),
			None => Ok(()),
		}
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
struct Worker<'s, 'a, M: Machine, C: Canonical<M>, K: Matching<C::Key>, G> {
	shared: &'s Shared<'a, M, C, K, G>,
	index: usize,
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
	/// What a step builds its next state in, taken once that state is kept or binned.
	spare: Option<M>,
	events: Vec<M::Event>,
}

/// What a thread needs of the level it is expanding.
struct Turn<'v, M, K: Matching<M>> {
	depth: usize,
	/// How many threads expand it.
	active: usize,
	/// Whether it is at the depth bound, so admits nothing, and any new state is past the bound.
	last: bool,
	/// Whether its steps are offered to the goal.
	steps: bool,
	/// The visited set, held for the whole level by a thread expanding it alone.
	visited: Option<&'v mut Visited<M, K>>,
}

impl<'s, 'a, M, C, K, G> Worker<'s, 'a, M, C, K, G>
where
	M: Machine,
	C: Canonical<M>,
	K: Matching<C::Key>,
	G: Fn(&Offer<'_, M>, usize),
{
	fn new(shared: &'s Shared<'a, M, C, K, G>, index: usize) -> Self {
		Self {
			shared,
			index,
			stats: NONE,
			busy: None,
			observing: false,
			claimed: Vec::new(),
			next: Vec::new(),
			bins: Vec::new(),
			idle: Vec::new(),
			full: Vec::new(),
			spares: Vec::new(),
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
		match std::panic::catch_unwind(AssertUnwindSafe(|| self.expand())) {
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

	fn expand(&mut self) -> Result<(), Stopped> {
		let shared = self.shared;
		let station = self.station();
		let depth = shared.level.depth.load(Ordering::Relaxed);
		let active = shared.level.active.load(Ordering::Relaxed);
		let mut visited = (active == 1).then(|| lock(&station.visited));
		let turn = &mut Turn {
			depth,
			active,
			last: shared.run.bounds.deepest(depth).is_some(),
			steps: shared.level.steps.load(Ordering::Relaxed),
			visited: visited.as_deref_mut(),
		};
		let start = self.busy.map(|_| Instant::now());
		self.sweep(turn)?;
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
		while self.claim(depth, grain, &mut source) {
			while let Some(state) = self.claimed.pop() {
				if shared.crew.stopped() {
					return Err(Stopped);
				}
				if turn.steps {
					// Kept until the bins its steps are in are looked up.
					let state = Rc::new(state);
					self.step::<true>(&state, Some(&state), turn)?;
					self.release(state);
				} else {
					self.step::<false>(&state, None, turn)?;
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
	/// `false` once none are left.
	fn claim(&mut self, depth: usize, grain: usize, source: &mut usize) -> bool {
		let shared = self.shared;
		while shared.unclaimed.load(Ordering::Relaxed) > 0 {
			let mut states = lock(&shared.stations[*source].frontier[depth % 2]);
			let start = states.len().saturating_sub(grain);
			self.claimed.extend(states.drain(start..));
			drop(states);
			if !self.claimed.is_empty() {
				shared.unclaimed.fetch_sub(self.claimed.len(), Ordering::Relaxed);
				return true;
			}
			*source = (*source + 1) % shared.stations.len();
		}
		false
	}

	/// Expand `state`, adding each successor to its part's bin; `Err` once a rule breaks. If its
	/// `STEPS` are offered, `from` is `state` again, for the bins to keep until they are. Compiled
	/// apart for each, so a check with no step goal open pays nothing for them.
	fn step<const STEPS: bool>(
		&mut self,
		state: &M,
		from: Option<&Rc<M>>,
		turn: &mut Turn<'_, C::Key, K>,
	) -> Result<(), Stopped> {
		let shared = self.shared;
		let mode = shared.run.mode;
		// Offers a step whose next state is admitted and keeps the invariant.
		let offer = |observing: &mut bool, event: &M::Event, next: &M| {
			if STEPS {
				*observing = true;
				(shared.goal)(&Offer::step(state, event, next), turn.depth + 1);
				*observing = false;
			}
		};
		let mut events = std::mem::take(&mut self.events);
		events.clear();
		state.events(&mut events);
		let mut quiet = true;
		for event in events.drain(..) {
			if self.spare.is_none() {
				self.spare = self.spares.pop();
			}
			let Some(taken) = Taken::counted(state, &event, &mut self.spare, &mut self.stats) else {
				continue;
			};
			quiet = false;
			if mode.rule(taken.kind(), || taken.check(state, &event)).is_some() {
				return Err(Stopped);
			}
			let Some(next) = taken.next else {
				// Still in `state`, which is visited.
				offer(&mut self.observing, &event, state);
				continue;
			};
			let key = shared.run.canonical.key(next);
			let probe = K::probe(shared.engine, &key);
			if let Some(visited) = &mut turn.visited {
				if turn.last {
					if !visited.contains(&key, probe) {
						return Err(Stopped);
					}
				} else if visited.insert(&key, probe) {
					drop(key);
					shared.admit(1)?;
					shared.keeps(next)?;
					offer(&mut self.observing, &event, next);
					self.next.push(self.spare.take().expect("stepped"));
					continue;
				}
				// Checked when first reached, as no other thread marks any.
				offer(&mut self.observing, &event, next);
				continue;
			}
			let key = match key {
				Cow::Borrowed(_) => None,
				Cow::Owned(key) => Some(key),
			};
			let part = part::<C::Key, K>(probe, turn.active);
			let bin = &mut self.bins[part];
			bin.probes.push(probe);
			bin.states.push(self.spare.take().expect("stepped"));
			bin.keys.extend(key);
			if let Some(from) = from {
				bin.from.push((Rc::clone(from), event));
			}
			if bin.states.len() == BIN {
				self.fill(part);
				self.look_up(AHEAD * turn.active, turn)?;
			}
		}
		self.events = events;
		self.stats.quiet += usize::from(quiet);
		self.observing = true;
		(shared.goal)(&Offer::State { state, quiet }, turn.depth);
		self.observing = false;
		if quiet && mode.rule(ViolationKind::Quiet, || state.quiet()).is_some() {
			return Err(Stopped);
		}
		Ok(())
	}

	/// Keep `state` to clone over, unless it holds nothing worth reusing.
	fn reuse(&mut self, state: M) {
		if std::mem::needs_drop::<M>() && self.spares.len() < SPARES {
			self.spares.push(state);
		}
	}

	/// Let go of an expanded state, reusing it once no bin holds it.
	fn release(&mut self, state: Rc<M>) {
		if let Ok(state) = Rc::try_unwrap(state) {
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
				bin.look_up(&mut visited, shared, turn.last)?;
				drop(visited);
				self.keep(bin, turn.depth)?;
			}
		}
		while self.full.len() > ahead {
			if shared.crew.stopped() {
				return Err(Stopped);
			}
			let mut bin = self.full.pop().expect("more than `ahead`");
			bin.look_up(&mut lock(&shared.stations[bin.part].visited), shared, turn.last)?;
			self.keep(bin, turn.depth)?;
		}
		Ok(())
	}

	/// Keep the new states of a bin looked up for the next level, offering the steps into all of
	/// them if they are to be; `Err` if they pass the state bound or one breaks the invariant.
	fn keep(&mut self, mut bin: Bin<M, C, K>, depth: usize) -> Result<(), Stopped> {
		let shared = self.shared;
		let new = std::mem::take(&mut bin.new);
		// Looking them up checked them if their steps are offered.
		let checked = !bin.from.is_empty();
		if !checked {
			shared.admit(new.count_ones() as usize)?;
		}
		for ((before, event), after) in bin.from.drain(..).zip(&bin.states) {
			self.observing = true;
			(shared.goal)(&Offer::step(&before, &event, after), depth + 1);
			self.observing = false;
			self.release(before);
		}
		for (i, state) in bin.states.drain(..).enumerate() {
			if new >> i & 1 == 0 {
				self.reuse(state);
				continue;
			}
			if !checked {
				shared.keeps(&state)?;
			}
			self.next.push(state);
		}
		bin.probes.clear();
		bin.keys.clear();
		self.idle.push(bin);
		Ok(())
	}

	/// Hand over the next level's states, then wait on the first thread until every one is done.
	fn finish(&mut self, turn: &mut Turn<'_, C::Key, K>) {
		let shared = self.shared;
		let reached = self.next.len();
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
