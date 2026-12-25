//! A search on several threads keeping each state's way in, which ends exactly as one thread
//! would: with the same verdict, trace, and counts.
//!
//! One thread visits a level's states by the first step into each, in the order of the states
//! it steps and then of their events. So a step's [`order`] is the index of the state it leaves
//! and the position of its event there, and a new state's way in is its least step. Each level
//! takes three turns:
//!
//! 1. [Expand](Turn::Expand): step the level's states, looking successors up in bins as the
//!    first pass does, and keep each new one with the least step into it found so far.
//! 2. [Deal](Turn::Deal): split them among the threads by the state their step leaves, unless
//!    they are few enough for one thread to place.
//! 3. [Place](Turn::Place): put each share in order, which numbers its states as one thread
//!    would, and check their invariant.
//!
//! A check whose goals ask about steps [offers](Turn::Offer) them those of a level the first pass
//! did not finish in a fourth turn, stepping it again up to where it stops, since only then is it
//! known which steps reach states within the bounds that keep the invariant.
//!
//! What stops a search is resolved by order too. A quiet rule broken, or a goal met, ends it at
//! once, so only states before the first matter. A step that breaks a rule has a trace a step
//! longer, so one thread still looks for the former in the rest of the level, and so do these.
//! Where the model panics, one thread may have stopped before, so the level is searched again
//! on one.

use std::borrow::Cow;
use std::collections::VecDeque;
use std::panic::AssertUnwindSafe;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Mutex, PoisonError, RwLock, RwLockReadGuard};
use std::thread;

use hashbrown::HashTable;

use super::crew::{Crew, Halt, Padded, lock, try_lock};
use super::{AHEAD, BIN, NONE, Panic, SPARES, active};
use crate::coverage::Offer;
use crate::hash::Engine;
use crate::matching::{Canonical, Matching, SHARDS, Visited, part};
use crate::step::Taken;
use crate::{End, Level, Machine, Mode, Node, Parallel, Record, ReplayLimit, Run, Search, Stats};

/// Where one thread takes the step of state `index` by its event at `position`.
fn order(index: u32, position: u32) -> u64 {
	u64::from(index) << 32 | u64::from(position)
}

/// The position of what follows a state's last step: its goals and quiet rule.
const LAST: u32 = u32::MAX;

/// How many new states for each thread one places alone: as many as cost about what waiting for
/// every thread twice more does.
const FEW: usize = 512;

/// As [`FEW`], where their invariant is checked too, which may cost far more.
const FEW_CHECKED: usize = 64;

/// The index of the state, and the position of the event there, of the step at `order`.
fn step(order: u64) -> (u32, u32) {
	((order >> 32) as u32, order as u32)
}

/// How many states of the level a thread claims at once: few balance the threads at the level's
/// end, many contend less.
fn grain<M>(plan: &Plan<M>) -> usize {
	(plan.len / (plan.active * 16)).clamp(1, 256)
}

impl<M, C, D> Run<'_, M, C, D>
where
	M: Machine + Send + Sync,
	C: Canonical<M> + Sync,
	C::Key: Send,
	D: Mode + Sync,
{
	/// As [`search`](Run::search), on up to the threads of `workers`, except that `goal` is
	/// asked of any states and steps of a level, in any order. A check asks it of the steps out of
	/// a level at a depth `unchecked` accepts only once the states they reach are checked.
	pub(crate) fn record<K>(
		self,
		workers: Parallel,
		goal: &(impl Fn(&Offer<'_, M>, usize, u32) -> bool + Sync),
		unchecked: impl Fn(usize) -> bool,
		nodes: &mut Vec<Node>,
	) -> Search<M, D::Hit>
	where
		K: Matching<C::Key>,
		K::Small: Send,
		K::Shard: Send,
	{
		let mut visited = Visited::<C::Key, K>::default();
		let level = match self.blame(nodes, |nodes, at| self.start(&mut visited, nodes, at)) {
			Ok(level) => level,
			Err(search) => return search,
		};
		let Resume {
			level,
			mut record,
			panic,
			observing,
		} = match self.levels(workers, goal, unchecked, nodes, level, visited) {
			Ok(search) => return search,
			Err(resume) => *resume,
		};
		let search = self.blame(nodes, |nodes, at| self.explore(level, goal, &mut record, nodes, at));
		// One thread asks a check's goal nothing once it is reached, so may pass where it panicked.
		if let Search::Done(_) = search
			&& !(observing && self.mode.found().is_none())
		{
			// It would have reached any other panic, so the model is not deterministic.
			std::panic::resume_unwind(panic);
		}
		search
	}

	/// Search on from `level`, or `Err` at the start of a level where a thread panicked.
	#[expect(clippy::type_complexity, reason = "a search or the rest of one")]
	fn levels<K>(
		self,
		workers: Parallel,
		goal: &(impl Fn(&Offer<'_, M>, usize, u32) -> bool + Sync),
		unchecked: impl Fn(usize) -> bool,
		nodes: &mut Vec<Node>,
		start: Level<M>,
		visited: Visited<C::Key, K>,
	) -> Result<Search<M, D::Hit>, Box<Resume<M, C::Key, K>>>
	where
		K: Matching<C::Key>,
		K::Small: Send,
		K::Shard: Send,
	{
		let Level {
			queue,
			mut stats,
			mut levels,
			mut passed,
		} = start;
		// A part past the last shard would hold none.
		let threads = workers.threads.get().min(SHARDS);
		let shared = Shared {
			run: self,
			engine: Engine::detect(),
			goal,
			crew: Crew::new(threads),
			plan: RwLock::new(Plan {
				turn: Turn::Expand,
				depth: 0,
				crew: 1,
				active: 1,
				first: 0,
				len: queue.len(),
				runs: vec![(0, queue.into())],
				last: false,
				passed: false,
				quiet: false,
				unchecked: false,
				limit: u64::MAX,
				room: usize::MAX,
			}),
			posts: (0..threads).map(|_| Post::default()).collect(),
			claimed: Padded::default(),
			reached: Padded::default(),
			closed: Padded::default(),
			hit: Padded::default(),
			broken: Padded::default(),
			panicked: Padded::default(),
			panic: Mutex::new(None),
		};
		lock(&shared.posts[0].part).visited = visited;
		thread::scope(|scope| {
			// Release the other threads however this one leaves, or the scope would wait forever.
			let _halt = Halt(&shared.crew);
			let mut own = Worker::new(&shared, 0);
			let mut spawned = 1;
			let mut parts = 1;
			loop {
				let depth = stats.depth;
				let plan = {
					let plan = &mut *shared.plan.write().unwrap_or_else(PoisonError::into_inner);
					plan.turn = Turn::Expand;
					plan.depth = depth;
					plan.active = active(plan.len, workers.spread, threads);
					plan.crew = plan.active;
					plan.last = self.bounds.deepest(depth).is_some();
					plan.passed = passed.is_some();
					plan.quiet = self.bounds.replay == Some(ReplayLimit::Coverage(depth));
					plan.unchecked = self.mode.found().is_none() && unchecked(depth);
					plan.room = self.bounds.states.map_or(usize::MAX, |n| n - stats.distinct);
					(plan.active, plan.first, plan.len, plan.unchecked && !plan.passed)
				};
				let (active, first, len, offers) = plan;
				if active != parts {
					shared.split(parts, active);
					parts = active;
				}
				for index in spawned..active {
					let shared = &shared;
					scope.spawn(move || Worker::new(shared, index).run());
				}
				spawned = spawned.max(active);
				shared.reset();

				own.turns(active);
				let mut found = shared.found(active);
				let resume = |stats, levels, passed, found: Vec<Found<M, D::Hit>>| {
					let panic = lock(&shared.panic).take().expect("a thread panicked");
					let level = Level {
						queue: VecDeque::new(),
						stats,
						levels,
						passed,
					};
					Err(shared.resume(level, active, found, panic))
				};
				if shared.panicked() {
					return resume(stats, levels, passed, found);
				}
				let hit = least(found.iter().filter_map(|found| found.hit));
				let new: usize = (shared.posts[..active].iter())
					.map(|post| lock(&post.part).reached.len())
					.sum();
				let checks = self.mode.found().is_none();
				// Where a quiet rule broke, one thread may yet have panicked on a new state's
				// invariant before it.
				if new > 0 && (hit.is_none() || checks) {
					let few = active * if checks { FEW_CHECKED } else { FEW };
					let settling = if active == 1 || new <= few {
						1
					} else {
						shared.plan(Turn::Deal, active);
						own.turns(active);
						active
					};
					shared.plan(Turn::Place, settling);
					own.turns(settling);
					for (found, placed) in found.iter_mut().zip(shared.found(active)) {
						found.broken = least(found.broken.into_iter().chain(placed.broken));
						found.past = found.past.into_iter().chain(placed.past).min();
						(found.next, found.nodes, found.beyond) = (placed.next, placed.nodes, placed.beyond);
						found.widest = placed.widest;
					}
					if shared.panicked() {
						return resume(stats, levels, passed, found);
					}
				}

				if offers {
					// One thread asks of each step before the first that stops it, whose next state
					// was thus visited, or placed and found to keep the invariant.
					let stops = found.iter().flat_map(|found| {
						let hit = found.hit.map(|stop| stop.at);
						let broken = found.broken.map(|stop| stop.at);
						[hit, broken, found.past]
					});
					shared.offer(stops.flatten().min().unwrap_or(u64::MAX), active);
					own.turns(active);
					if shared.panicked() {
						return resume(stats, levels, passed, found);
					}
				}

				let plan = shared.read();
				for found in &found {
					nodes.extend_from_slice(&found.nodes);
					stats.generated += found.stats.generated;
					stats.refused += found.stats.refused;
					stats.quiet += found.stats.quiet;
					stats.queue = stats.queue.max(found.widest);
				}
				if let Some(Stop { at, hit, .. }) = hit {
					return Ok(Search::Hit(hit, stats, plan.end(at)));
				}
				let end = (first as usize + len) as u32;
				if let Some(Stop { at, hit, child }) = least(found.iter().filter_map(|found| found.broken)) {
					let end = match child {
						None => plan.end(at),
						Some(index) => End {
							index,
							state: (found.iter().flat_map(|found| &found.next))
								.nth((index - end) as usize)
								.expect("placed")
								.clone(),
							last: None,
						},
					};
					return Ok(Search::Hit(hit, stats, end));
				}
				if let Some(at) = found.iter().filter_map(|found| found.past).min() {
					let bound = self.bounds.passed(stats.distinct + plan.room.min(new), depth);
					passed = Some((bound.expect("past it"), depth, plan.end(at)));
				}
				drop(plan);
				let reached = nodes.len() - stats.distinct;
				if reached == 0 {
					return Ok(match passed {
						Some((bound, _, end)) => Search::Exceeded(bound, stats, levels, end),
						None => Search::Done(stats),
					});
				}
				if self.bounds.replay == Some(ReplayLimit::Verdict(depth)) {
					return Ok(Search::Done(stats));
				}
				stats.distinct += reached;
				stats.depth += 1;
				levels.push(reached);
				shared.advance(end, found.into_iter().map(|found| found.next));
			}
		})
	}
}

/// The earliest of `stops`.
fn least<H>(stops: impl Iterator<Item = Stop<H>>) -> Option<Stop<H>> {
	stops.min_by_key(|stop| stop.at)
}

/// A search to go on with on one thread, from the start of a level.
struct Resume<M: Machine, Q, K: Matching<Q>> {
	level: Level<M>,
	record: Again<Q, K>,
	/// The first panic of a thread, and whether the goal is what panicked.
	panic: Panic,
	observing: bool,
}

/// The visited states at the start of a level that was then partly searched.
struct Again<Q, K: Matching<Q>> {
	/// Those and some of the next level's.
	visited: Visited<Q, K>,
	/// Those of the next level's.
	new: Visited<Q, K>,
	/// Of `new`, those visited again since.
	again: Visited<Q, K>,
}

impl<M: Machine, Q, K: Matching<Q>> Record<M, Q, K> for Again<Q, K> {
	type Id = ();

	fn visit(&mut self, key: &Q, probe: K::Probe, _: u32) -> Result<(), ()> {
		if self.visited.insert(key, probe) || self.new.contains(key, probe) && self.again.insert(key, probe) {
			Ok(())
		} else {
			Err(())
		}
	}

	fn seen(&self, key: &Q, probe: K::Probe) -> Option<()> {
		let new = self.new.contains(key, probe) && !self.again.contains(key, probe);
		(self.visited.contains(key, probe) && !new).then_some(())
	}

	fn expand(&mut self, _: &M) {}

	fn step(&mut self, _: &M, _: &M::Event, _: &M, (): ()) {}
}

/// What the threads do together before they wait for each other.
#[derive(Clone, Copy)]
enum Turn {
	Expand,
	Deal,
	Place,
	Offer,
}

/// The turn, set before any thread starts it and left alone until all are done.
struct Plan<M> {
	turn: Turn,
	depth: usize,
	/// How many threads take it, from the first.
	crew: usize,
	/// How many threads expand the level, each with a part of the visited set.
	active: usize,
	/// The index of the level's first state.
	first: u32,
	len: usize,
	/// The level's states in order, in runs each starting at a position in it.
	runs: Vec<(usize, Vec<M>)>,
	/// Whether the level is at the depth bound, so admits nothing.
	last: bool,
	/// Whether a level above passed a bound, leaving only quiet rules and goals on states.
	passed: bool,
	/// Whether only which states are quiet matters, not their steps.
	quiet: bool,
	/// Whether a check offers the level's steps in a turn of their own.
	unchecked: bool,
	/// The order before which that turn offers them.
	limit: u64,
	/// How many states the state bound still admits.
	room: usize,
}

impl<M: Machine> Plan<M> {
	/// The states at positions `from..to` in the level.
	fn states(&self, from: usize, to: usize) -> impl Iterator<Item = &M> {
		let run = self.runs.partition_point(|(start, _)| *start <= from) - 1;
		let skip = from - self.runs[run].0;
		(self.runs[run..].iter().flat_map(|(_, states)| states))
			.skip(skip)
			.take(to - from)
	}

	/// The trace's end where the search stops at `order`.
	fn end(&self, order: u64) -> End<M> {
		let (index, position) = step(order);
		let at = (index - self.first) as usize;
		let state = self.states(at, at + 1).next().expect("in the level").clone();
		let last = (position != LAST).then(|| {
			let mut events = Vec::new();
			state.events(&mut events);
			assert!(
				(position as usize) < events.len(),
				"a state offered fewer events the second time: `events` is not deterministic"
			);
			events.swap_remove(position as usize)
		});
		End { index, state, last }
	}
}

/// What stops the search, and where.
#[derive(Clone, Copy)]
struct Stop<H> {
	/// The order of the step that breaks a rule, or into the state that does.
	at: u64,
	hit: H,
	/// The new state's index, if its invariant is what broke.
	child: Option<u32>,
}

/// A new state.
struct Reached<M, Q> {
	/// The order of the least step into it so far.
	order: u64,
	state: M,
	/// Its key, unless the state is its own.
	key: Option<Q>,
}

/// A part's new states, for each thread to place.
type Dealt<M, Q> = Vec<Vec<Reached<M, Q>>>;

/// The key of `state`, given it if the state is not its own.
fn key<'a, M, C: Canonical<M>>(canonical: &C, state: &'a M, key: Option<&'a C::Key>) -> Cow<'a, C::Key> {
	match key {
		Some(key) => Cow::Borrowed(key),
		None => canonical.key(state),
	}
}

/// A part of the visited set.
struct Part<M, C: Canonical<M>, K: Matching<C::Key>> {
	visited: Visited<C::Key, K>,
	/// Those among them of the next level.
	reached: Vec<Reached<M, C::Key>>,
	/// Where each is in `reached`, by its probe, where several threads expand the level: one
	/// finds the least step into each first.
	places: HashTable<(K::Probe, u32)>,
}

impl<M, C: Canonical<M>, K: Matching<C::Key>> Default for Part<M, C, K> {
	fn default() -> Self {
		Self {
			visited: Visited::default(),
			reached: Vec::new(),
			places: HashTable::new(),
		}
	}
}

/// A successor to look up.
struct Step<M, Q, P> {
	probe: P,
	reached: Reached<M, Q>,
}

/// Successors to look up in one part together.
struct Bin<M, C: Canonical<M>, K: Matching<C::Key>> {
	part: usize,
	steps: Vec<Step<M, C::Key, K::Probe>>,
}

/// What every thread of a search shares.
struct Shared<'a, M, C: Canonical<M>, K: Matching<C::Key>, D: Mode, G> {
	run: Run<'a, M, C, D>,
	engine: Engine,
	goal: &'a G,
	crew: Crew,
	plan: RwLock<Plan<M>>,
	/// One for each thread, the calling one's first.
	posts: Vec<Post<M, C, K, D::Hit>>,
	/// How many of the level's states are claimed, from the first; past its end once all are.
	claimed: Padded<AtomicUsize>,
	/// How many new states were found, counted only under a state bound.
	reached: Padded<AtomicUsize>,
	/// A position in the level before which the steps pass the state bound, so that no state
	/// from it on admits any.
	closed: Padded<AtomicUsize>,
	/// The least order of a [`Found::hit`].
	hit: Padded<AtomicU64>,
	/// The least order of a [`Found::broken`].
	broken: Padded<AtomicU64>,
	panicked: Padded<AtomicBool>,
	/// The first panic of a thread, and whether the goal is what panicked.
	panic: Mutex<Option<(Panic, bool)>>,
}

/// One thread's side of what it shares with the others.
#[repr(align(128))]
struct Post<M, C: Canonical<M>, K: Matching<C::Key>, H> {
	/// Every probe belongs to one of the parts of the threads expanding the level.
	part: Padded<Mutex<Part<M, C, K>>>,
	/// The new states of its part, dealt to each thread to place.
	dealt: Mutex<Dealt<M, C::Key>>,
	/// How many states it is to place.
	share: AtomicUsize,
	/// States of the level above, to clone over.
	spent: Mutex<Vec<M>>,
	found: Mutex<Found<M, H>>,
}

impl<M, C: Canonical<M>, K: Matching<C::Key>, H> Default for Post<M, C, K, H> {
	fn default() -> Self {
		Self {
			part: Padded::default(),
			dealt: Mutex::default(),
			share: AtomicUsize::new(0),
			spent: Mutex::default(),
			found: Mutex::default(),
		}
	}
}

/// What a thread found in a turn.
struct Found<M, H> {
	/// The steps it took, the offered events refused, and the quiet states.
	stats: Stats,
	/// The first quiet rule broken or goal met.
	hit: Option<Stop<H>>,
	/// The first step breaking a rule, its own or the invariant of the state it reaches.
	broken: Option<Stop<H>>,
	/// The first step past a bound.
	past: Option<u64>,
	/// The states it placed, and their ways in.
	next: Vec<M>,
	nodes: Vec<Node>,
	/// The most states waiting at once, on one thread, once each parent is expanded.
	widest: usize,
	/// The states of its share past the state bound.
	beyond: Vec<M>,
}

impl<M, H> Default for Found<M, H> {
	fn default() -> Self {
		Self {
			stats: NONE,
			hit: None,
			broken: None,
			past: None,
			next: Vec::new(),
			nodes: Vec::new(),
			widest: 0,
			beyond: Vec::new(),
		}
	}
}

impl<M, C, K, D, G> Shared<'_, M, C, K, D, G>
where
	M: Machine,
	C: Canonical<M>,
	K: Matching<C::Key>,
	D: Mode,
{
	fn read(&self) -> RwLockReadGuard<'_, Plan<M>> {
		self.plan.read().unwrap_or_else(PoisonError::into_inner)
	}

	fn panicked(&self) -> bool {
		self.panicked.load(Ordering::Acquire)
	}

	/// Set the next turn of the level.
	fn plan(&self, turn: Turn, crew: usize) {
		let mut plan = self.plan.write().unwrap_or_else(PoisonError::into_inner);
		(plan.turn, plan.crew) = (turn, crew);
	}

	/// Set the turn offering the level's steps before `limit`.
	fn offer(&self, limit: u64, crew: usize) {
		self.plan(Turn::Offer, crew);
		self.plan.write().unwrap_or_else(PoisonError::into_inner).limit = limit;
		self.claimed.store(0, Ordering::Relaxed);
	}

	/// Forget the last level, before one starts.
	fn reset(&self) {
		self.claimed.store(0, Ordering::Relaxed);
		self.reached.store(0, Ordering::Relaxed);
		self.closed.store(usize::MAX, Ordering::Relaxed);
		self.hit.store(u64::MAX, Ordering::Relaxed);
		self.broken.store(u64::MAX, Ordering::Relaxed);
		for post in &self.posts {
			post.share.store(0, Ordering::Relaxed);
		}
	}

	/// What each of the `active` threads found in the last turn.
	fn found(&self, active: usize) -> Vec<Found<M, D::Hit>> {
		(self.posts[..active].iter())
			.map(|post| std::mem::take(&mut *lock(&post.found)))
			.collect()
	}

	/// The visited set, in `parts` parts, whole.
	fn join(&self, parts: usize) -> Visited<C::Key, K> {
		Visited::join((self.posts[..parts].iter()).map(|post| std::mem::take(&mut lock(&post.part).visited)))
	}

	/// Split the visited set, in `from` parts, into `to`, between two levels.
	fn split(&self, from: usize, to: usize) {
		for (post, visited) in self.posts.iter().zip(self.join(from).split(to)) {
			lock(&post.part).visited = visited;
		}
	}

	/// Make the states placed in `runs` the level, from index `first`, leaving the last one's to
	/// clone over.
	fn advance(&self, first: u32, runs: impl Iterator<Item = Vec<M>>) {
		let mut plan = self.plan.write().unwrap_or_else(PoisonError::into_inner);
		for (post, (_, states)) in self.posts.iter().zip(plan.runs.drain(..)) {
			*lock(&post.spent) = states;
		}
		plan.first = first;
		plan.len = 0;
		for states in runs {
			if !states.is_empty() {
				let start = plan.len;
				plan.len += states.len();
				plan.runs.push((start, states));
			}
		}
	}

	/// Go on from the start of the level on one thread, `active` having found `found` in it.
	fn resume(
		&self,
		mut level: Level<M>,
		active: usize,
		found: Vec<Found<M, D::Hit>>,
		(panic, observing): (Panic, bool),
	) -> Box<Resume<M, C::Key, K>> {
		let mut new = Visited::<C::Key, K>::default();
		let mut add = |state: &M, stored: Option<&C::Key>| {
			let key = key(self.run.canonical, state, stored);
			new.insert(&key, K::probe(self.engine, &key));
		};
		for post in &self.posts[..active] {
			for reached in lock(&post.part).reached.drain(..) {
				add(&reached.state, reached.key.as_ref());
			}
		}
		for found in &found {
			for state in found.next.iter().chain(&found.beyond) {
				add(state, None);
			}
		}
		let mut plan = self.plan.write().unwrap_or_else(PoisonError::into_inner);
		level.queue = plan.runs.drain(..).flat_map(|(_, states)| states).collect();
		Box::new(Resume {
			level,
			record: Again {
				visited: self.join(active),
				new,
				again: Visited::default(),
			},
			panic,
			observing,
		})
	}
}

/// One thread, with what it reuses from state to state and level to level.
struct Worker<'s, 'a, M: Machine, C: Canonical<M>, K: Matching<C::Key>, D: Mode, G> {
	shared: &'s Shared<'a, M, C, K, D, G>,
	index: usize,
	found: Found<M, D::Hit>,
	/// Whether it is asking the goal.
	observing: bool,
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
	/// The states it is placing.
	placing: Vec<Reached<M, C::Key>>,
}

impl<'s, 'a, M, C, K, D, G> Worker<'s, 'a, M, C, K, D, G>
where
	M: Machine,
	C: Canonical<M>,
	K: Matching<C::Key>,
	D: Mode,
	G: Fn(&Offer<'_, M>, usize, u32) -> bool,
{
	fn new(shared: &'s Shared<'a, M, C, K, D, G>, index: usize) -> Self {
		Self {
			shared,
			index,
			found: Found::default(),
			observing: false,
			bins: Vec::new(),
			idle: Vec::new(),
			full: Vec::new(),
			spares: Vec::new(),
			spare: None,
			events: Vec::new(),
			placing: Vec::new(),
		}
	}

	/// Take each turn this thread is told to until the search is over.
	fn run(mut self) {
		self.shared.crew.work(self.index, || self.turn());
	}

	/// Take a turn, on the first thread, with those up to `active`.
	fn turns(&mut self, active: usize) {
		self.shared.crew.start(active);
		self.turn();
	}

	fn turn(&mut self) {
		let shared = self.shared;
		// Read before the turn ends, as the first thread then plans the next.
		let crew = shared.read().crew;
		// What a panic leaves half done is only what the search on one thread does again.
		let done = std::panic::catch_unwind(AssertUnwindSafe(|| {
			let plan = &*shared.read();
			match plan.turn {
				Turn::Expand => self.expand(plan),
				Turn::Deal => self.deal(plan),
				Turn::Place => self.place(plan),
				Turn::Offer => self.offer(plan),
			}
		}));
		if let Err(panic) = done {
			lock(&shared.panic).get_or_insert((panic, self.observing));
			shared.panicked.store(true, Ordering::Release);
		}
		// Not merged with what the turn before found, which the first thread took.
		*lock(&shared.posts[self.index].found) = std::mem::take(&mut self.found);
		shared.crew.finish(self.index, crew);
	}

	fn expand(&mut self, plan: &Plan<M>) {
		let shared = self.shared;
		let spent = std::mem::take(&mut *lock(&shared.posts[self.index].spent));
		if std::mem::needs_drop::<M>() {
			self.spares.truncate(SPARES);
			self.spares.extend(spent);
		}
		// Held for the whole level by a thread expanding it alone.
		let mut held = (plan.active == 1).then(|| lock(&shared.posts[0].part));
		while self.bins.len() < plan.active {
			self.bins.push(Bin {
				part: self.bins.len(),
				steps: Vec::with_capacity(BIN),
			});
		}
		let grain = grain(plan);
		loop {
			// Released to whoever counts the new states these reach, in `count`.
			let from = shared.claimed.fetch_add(grain, Ordering::AcqRel);
			if from >= plan.len {
				break;
			}
			let to = plan.len.min(from + grain);
			for (at, state) in (from..to).zip(plan.states(from, to)) {
				if shared.panicked() {
					return;
				}
				self.step(plan, at, state, held.as_deref_mut());
			}
		}
		for i in 0..plan.active {
			// Each thread from another part on, so they start apart.
			let part = (self.index + i) % plan.active;
			if !self.bins[part].steps.is_empty() {
				self.fill(part);
			}
		}
		self.look_up(plan, 0);
	}

	/// Expand `state`, at position `at` in the level.
	fn step(&mut self, plan: &Plan<M>, at: usize, state: &M, mut held: Option<&mut Part<M, C, K>>) {
		let shared = self.shared;
		let mode = shared.run.mode;
		let index = plan.first + at as u32;
		if shared.hit.load(Ordering::Relaxed) < order(index, 0) {
			// One thread stops before this state.
			return;
		}
		let ask = |observing: &mut bool, offer: &Offer<'_, M>, depth| {
			*observing = true;
			let holds = (shared.goal)(offer, depth, index);
			*observing = false;
			holds
		};
		// Whether an earlier step broke a rule, so that only whether `state` is quiet is open.
		let mut broken = shared.broken.load(Ordering::Relaxed) < order(index, 0);
		let closed = shared.closed.load(Ordering::Relaxed) <= at;
		let mut events = std::mem::take(&mut self.events);
		events.clear();
		state.events(&mut events);
		let mut quiet = true;
		for (position, event) in events.drain(..).enumerate() {
			if self.spare.is_none() {
				self.spare = self.spares.pop();
			}
			let Some(taken) = Taken::counted(state, &event, &mut self.spare, &mut self.found.stats) else {
				continue;
			};
			quiet = false;
			if broken || plan.quiet {
				break;
			}
			if plan.passed {
				continue;
			}
			let position = u32::try_from(position).ok().filter(|&position| position != LAST);
			let order = order(index, position.expect("more than 2^32 events"));
			if let Some(hit) = mode.rule(|| taken.check(state, &event)) {
				self.broke(order, hit, None);
				broken = true;
				continue;
			}
			let offer = Offer::step(state, &event, taken.next.unwrap_or(state));
			if let Some(hit) = mode.found()
				&& ask(&mut self.observing, &offer, plan.depth + 1)
			{
				self.hit(order, hit);
				return;
			}
			if closed || self.found.past.is_some() {
				// An earlier step passed a bound, so whether the next state is new does not matter.
				continue;
			}
			if mode.found().is_none() && !plan.unchecked {
				// The first pass checked the next state, or no goal is open to steps.
				ask(&mut self.observing, &offer, plan.depth + 1);
			}
			let Some(next) = taken.next else {
				// Still in `state`, which is visited.
				continue;
			};
			let key = shared.run.canonical.key(next);
			let probe = K::probe(shared.engine, &key);
			if let Some(part) = &mut held {
				if plan.last {
					if !part.visited.contains(&key, probe) {
						self.found.past = Some(order);
					}
				} else if part.visited.insert(&key, probe) {
					drop(key);
					let state = self.spare.take().expect("stepped");
					// The first step into it, as one thread takes them in order.
					let key = None;
					part.reached.push(Reached { order, state, key });
					self.count(plan, 1);
				}
				continue;
			}
			let key = match key {
				Cow::Borrowed(_) => None,
				Cow::Owned(key) => Some(key),
			};
			let part = part::<C::Key, K>(probe, plan.active);
			let state = self.spare.take().expect("stepped");
			let steps = &mut self.bins[part].steps;
			steps.push(Step {
				probe,
				reached: Reached { order, state, key },
			});
			if steps.len() == BIN {
				self.fill(part);
				self.look_up(plan, AHEAD * plan.active);
			}
		}
		self.events = events;
		self.found.stats.quiet += usize::from(quiet);
		let last = order(index, LAST);
		if ask(&mut self.observing, &Offer::State { state, quiet }, plan.depth)
			&& let Some(hit) = mode.found()
		{
			self.hit(last, hit);
		} else if quiet && let Some(hit) = mode.rule(|| state.quiet()) {
			self.hit(last, hit);
		}
	}

	/// Step the level again, asking the goal of each step before the plan's limit.
	fn offer(&mut self, plan: &Plan<M>) {
		let shared = self.shared;
		let grain = grain(plan);
		loop {
			let from = shared.claimed.fetch_add(grain, Ordering::Relaxed);
			if from >= plan.len {
				return;
			}
			let to = plan.len.min(from + grain);
			for (at, state) in (from..to).zip(plan.states(from, to)) {
				let index = plan.first + at as u32;
				if shared.panicked() || order(index, 0) >= plan.limit {
					return;
				}
				self.events.clear();
				state.events(&mut self.events);
				// Stepping them all once found their positions to fit.
				for (event, position) in self.events.iter().zip(0..) {
					if order(index, position) >= plan.limit {
						return;
					}
					if let Ok(taken) = Taken::new(state, event, &mut self.spare, None) {
						self.observing = true;
						let offer = Offer::step(state, event, taken.next.unwrap_or(state));
						(shared.goal)(&offer, plan.depth + 1, index);
						self.observing = false;
					}
				}
			}
		}
	}

	/// The search stops at `at`, unless it does earlier.
	fn hit(&mut self, at: u64, hit: D::Hit) {
		self.shared.hit.fetch_min(at, Ordering::Relaxed);
		// States are claimed in order, so any this thread found before is earlier.
		self.found.hit.get_or_insert(Stop { at, hit, child: None });
	}

	/// The step at `at` breaks a rule, or the state it reaches, `child`, does.
	fn broke(&mut self, at: u64, hit: D::Hit, child: Option<u32>) {
		self.shared.broken.fetch_min(at, Ordering::Relaxed);
		self.found.broken.get_or_insert(Stop { at, hit, child });
	}

	/// Count `new` states towards the state bound, closing it once passed.
	fn count(&self, plan: &Plan<M>, new: usize) {
		let shared = self.shared;
		if plan.room == usize::MAX || new == 0 {
			return;
		}
		if shared.reached.fetch_add(new, Ordering::AcqRel) + new > plan.room {
			// Every state counted was reached from one claimed by now.
			let claimed = shared.claimed.load(Ordering::Relaxed);
			shared.closed.fetch_min(claimed, Ordering::Relaxed);
		}
	}

	/// Keep `state` to clone over, unless it holds nothing worth reusing.
	fn reuse(&mut self, state: M) {
		if std::mem::needs_drop::<M>() && self.spares.len() < SPARES {
			self.spares.push(state);
		}
	}

	/// Set the bin for `part` aside to look up, starting another.
	fn fill(&mut self, part: usize) {
		let mut empty = self.idle.pop().unwrap_or_else(|| Bin {
			part,
			steps: Vec::with_capacity(BIN),
		});
		empty.part = part;
		self.full.push(std::mem::replace(&mut self.bins[part], empty));
	}

	/// Look up the full bins whose part no other thread holds, then wait for the parts of others
	/// until at most `ahead` are left.
	fn look_up(&mut self, plan: &Plan<M>, ahead: usize) {
		let shared = self.shared;
		for i in (0..self.full.len()).rev() {
			if let Some(mut part) = try_lock(&shared.posts[self.full[i].part].part) {
				let bin = self.full.swap_remove(i);
				self.visit(plan, bin, &mut part);
			}
		}
		while self.full.len() > ahead {
			let bin = self.full.pop().expect("more than `ahead`");
			let mut part = lock(&shared.posts[bin.part].part);
			self.visit(plan, bin, &mut part);
		}
	}

	/// Look a bin's states up in their part, keeping the new ones there.
	fn visit(&mut self, plan: &Plan<M>, mut bin: Bin<M, C, K>, part: &mut Part<M, C, K>) {
		let canonical = self.shared.run.canonical;
		let before = part.reached.len();
		for Step { probe, mut reached } in bin.steps.drain(..) {
			let own = key(canonical, &reached.state, reached.key.as_ref());
			if plan.last {
				if !part.visited.contains(&own, probe) {
					let past = self.found.past.get_or_insert(reached.order);
					*past = reached.order.min(*past);
				}
			} else if part.visited.insert(&own, probe) {
				drop(own);
				let place = u32::try_from(part.reached.len()).expect("more than 2^32 states");
				part.places
					.insert_unique(K::hash(probe), (probe, place), |&(probe, _)| K::hash(probe));
				part.reached.push(reached);
				continue;
			} else {
				let place = part.places.find(K::hash(probe), |&(other, place)| {
					let kept = &part.reached[place as usize];
					let kept = key(canonical, &kept.state, kept.key.as_ref());
					K::same((&own, probe), (&kept, other))
				});
				if let Some(&(_, place)) = place {
					drop(own);
					let kept = &mut part.reached[place as usize];
					if reached.order < kept.order {
						std::mem::swap(kept, &mut reached);
					}
				}
			}
			self.reuse(reached.state);
		}
		let new = part.reached.len() - before;
		self.count(plan, new);
		self.idle.push(bin);
	}

	/// Split its part's new states among the threads, a share for each run of the level's states.
	fn deal(&mut self, plan: &Plan<M>) {
		let shared = self.shared;
		let post = &shared.posts[self.index];
		let mut part = lock(&post.part);
		part.places.clear();
		let mut dealt = std::mem::take(&mut *lock(&post.dealt));
		dealt.resize_with(plan.active, Vec::new);
		for reached in part.reached.drain(..) {
			let at = (step(reached.order).0 - plan.first) as usize;
			dealt[at * plan.active / plan.len].push(reached);
		}
		for (post, dealt) in shared.posts.iter().zip(&dealt) {
			post.share.fetch_add(dealt.len(), Ordering::Relaxed);
		}
		*lock(&post.dealt) = dealt;
	}

	/// Put its share of the new states in order, then check their invariant.
	fn place(&mut self, plan: &Plan<M>) {
		let shared = self.shared;
		let mut placing = std::mem::take(&mut self.placing);
		// How many states come before its share.
		let mut before = 0;
		if plan.crew == 1 {
			for post in &shared.posts[..plan.active] {
				let part = &mut *lock(&post.part);
				part.places.clear();
				if placing.is_empty() {
					std::mem::swap(&mut placing, &mut part.reached);
				} else {
					placing.append(&mut part.reached);
				}
			}
		} else {
			for post in &shared.posts[..self.index] {
				before += post.share.load(Ordering::Relaxed);
			}
			placing.reserve(shared.posts[self.index].share.load(Ordering::Relaxed));
			for post in &shared.posts[..plan.active] {
				let dealt = std::mem::take(&mut lock(&post.dealt)[self.index]);
				placing.extend(dealt);
			}
		}

		let next = plan.first as usize + plan.len + before;
		let room = plan.room.saturating_sub(before);
		let found = &mut self.found;
		found.nodes.reserve(placing.len().min(room));
		found.next.reserve(placing.len().min(room));
		let mut place = |order, state| {
			let i = found.nodes.len();
			if i < room {
				let (parent, event) = step(order);
				found.nodes.push(Node { parent, event });
				found.next.push(state);
				// Once its parent is expanded, the states up to this one but its parent's wait.
				found.widest = found.widest.max(next + i - parent as usize);
				return;
			}
			if i == room {
				// Shares wholly past the bound say so too, but later.
				found.past.get_or_insert(order);
			}
			found.beyond.push(state);
		};
		if placing.is_sorted_by_key(|reached| reached.order) {
			for reached in placing.drain(..) {
				place(reached.order, reached.state);
			}
		} else {
			// Sorted by reference, as states may be large.
			let mut sorted: Vec<_> = (placing.iter().map(|reached| reached.order)).zip(0u32..).collect();
			sorted.sort_unstable();
			let mut states: Vec<_> = placing.drain(..).map(|reached| Some(reached.state)).collect();
			for (order, i) in sorted {
				place(order, states[i as usize].take().expect("placed once"));
			}
		}
		self.placing = placing;

		assert!(
			(next + self.found.next.len()) as u64 <= 1 << 32,
			"more than 2^32 states"
		);
		for i in 0..self.found.next.len() {
			let Node { parent, event } = self.found.nodes[i];
			let at = order(parent, event);
			if shared.hit.load(Ordering::Relaxed) < at || shared.broken.load(Ordering::Relaxed) < at {
				break;
			}
			if let Some(hit) = shared.run.mode.rule(|| self.found.next[i].invariant()) {
				self.broke(at, hit, Some((next + i) as u32));
				break;
			}
		}
	}
}

#[cfg(test)]
mod test;
