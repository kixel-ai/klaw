//! The first pass of a safety search on several threads: level by level, each level's states
//! expanded by every thread at once into a visited set split into a part for each.
//!
//! The threads are spawned once a level is first wide enough for them, and stay for the rest of
//! the pass. A thread stepping a state collects its successors in a [`Bin`] for each part, and
//! locks the part once for the whole bin, setting it aside while another thread holds the part.
//! So a thread the host suspends holds up the others only if it was looking a bin up, or at the
//! level's end. New states stay with the thread that reached them for the next level, and it
//! reuses the rest.
//!
//! The pass keeps no way into any state. Where it stops, the caller searches again on one
//! thread, keeping them, so a trace and every reported count are the one-thread search's own.

use std::any::Any;
use std::borrow::Cow;
use std::ops::Deref;
use std::panic::AssertUnwindSafe;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering, fence};
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError, TryLockError};
use std::thread::{self, Thread};

use crate::coverage::Offer;
use crate::hash::Engine;
use crate::matching::{Canonical, Matching, SHARDS, Visited, part};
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
	C::Key: Send,
	D: Mode + Sync,
{
	/// Visit every reachable state level by level on up to the threads of `workers`, a level
	/// getting a thread for each `spread` states, matching states by their canonical keys, until
	/// the [`Mode`] or a bound stops the search.
	pub(crate) fn pass<K>(self, workers: Parallel, goal: &(impl Fn(&Offer<'_, M>, usize) -> bool + Sync)) -> Pass
	where
		K: Matching<C::Key>,
		K::Small: Send,
		K::Shard: Send,
	{
		let Parallel { threads, spread } = workers;
		if self.bounds.full(0).is_some() {
			return Pass::Stopped(Stop { level: 0, panic: None });
		}
		let engine = Engine::detect();
		let mut visited = Visited::<C::Key, K>::default();
		// A panic here stops the pass, as a thread's does, for the search on one thread to name.
		let admit = std::panic::catch_unwind(AssertUnwindSafe(|| {
			if self.mode.rule(|| self.init.invariant()).is_some() {
				return false;
			}
			let key = self.canonical.key(self.init);
			visited.insert(&key, K::probe(engine, &key));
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
			end: Padded(End::default()),
			stop: Padded(AtomicBool::new(false)),
			panic: Mutex::new(None),
		};
		*lock(&shared.stations[0].visited) = visited;
		lock(&shared.stations[0].frontier[0]).push(self.init.clone());

		let mut stats = Stats::START;
		let done = thread::scope(|scope| {
			// Release the other threads however this one leaves, or the scope would wait forever.
			let halt = Halt(&shared);
			let mut handles = Vec::new();
			let mut own = Worker::new(&shared, 0);
			let mut parts = 1;
			let mut len = 1;
			loop {
				let active = active(len, spread, threads);
				if active != parts {
					shared.deal(parts, active);
					parts = active;
				}
				while handles.len() + 1 < active {
					let (shared, index) = (&shared, handles.len() + 1);
					handles.push(scope.spawn(move || Worker::new(shared, index).run()));
				}
				shared.start(stats.depth, len, active);
				own.level();
				if shared.stopped() {
					return false;
				}
				len = shared.end.reached.swap(0, Ordering::Relaxed);
				if len == 0 {
					break;
				}
				stats.distinct += len;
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
				stats.generated += steps.generated;
				stats.refused += steps.refused;
				stats.quiet += steps.quiet;
			}
			true
		});
		if done {
			return Pass::Done(stats);
		}
		Pass::Stopped(Stop {
			level: stats.depth,
			panic: shared.panic.into_inner().unwrap_or_else(PoisonError::into_inner),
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

/// How many successors a [`Bin`] carries, at most the bits of [`Bin::new`]: enough that
/// locking a part costs little per successor, and that their lookups overlap in memory, yet few
/// enough that a thread's bins for every part stay in its cache.
const BIN: usize = 64;

/// How many full bins a thread sets aside for each part, on average, before it waits for one
/// another thread holds.
const AHEAD: usize = 2;

/// How many states a thread keeps to clone over.
const SPARES: usize = 4 * BIN;

/// How often a waiting thread looks for what it waits for before it parks: tens of
/// microseconds, about what waking a parked thread costs, so a wait never costs much over twice
/// the better choice.
const SPINS: usize = 2_000;

/// Successors to look up in one part of the visited set together.
struct Bin<M, C: Canonical<M>, K: Matching<C::Key>> {
	/// The part their probes belong to.
	part: usize,
	probes: Vec<K::Probe>,
	states: Vec<M>,
	/// The key of each state, unless the state is its own.
	keys: Vec<C::Key>,
	/// A bit for each state, set if it was not visited before.
	new: u64,
}

impl<M, C: Canonical<M>, K: Matching<C::Key>> Bin<M, C, K> {
	fn empty(part: usize) -> Self {
		Self {
			part,
			probes: Vec::with_capacity(BIN),
			states: Vec::with_capacity(BIN),
			keys: Vec::new(),
			new: 0,
		}
	}

	/// Look every state up in `visited`, marking it visited unless `last`; `Err` if a state is
	/// new though `last`.
	fn look_up(&mut self, visited: &mut Visited<C::Key, K>, canonical: &C, last: bool) -> Result<(), Stopped> {
		for (i, &probe) in self.probes.iter().enumerate() {
			let key = match self.keys.get(i) {
				Some(key) => Cow::Borrowed(key),
				None => canonical.key(&self.states[i]),
			};
			if last {
				if !visited.contains(&key, probe) {
					return Err(Stopped);
				}
			} else {
				self.new |= u64::from(visited.insert(&key, probe)) << i;
			}
		}
		Ok(())
	}
}

/// The pass must stop: a rule broke, the goal held, a step reached past a bound, or another
/// thread stopped it.
struct Stopped;

/// A value on cache lines of its own, so writing it does not slow threads reading its
/// neighbors. Two 64-byte lines, as some processors fetch them in pairs.
#[repr(align(128))]
#[derive(Default)]
struct Padded<T>(T);

impl<T> Deref for Padded<T> {
	type Target = T;

	fn deref(&self) -> &T {
		&self.0
	}
}

/// What every thread of a pass shares, each part they write often on cache lines of its own.
struct Shared<'a, M, C: Canonical<M>, K: Matching<C::Key>, D, G> {
	run: Run<'a, M, C, D>,
	engine: Engine,
	goal: &'a G,
	/// One for each thread, the calling one's first.
	stations: Vec<Station<M, C, K>>,
	level: Padded<Level>,
	/// The states of the level no thread has claimed yet.
	unclaimed: Padded<AtomicUsize>,
	/// The states marked visited, counting any past the state bound, if there is one.
	admitted: Padded<AtomicUsize>,
	end: Padded<End>,
	/// Whether the pass is over, set by the thread that stops it or once every level is done.
	stop: Padded<AtomicBool>,
	/// The first panic of a thread.
	panic: Mutex<Option<Panic>>,
}

/// The level being expanded, set before any thread starts it and left alone until all are done.
#[derive(Default)]
struct Level {
	depth: AtomicUsize,
	len: AtomicUsize,
	/// How many threads expand it, from the first.
	active: AtomicUsize,
}

/// How far the level is from its end.
#[derive(Default)]
struct End {
	/// The states of the next level, counted by each thread as it finishes.
	reached: AtomicUsize,
	/// The threads with nothing left to expand or look up.
	finished: AtomicUsize,
	/// How many levels every thread finished.
	levels: AtomicUsize,
}

/// One thread's side of what it shares with the others.
#[repr(align(128))]
struct Station<M, C: Canonical<M>, K: Matching<C::Key>> {
	/// How many levels deep the thread was last told to go: 1 for the initial state's.
	start: AtomicUsize,
	bell: Bell,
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
			start: AtomicUsize::new(0),
			bell: Bell::default(),
			visited: Padded::default(),
			frontier: [Mutex::default(), Mutex::default()],
		}
	}
}

/// Lock `mutex`, though a thread panicked holding it: the pass then stops, reading nothing more.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
	mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// As [`lock`], or `None` if another thread holds it.
fn try_lock<T>(mutex: &Mutex<T>) -> Option<MutexGuard<'_, T>> {
	match mutex.try_lock() {
		Ok(guard) => Some(guard),
		Err(TryLockError::Poisoned(poisoned)) => Some(poisoned.into_inner()),
		Err(TryLockError::WouldBlock) => None,
	}
}

/// Wakes one thread, which spins a while before it parks.
#[derive(Default)]
struct Bell {
	parked: AtomicBool,
	/// The thread that waits, set before it first parks.
	thread: OnceLock<Thread>,
}

impl Bell {
	/// Wait until `ready`, which whoever makes it so must [`ring`](Bell::ring) after.
	fn wait(&self, ready: impl Fn() -> bool) {
		for _ in 0..SPINS {
			if ready() {
				return;
			}
			std::hint::spin_loop();
		}
		self.thread.get_or_init(thread::current);
		self.parked.store(true, Ordering::Release);
		loop {
			// Paired with the fence in `ring`: either this sees what made it ready, or the
			// ringer sees it parked.
			fence(Ordering::SeqCst);
			if ready() {
				break;
			}
			thread::park();
		}
		self.parked.store(false, Ordering::Relaxed);
	}

	fn ring(&self) {
		fence(Ordering::SeqCst);
		if self.parked.load(Ordering::Acquire) {
			self.thread.get().expect("set before parking").unpark();
		}
	}
}

/// Ends the pass when dropped, releasing every waiting thread.
struct Halt<'s, 'a, M, C: Canonical<M>, K: Matching<C::Key>, D, G>(&'s Shared<'a, M, C, K, D, G>);

impl<M, C: Canonical<M>, K: Matching<C::Key>, D, G> Drop for Halt<'_, '_, M, C, K, D, G> {
	fn drop(&mut self) {
		self.0.halt();
	}
}

impl<M, C: Canonical<M>, K: Matching<C::Key>, D, G> Shared<'_, M, C, K, D, G> {
	fn halt(&self) {
		self.stop.store(true, Ordering::Release);
		for station in &self.stations {
			station.bell.ring();
		}
	}

	fn stopped(&self) -> bool {
		self.stop.load(Ordering::Acquire)
	}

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

	/// Tell the first `active` threads to expand the level at `depth`, of `len` states.
	fn start(&self, depth: usize, len: usize, active: usize) {
		self.level.depth.store(depth, Ordering::Relaxed);
		self.level.len.store(len, Ordering::Relaxed);
		self.level.active.store(active, Ordering::Relaxed);
		for station in &self.stations[1..active] {
			station.start.store(depth + 1, Ordering::Release);
			station.bell.ring();
		}
	}
}

/// No steps, for each thread to count from.
const NONE: Stats = Stats {
	distinct: 0,
	queue: 0,
	..Stats::START
};

/// One thread, with what it reuses from state to state and level to level.
struct Worker<'s, 'a, M: Machine, C: Canonical<M>, K: Matching<C::Key>, D, G> {
	shared: &'s Shared<'a, M, C, K, D, G>,
	index: usize,
	/// The steps it took, the offered events refused, and the quiet states it expanded.
	stats: Stats,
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
	/// The visited set, held for the whole level by a thread expanding it alone.
	visited: Option<&'v mut Visited<M, K>>,
}

impl<'s, 'a, M, C, K, D, G> Worker<'s, 'a, M, C, K, D, G>
where
	M: Machine,
	C: Canonical<M>,
	K: Matching<C::Key>,
	D: Mode,
	G: Fn(&Offer<'_, M>, usize) -> bool,
{
	fn new(shared: &'s Shared<'a, M, C, K, D, G>, index: usize) -> Self {
		Self {
			shared,
			index,
			stats: NONE,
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
		let station = self.station();
		let mut levels = 0;
		loop {
			station
				.bell
				.wait(|| self.shared.stopped() || station.start.load(Ordering::Acquire) != levels);
			if self.shared.stopped() {
				return self.stats;
			}
			levels = station.start.load(Ordering::Acquire);
			self.level();
		}
	}

	/// Expand the current level with the other threads until all are done or the pass must stop.
	fn level(&mut self) {
		// The pass stops once a thread panics, so no broken invariant is observed.
		match std::panic::catch_unwind(AssertUnwindSafe(|| self.expand())) {
			Ok(Ok(())) => {}
			Ok(Err(Stopped)) => self.shared.halt(),
			Err(panic) => {
				// The thread's own panic, so its message can reach the caller as a one-thread
				// search's would.
				lock(&self.shared.panic).get_or_insert(panic);
				self.shared.halt();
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
			visited: visited.as_deref_mut(),
		};
		while self.bins.len() < active {
			self.bins.push(Bin::empty(self.bins.len()));
		}
		// Small claims balance the threads at the level's end, large ones contend less.
		let grain = (shared.level.len.load(Ordering::Relaxed) / (active * 16)).clamp(1, 256);
		// Its own states first, which are likely in its cache.
		let mut source = self.index;
		while self.claim(depth, grain, &mut source) {
			while let Some(state) = self.claimed.pop() {
				if shared.stopped() {
					return Err(Stopped);
				}
				self.step(&state, turn)?;
				self.reuse(state);
			}
		}
		for i in 0..active {
			// Each thread from another part on, so they start apart.
			let part = (self.index + i) % active;
			if !self.bins[part].states.is_empty() {
				self.fill(part);
			}
		}
		self.look_up(0, turn)?;
		self.finish(turn)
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

	/// Expand `state`, adding each successor to its part's bin; `Err` once a rule breaks or the
	/// goal holds.
	fn step(&mut self, state: &M, turn: &mut Turn<'_, C::Key, K>) -> Result<(), Stopped> {
		let shared = self.shared;
		let mode = shared.run.mode;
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
			if mode.rule(|| taken.check(state, &event)).is_some() {
				return Err(Stopped);
			}
			// Asked before the next state is looked up, so it may yet turn out to break the
			// invariant, which the goals of a check must not see: they look themselves.
			let offer = Offer::step(state, &event, taken.next.unwrap_or(state));
			if (shared.goal)(&offer, turn.depth + 1) && mode.found().is_some() {
				return Err(Stopped);
			}
			let Some(next) = taken.next else {
				// Still in `state`, which is visited.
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
					self.admit(1)?;
					let next = self.spare.take().expect("stepped");
					self.enqueue(next)?;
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
			bin.states.push(self.spare.take().expect("stepped"));
			bin.keys.extend(key);
			if bin.states.len() == BIN {
				self.fill(part);
				self.look_up(AHEAD * turn.active, turn)?;
			}
		}
		self.events = events;
		self.stats.quiet += usize::from(quiet);
		let found = (shared.goal)(&Offer::State { state, quiet }, turn.depth) && mode.found().is_some();
		if found || quiet && mode.rule(|| state.quiet()).is_some() {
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
				bin.look_up(&mut visited, shared.run.canonical, turn.last)?;
				drop(visited);
				self.keep(bin)?;
			}
		}
		while self.full.len() > ahead {
			if shared.stopped() {
				return Err(Stopped);
			}
			let mut bin = self.full.pop().expect("more than `ahead`");
			bin.look_up(
				&mut lock(&shared.stations[bin.part].visited),
				shared.run.canonical,
				turn.last,
			)?;
			self.keep(bin)?;
		}
		Ok(())
	}

	/// Keep the new states of a bin looked up for the next level; `Err` if they pass the state
	/// bound or one breaks the invariant.
	fn keep(&mut self, mut bin: Bin<M, C, K>) -> Result<(), Stopped> {
		let new = std::mem::take(&mut bin.new);
		self.admit(new.count_ones() as usize)?;
		for (i, state) in bin.states.drain(..).enumerate() {
			if new >> i & 1 == 0 {
				self.reuse(state);
				continue;
			}
			self.enqueue(state)?;
		}
		bin.probes.clear();
		bin.keys.clear();
		self.idle.push(bin);
		Ok(())
	}

	/// Count `new` states towards the state bound; `Err` once past it.
	fn admit(&self, new: usize) -> Result<(), Stopped> {
		let Shared { run, admitted, .. } = self.shared;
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

	/// Keep the new `state` for the next level; `Err` if it breaks the invariant.
	fn enqueue(&mut self, state: M) -> Result<(), Stopped> {
		if self.shared.run.mode.rule(|| state.invariant()).is_some() {
			return Err(Stopped);
		}
		self.next.push(state);
		Ok(())
	}

	/// Hand over the next level's states, then wait until every thread is done.
	fn finish(&mut self, turn: &mut Turn<'_, C::Key, K>) -> Result<(), Stopped> {
		let shared = self.shared;
		let station = self.station();
		let end = &shared.end;
		let reached = self.next.len();
		std::mem::swap(&mut *lock(&station.frontier[(turn.depth + 1) % 2]), &mut self.next);
		debug_assert!(self.next.is_empty(), "a state left unclaimed");
		end.reached.fetch_add(reached, Ordering::Relaxed);
		if end.finished.fetch_add(1, Ordering::AcqRel) + 1 == turn.active {
			end.finished.store(0, Ordering::Relaxed);
			end.levels.store(turn.depth + 1, Ordering::Release);
			for (i, station) in shared.stations[..turn.active].iter().enumerate() {
				if i != self.index {
					station.bell.ring();
				}
			}
			return Ok(());
		}
		let depth = turn.depth;
		let over = || end.levels.load(Ordering::Acquire) > depth;
		station.bell.wait(|| over() || shared.stopped());
		if shared.stopped() { Err(Stopped) } else { Ok(()) }
	}
}

#[cfg(test)]
mod test;
