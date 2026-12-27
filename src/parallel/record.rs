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
//! Up to three more turns look at the level's steps again, up to where it stops, since only then is
//! it known which reach states within the bounds that keep the invariant:
//!
//! - [Settle](Turn::Settle): a search may keep more of its states and steps, in a [`Ledger`], as
//!   one for a state graph does, and has each thread go over the steps it took.
//! - [Offer](Turn::Offer): a check whose goals ask about steps offers them those of a level that
//!   no search before it finished, stepping it again.
//! - [Count](Turn::Count): where a rule broke, the threads may have stepped more of the level than
//!   one would, so they count again what one thread steps until it stops.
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
use std::time::{Duration, Instant};

use hashbrown::HashTable;

use super::crew::{Crew, Halt, Padded, lock, try_lock};
use super::{AHEAD, BIN, NONE, Panic, SPARES, Spread};
use crate::coverage::Offer;
use crate::hash::Engine;
use crate::matching::{Canonical, Matching, Mint, Note, SHARDS, Visited, part};
use crate::progress::Hook;
use crate::search::{At, End, Level, Mode, Names, Node, Record, ReplayLimit, Run, Search};
use crate::step::Taken;
use crate::{Bound, Machine, Parallel, Stats, ViolationKind};

/// What a search on several threads keeps of its states and steps beyond each state's way in.
pub(crate) trait Ledger<M: Machine, P, N>: Sync {
	/// What is kept of a new state's probe until it is placed.
	type Stamp: Copy + Send;
	/// One thread's side.
	type Scribe<'l>: Scribe<M, N>
	where
		Self: 'l;
	/// What one thread does as it searches a level again.
	type Watch<'l>: Watch<M>
	where
		Self: 'l;

	fn stamp(&self, probe: P) -> Self::Stamp;

	fn scribe(&self) -> Self::Scribe<'_>;

	/// Go on from the level whose first state is `first`, forgetting what was kept of it.
	fn watch(&self, first: u32) -> Self::Watch<'_>;
}

/// What one of several threads keeps of the states it expands and the steps out of them. Those
/// it does within a level have ascending indices and positions, as do the levels.
pub(crate) trait Scribe<M: Machine, N> {
	/// Whether it has anything to [`settle`](Scribe::settle).
	const SETTLES: bool;
	/// What it knows a step by until its target is looked up.
	type Slot: Copy;
	/// What it kept.
	type Page: Send;

	/// The state at `index` is about to be expanded.
	fn expand(&mut self, index: u32, state: &M);

	/// The state last expanded steps by its event at `position` into `next`, which may be past a
	/// bound or break the invariant.
	fn step(&mut self, state: &M, position: u32, next: &M) -> Self::Slot;

	/// The step of `slot` leads to the state `to` is the note of.
	fn reach(&mut self, slot: Self::Slot, to: N);

	/// Every state reached by the level's steps before `limit` keeps the invariant and the
	/// bounds, and no other step matters. `state` is the level's state at an index.
	fn settle<'m>(&mut self, limit: u64, state: impl Fn(u32) -> &'m M)
	where
		M: 'm;

	fn close(self) -> Self::Page;
}

/// What a search on one thread asks of the states and steps that a [`Ledger`] would keep, so that
/// it panics where the ledger does.
pub(crate) trait Watch<M: Machine> {
	/// As [`Record::expand`].
	fn expand(&mut self, state: &M, at: &At);

	/// As [`Record::stutters`].
	fn stutters(&self, state: &M, next: &M) -> bool;

	/// As [`Record::step`].
	fn step(&mut self, state: &M, event: &M::Event, next: &M, at: &At);
}

/// Nothing.
impl<M: Machine, P, N> Ledger<M, P, N> for () {
	type Stamp = ();
	type Scribe<'l> = ();
	type Watch<'l> = ();

	fn stamp(&self, _: P) {}

	fn scribe(&self) {}

	fn watch(&self, _: u32) {}
}

impl<M: Machine, N> Scribe<M, N> for () {
	const SETTLES: bool = false;
	type Slot = ();
	type Page = ();

	fn expand(&mut self, _: u32, _: &M) {}

	fn step(&mut self, _: &M, _: u32, _: &M) {}

	fn reach(&mut self, (): (), _: N) {}

	fn settle<'m>(&mut self, _: u64, _: impl Fn(u32) -> &'m M)
	where
		M: 'm,
	{
	}

	fn close(self) {}
}

impl<M: Machine> Watch<M> for () {
	fn expand(&mut self, _: &M, _: &At) {}

	fn stutters(&self, _: &M, _: &M) -> bool {
		true
	}

	fn step(&mut self, _: &M, _: &M::Event, _: &M, _: &At) {}
}

/// What a search that visited every state kept.
pub(crate) struct Recorded<Q, K: Matching<Q>, P> {
	pub(crate) visited: Visited<Q, K>,
	/// Each thread's.
	pub(crate) pages: Vec<P>,
	/// A number past every one in `visited`.
	pub(crate) minted: u64,
}

/// Where one thread takes the step of state `index` by its event at `position`.
pub(crate) fn order(index: u32, position: u32) -> u64 {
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
fn step_of(order: u64) -> (u32, u32) {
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
		goal: &(impl Fn(&Offer<'_, M>, usize, u32, Option<&At>) -> bool + Sync),
		names: Names<'_>,
		unchecked: impl Fn(usize) -> bool,
		nodes: &mut Vec<Node>,
		progress: &mut Hook<'_>,
	) -> Search<M, D::Hit>
	where
		K: Matching<C::Key>,
		K::Small: Send,
		K::Shard: Send,
	{
		self.record_in::<K, _>(workers, goal, unchecked, (nodes, names, progress), &(), |_, _| {})
			.0
	}

	/// As [`record`](Run::record), keeping what `ledger` does, unless the search stops or a
	/// thread panics: then one thread searches from that level on, keeping nothing. `placed` is
	/// given the notes and stamps of the new states, but for the initial one, in order.
	#[expect(clippy::type_complexity, reason = "a search and what it kept")]
	pub(crate) fn record_in<'l, K, L>(
		self,
		workers: Parallel,
		goal: &(impl Fn(&Offer<'_, M>, usize, u32, Option<&At>) -> bool + Sync),
		unchecked: impl Fn(usize) -> bool,
		(nodes, names, progress): (&mut Vec<Node>, Names<'_>, &mut Hook<'_>),
		ledger: &'l L,
		mut placed: impl FnMut(&[K::Note], &[L::Stamp]),
	) -> (
		Search<M, D::Hit>,
		Option<Recorded<C::Key, K, Page<'l, M, K, C::Key, L>>>,
	)
	where
		K: Matching<C::Key>,
		K::Small: Send,
		K::Shard: Send,
		L: Ledger<M, K::Probe, K::Note>,
	{
		let mut visited = Visited::<C::Key, K>::default();
		let level = match self.blame(nodes, names, |nodes, at| self.start(&mut visited, nodes, at)) {
			Ok(level) => level,
			Err(search) => return (search, None),
		};
		let Resume {
			level,
			mut record,
			panic,
			observing,
		} = match self.levels(
			workers,
			goal,
			unchecked,
			nodes,
			ledger,
			&mut placed,
			level,
			visited,
			progress,
		) {
			Ok(ended) => return ended,
			Err(resume) => *resume,
		};
		let search = self.blame(nodes, names, |nodes, at| {
			self.explore(level, Some(goal), &mut record, nodes, at, progress)
		});
		// One thread asks a check's goal nothing once it is reached, so may pass where it panicked.
		if let Search::Done(_) = search
			&& !(observing && self.mode.found().is_none())
		{
			// It would have reached any other panic, so the model is not deterministic.
			std::panic::resume_unwind(panic);
		}
		(search, None)
	}

	/// Search on from `level`, or `Err` at the start of a level where a thread panicked.
	#[expect(clippy::type_complexity, reason = "a search or the rest of one")]
	#[expect(clippy::too_many_arguments, reason = "all that a search goes on from")]
	fn levels<'l, K, L>(
		self,
		workers: Parallel,
		goal: &(impl Fn(&Offer<'_, M>, usize, u32, Option<&At>) -> bool + Sync),
		unchecked: impl Fn(usize) -> bool,
		nodes: &mut Vec<Node>,
		ledger: &'l L,
		placed: &mut impl FnMut(&[K::Note], &[L::Stamp]),
		start: Level<M>,
		visited: Visited<C::Key, K>,
		progress: &mut Hook<'_>,
	) -> Result<
		(
			Search<M, D::Hit>,
			Option<Recorded<C::Key, K, Page<'l, M, K, C::Key, L>>>,
		),
		Box<Resume<M, C::Key, K, L::Watch<'l>>>,
	>
	where
		K: Matching<C::Key>,
		K::Small: Send,
		K::Shard: Send,
		L: Ledger<M, K::Probe, K::Note>,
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
			ledger,
			poll: progress.is_set(),
			crew: Crew::new(threads),
			plan: RwLock::new(Plan {
				turn: Turn::Expand,
				depth: 0,
				crew: 1,
				active: 1,
				first: 0,
				len: queue.len(),
				runs: vec![(0, queue.into())],
				limit: u64::MAX,
				last: false,
				passed: false,
				quiet: false,
				unchecked: false,
				room: usize::MAX,
			}),
			posts: (0..threads).map(|_| Post::default()).collect(),
			claimed: Padded::default(),
			reached: Padded::default(),
			// The initial state has the first.
			minted: Padded(AtomicU64::new(1)),
			closed: Padded::default(),
			hit: Padded::default(),
			broken: Padded::default(),
			panicked: Padded::default(),
			panic: Mutex::new(None),
		};
		lock(&shared.posts[0].part).visited = visited;
		thread::scope(|scope| {
			// Release the other threads however this one leaves, or the scope would wait forever.
			let halt = Halt(&shared.crew);
			let mut own = Worker::new(&shared, 0);
			let mut others = Vec::new();
			let mut spread = Spread::new(workers.spread);
			let mut parts = 1;
			let search = loop {
				let depth = stats.depth;
				let first = shared.read().first;
				if self.bounds.replay == Some(ReplayLimit::Stopped(first))
					|| progress.is_set() && progress.explore(stats, &levels)
				{
					break Search::Exceeded(Bound::Stopped, stats, levels, shared.read().end(order(first, LAST)));
				}
				let plan = {
					let plan = &mut *shared.plan.write().unwrap_or_else(PoisonError::into_inner);
					plan.turn = Turn::Expand;
					plan.depth = depth;
					plan.active = spread.active(plan.len, threads);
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
				while others.len() + 1 < active {
					let (shared, index) = (&shared, others.len() + 1);
					others.push(scope.spawn(move || Worker::new(shared, index).run()));
				}
				shared.reset();

				own.busy = spread.learns(len, threads).then_some(Duration::ZERO);
				let mut stopped = None;
				loop {
					own.turns(active);
					let expanded = shared.claimed.load(Ordering::Relaxed);
					if expanded >= len || shared.panicked() {
						break;
					}
					// Completed claims form a prefix. Keep the workers' findings for placement
					// and count only admitted states (new ones await their invariant).
					if progress.is_set() {
						let mut current = stats;
						for post in &shared.posts[..active] {
							current.add_steps(lock(&post.found).stats);
							current.distinct += lock(&post.part).reached.len();
						}
						if progress.explore(current, &levels)
							&& shared.hit.load(Ordering::Relaxed) == u64::MAX
							&& shared.broken.load(Ordering::Relaxed) == u64::MAX
						{
							stopped = Some((current, expanded));
							break;
						}
					}
				}
				if let Some(busy) = own.busy {
					spread.learn(len, active, busy);
				}
				let mut found = shared.found(active);
				let resume = |stats, levels, passed, found: Vec<Found<M, D::Hit, K::Note, L::Stamp>>| {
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
						(found.notes, found.stamps) = (placed.notes, placed.stamps);
						found.widest = placed.widest;
					}
					if shared.panicked() {
						return resume(stats, levels, passed, found);
					}
				}
				// One thread settles and offers each step as it takes it, so also those before the first
				// that stops it, whose next state was thus visited, or placed and found to keep the
				// invariant.
				let stops = found.iter().flat_map(|found| {
					let hit = found.hit.map(|stop| stop.at);
					let broken = found.broken.map(|stop| stop.at);
					[hit, broken, found.past]
				});
				let limit = stops.flatten().min().unwrap_or(u64::MAX);
				// A progress stop has no verdict to settle or offer. Keep only the claims
				// already completed before the callback, so a wide level cannot run on.
				let limit = stopped.map_or(limit, |(_, expanded)| limit.min(order(first + expanded as u32, 0)));
				let settles = L::Scribe::SETTLES && passed.is_none();
				let broken = least(found.iter().filter_map(|found| found.broken));
				// The first stop of a check, whose counts it reports; a find reports none.
				let stop = least(hit.into_iter().chain(broken)).filter(|_| checks);
				for (turn, takes) in [
					(Turn::Settle, settles),
					(Turn::Offer, offers),
					(Turn::Count, stop.is_some()),
				] {
					if !takes {
						continue;
					}
					shared.again(turn, limit, active);
					own.turns(active);
					if shared.panicked() {
						return resume(stats, levels, passed, found);
					}
				}

				let plan = shared.read();
				for found in &found {
					nodes.extend_from_slice(&found.nodes);
				}
				let counted = stop.map(|stop| {
					let next = first as usize + len;
					// One thread admits the states reached before it stops, and one that breaks the
					// invariant.
					stats.distinct = next + usize::from(stop.child.is_some());
					for (i, node) in nodes[next..].iter().enumerate() {
						if order(node.parent, node.event) >= stop.at {
							break;
						}
						stats.distinct += 1;
						stats.queue = stats.queue.max(next + i - node.parent as usize);
					}
					shared.found(active)
				});
				for found in counted.as_ref().unwrap_or(&found) {
					stats.add_steps(found.stats);
					stats.queue = stats.queue.max(found.widest);
				}
				if let Some(Stop { at, hit, .. }) = hit {
					break Search::Hit(hit, stats, plan.end(at));
				}
				let end = (first as usize + len) as u32;
				if let Some(Stop { at, hit, child }) = broken {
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
					break Search::Hit(hit, stats, end);
				}
				if let Some((current, expanded)) = stopped {
					let end = plan.end(order(first + expanded as u32, LAST));
					break Search::Exceeded(Bound::Stopped, current, levels, end);
				}
				if let Some(at) = found.iter().filter_map(|found| found.past).min() {
					let bound = self.bounds.passed(stats.distinct + plan.room.min(new), depth);
					passed = Some((bound.expect("past it"), depth, plan.end(at)));
				}
				drop(plan);
				let reached = nodes.len() - stats.distinct;
				if reached == 0 {
					break match passed {
						Some((bound, _, end)) => Search::Exceeded(bound, stats, levels, end),
						None => Search::Done(stats),
					};
				}
				if self.bounds.replay == Some(ReplayLimit::Verdict(depth)) {
					break Search::Done(stats);
				}
				stats.distinct += reached;
				stats.depth += 1;
				levels.push(reached);
				for found in &found {
					placed(&found.notes, &found.stamps);
				}
				shared.advance(end, found.into_iter().map(|found| found.next));
			};
			if !matches!(search, Search::Done(_)) {
				return Ok((search, None));
			}
			drop(halt);
			let others = others.into_iter().map(|other| match other.join() {
				Ok(page) => page,
				Err(panic) => std::panic::resume_unwind(panic),
			});
			let pages = [own.scribe.close()].into_iter().chain(others).collect();
			let recorded = Recorded {
				visited: shared.join(parts),
				pages,
				minted: shared.minted.load(Ordering::Relaxed),
			};
			Ok((search, Some(recorded)))
		})
	}
}

/// What each thread of a search with ledger `L` kept.
type Page<'l, M, K, Q, L> =
	<<L as Ledger<M, <K as Matching<Q>>::Probe, <K as Matching<Q>>::Note>>::Scribe<'l> as Scribe<
		M,
		<K as Matching<Q>>::Note,
	>>::Page;

/// The earliest of `stops`.
fn least<H>(stops: impl Iterator<Item = Stop<H>>) -> Option<Stop<H>> {
	stops.min_by_key(|stop| stop.at)
}

/// A search to go on with on one thread, from the start of a level.
struct Resume<M: Machine, Q, K: Matching<Q>, W> {
	level: Level<M>,
	record: Again<Q, K, W>,
	/// The first panic of a thread, and whether the goal is what panicked.
	panic: Panic,
	observing: bool,
}

/// The visited states at the start of a level that was then partly searched.
struct Again<Q, K: Matching<Q>, W> {
	/// Those and some of the next level's.
	visited: Visited<Q, K>,
	/// Those of the next level's.
	new: Visited<Q, K>,
	/// Of `new`, those visited again since.
	again: Visited<Q, K>,
	watch: W,
}

impl<M: Machine, Q, K: Matching<Q>, W: Watch<M>> Record<M, Q, K> for Again<Q, K, W> {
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

	fn expand(&mut self, state: &M, at: &At) {
		self.watch.expand(state, at);
	}

	fn stutters(&self, state: &M, next: &M, (): &()) -> bool {
		self.watch.stutters(state, next)
	}

	fn step(&mut self, state: &M, event: &M::Event, next: &M, (): (), at: &At) {
		self.watch.step(state, event, next, at);
	}
}

/// What the threads do together before they wait for each other.
#[derive(Clone, Copy)]
enum Turn {
	Expand,
	Deal,
	Place,
	Settle,
	Offer,
	Count,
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
	/// The order before which the level's steps are settled and offered.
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

	/// The state at `index`.
	fn state(&self, index: u32) -> &M {
		let at = (index - self.first) as usize;
		self.states(at, at + 1).next().expect("in the level")
	}

	/// The trace's end where the search stops at `order`.
	fn end(&self, order: u64) -> End<M> {
		let (index, position) = step_of(order);
		let state = self.state(index).clone();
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
struct Reached<M, N, S> {
	/// The order of the least step into it so far.
	order: u64,
	state: M,
	note: N,
	stamp: S,
}

/// A part's new states, for each thread to place, which takes each as its turn comes.
type Dealt<M, N, S> = Vec<Vec<Option<Reached<M, N, S>>>>;

/// The key of `state`, given it if the state is not its own.
fn key<'a, M, C: Canonical<M>>(canonical: &C, state: &'a M, key: Option<&'a C::Key>) -> Cow<'a, C::Key> {
	match key {
		Some(key) => Cow::Borrowed(key),
		None => canonical.key(state),
	}
}

/// A part of the visited set.
struct Part<M, C: Canonical<M>, K: Matching<C::Key>, S> {
	visited: Visited<C::Key, K>,
	/// What it notes of the next new state.
	mint: Mint,
	/// Those among them of the next level.
	reached: Vec<Reached<M, K::Note, S>>,
	/// The key of each, unless the states are their own.
	keys: Vec<C::Key>,
	/// Where each is in `reached`, by its probe, where several threads expand the level: one
	/// finds the least step into each first.
	places: HashTable<(K::Probe, u32)>,
}

impl<M, C: Canonical<M>, K: Matching<C::Key>, S> Default for Part<M, C, K, S> {
	fn default() -> Self {
		Self {
			visited: Visited::default(),
			mint: Mint::default(),
			reached: Vec::new(),
			keys: Vec::new(),
			places: HashTable::new(),
		}
	}
}

/// A successor to look up.
struct Step<M, P, T> {
	probe: P,
	order: u64,
	state: M,
	slot: T,
}

/// Successors to look up in one part together.
struct Bin<M, C: Canonical<M>, K: Matching<C::Key>, T> {
	part: usize,
	steps: Vec<Step<M, K::Probe, T>>,
	/// As [`Part::keys`].
	keys: Vec<C::Key>,
}

impl<M, C: Canonical<M>, K: Matching<C::Key>, T> Bin<M, C, K, T> {
	fn empty(part: usize) -> Self {
		Self {
			part,
			steps: Vec::with_capacity(BIN),
			keys: Vec::new(),
		}
	}
}

/// What every thread of a search shares.
struct Shared<'a, 'l, M: Machine, C: Canonical<M>, K: Matching<C::Key>, D: Mode, G, L>
where
	L: Ledger<M, K::Probe, K::Note>,
{
	run: Run<'a, M, C, D>,
	engine: Engine,
	goal: &'a G,
	ledger: &'l L,
	/// End each expansion turn after one claim per worker for the caller to poll.
	poll: bool,
	crew: Crew,
	plan: RwLock<Plan<M>>,
	/// One for each thread, the calling one's first.
	posts: Posts<M, C, K, D::Hit, L::Stamp>,
	/// How many of the level's states are claimed, from the first; past its end once all are.
	claimed: Padded<AtomicUsize>,
	/// How many new states were found, counted only under a state bound.
	reached: Padded<AtomicUsize>,
	/// A number past every one given a part to note its new states by.
	minted: Padded<AtomicU64>,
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
struct Post<M, C: Canonical<M>, K: Matching<C::Key>, H, S> {
	/// Every probe belongs to one of the parts of the threads expanding the level.
	part: Padded<Mutex<Part<M, C, K, S>>>,
	/// The new states of its part, dealt to each thread to place.
	dealt: Mutex<Dealt<M, K::Note, S>>,
	/// How many states it is to place.
	share: AtomicUsize,
	/// States of the level above, to clone over.
	spent: Mutex<Vec<M>>,
	found: Mutex<Found<M, H, K::Note, S>>,
}

impl<M, C: Canonical<M>, K: Matching<C::Key>, H, S> Default for Post<M, C, K, H, S> {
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
struct Found<M, H, N, S> {
	/// The steps it took, the offered events refused, and the quiet states.
	stats: Stats,
	/// The first quiet rule broken or goal met.
	hit: Option<Stop<H>>,
	/// The first step breaking a rule, its own or the invariant of the state it reaches.
	broken: Option<Stop<H>>,
	/// The first step past a bound.
	past: Option<u64>,
	/// The states it placed, and their ways in, notes, and stamps.
	next: Vec<M>,
	nodes: Vec<Node>,
	notes: Vec<N>,
	stamps: Vec<S>,
	/// The most states waiting at once, on one thread, once each parent is expanded.
	widest: usize,
	/// The states of its share past the state bound.
	beyond: Vec<M>,
}

impl<M, H, N, S> Default for Found<M, H, N, S> {
	fn default() -> Self {
		Self {
			stats: NONE,
			hit: None,
			broken: None,
			past: None,
			next: Vec::new(),
			nodes: Vec::new(),
			notes: Vec::new(),
			stamps: Vec::new(),
			widest: 0,
			beyond: Vec::new(),
		}
	}
}

impl<'l, M, C, K, D, G, L> Shared<'_, 'l, M, C, K, D, G, L>
where
	M: Machine,
	C: Canonical<M>,
	K: Matching<C::Key>,
	D: Mode,
	L: Ledger<M, K::Probe, K::Note>,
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

	/// Set the next turn, to look again at the level's steps before `limit`.
	fn again(&self, turn: Turn, limit: u64, crew: usize) {
		self.plan(turn, crew);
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
	#[expect(clippy::type_complexity, reason = "one for each thread")]
	fn found(&self, active: usize) -> Vec<Found<M, D::Hit, K::Note, L::Stamp>> {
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
		found: Vec<Finding<M, C, K, D, L>>,
		(panic, observing): (Panic, bool),
	) -> Box<Resume<M, C::Key, K, L::Watch<'l>>> {
		let mut new = Visited::<C::Key, K>::default();
		let mut add = |state: &M, stored: Option<&C::Key>| {
			let key = key(self.run.canonical, state, stored);
			new.insert(&key, K::probe(self.engine, &key));
		};
		for post in &self.posts[..active] {
			let part = &mut *lock(&post.part);
			let mut keys = part.keys.drain(..);
			for reached in part.reached.drain(..) {
				add(&reached.state, keys.next().as_ref());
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
				watch: self.ledger.watch(plan.first),
			},
			panic,
			observing,
		})
	}
}

/// One thread, with what it reuses from state to state and level to level.
struct Worker<'s, 'a, 'l, M: Machine, C: Canonical<M>, K: Matching<C::Key>, D: Mode, G, L>
where
	L: Ledger<M, K::Probe, K::Note>,
{
	shared: &'s Shared<'a, 'l, M, C, K, D, G, L>,
	index: usize,
	scribe: L::Scribe<'l>,
	found: Found<M, D::Hit, K::Note, L::Stamp>,
	/// How long it took to expand the level, but for waiting on the others, if that is timed.
	busy: Option<Duration>,
	/// Whether this worker is calling the goal.
	observing: bool,
	/// The bin it is filling for each part.
	bins: Bins<'l, M, C, K, L>,
	/// Emptied bins.
	idle: Bins<'l, M, C, K, L>,
	/// Full bins yet to be looked up.
	full: Bins<'l, M, C, K, L>,
	/// States to clone over, reusing what they allocated.
	spares: Vec<M>,
	/// What a step builds its next state in, taken once that state is kept or binned.
	spare: Option<M>,
	events: Vec<M::Event>,
}

/// The probe and the note that matching `K` keeps of a key of `C`.
type Probe<M, C, K> = <K as Matching<<C as Canonical<M>>::Key>>::Probe;
type Noted<M, C, K> = <K as Matching<<C as Canonical<M>>::Key>>::Note;

/// What ledger `L` stamps a state with.
type Stamp<M, C, K, L> = <L as Ledger<M, Probe<M, C, K>, Noted<M, C, K>>>::Stamp;

type Posts<M, C, K, H, S> = Vec<Post<M, C, K, H, S>>;
type Finding<M, C, K, D, L> = Found<M, <D as Mode>::Hit, Noted<M, C, K>, Stamp<M, C, K, L>>;
type Bins<'l, M, C, K, L> = Vec<Bin<M, C, K, Slot<'l, M, C, K, L>>>;

/// What a thread's scribe knows a step by.
type Slot<'l, M, C, K, L> =
	<<L as Ledger<M, Probe<M, C, K>, Noted<M, C, K>>>::Scribe<'l> as Scribe<M, Noted<M, C, K>>>::Slot;

impl<'s, 'a, 'l, M, C, K, D, G, L> Worker<'s, 'a, 'l, M, C, K, D, G, L>
where
	M: Machine,
	C: Canonical<M>,
	K: Matching<C::Key>,
	D: Mode,
	G: Fn(&Offer<'_, M>, usize, u32, Option<&At>) -> bool,
	L: Ledger<M, K::Probe, K::Note>,
{
	fn new(shared: &'s Shared<'a, 'l, M, C, K, D, G, L>, index: usize) -> Self {
		Self {
			shared,
			index,
			scribe: shared.ledger.scribe(),
			found: Found::default(),
			busy: None,
			observing: false,
			bins: Vec::new(),
			idle: Vec::new(),
			full: Vec::new(),
			spares: Vec::new(),
			spare: None,
			events: Vec::new(),
		}
	}

	/// Take each turn this thread is told to until the search is over, returning what it kept.
	fn run(mut self) -> <L::Scribe<'l> as Scribe<M, K::Note>>::Page {
		let crew = &self.shared.crew;
		crew.work(self.index, || self.turn());
		self.scribe.close()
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
				Turn::Expand => {
					if shared.poll {
						self.found = std::mem::take(&mut *lock(&shared.posts[self.index].found));
					}
					let start = self.busy.map(|_| Instant::now());
					self.expand(plan);
					if let (Some(busy), Some(start)) = (&mut self.busy, start) {
						*busy += start.elapsed();
					}
				}
				Turn::Deal => self.deal(plan),
				Turn::Place => self.place(plan),
				Turn::Settle => self.scribe.settle(plan.limit, |index| plan.state(index)),
				Turn::Offer => self.offer(plan),
				Turn::Count => self.tally(plan),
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
			self.bins.push(Bin::empty(self.bins.len()));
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
			if shared.poll {
				break;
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
	fn step(&mut self, plan: &Plan<M>, at: usize, state: &M, mut held: Option<&mut Part<M, C, K, L::Stamp>>) {
		let shared = self.shared;
		let mode = shared.run.mode;
		let index = plan.first + at as u32;
		if shared.hit.load(Ordering::Relaxed) < order(index, 0) {
			// One thread stops before this state.
			return;
		}
		self.scribe.expand(index, state);
		let ask = |observing: &mut bool, offer: &Offer<'_, M>, depth| {
			*observing = true;
			let holds = (shared.goal)(offer, depth, index, None);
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
			let position = position.expect("more than 2^32 events");
			let order = order(index, position);
			if let Some(hit) = mode.rule(taken.kind(), || taken.check(state, &event)) {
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
			let slot = self.scribe.step(state, position, next);
			if let Some(part) = &mut held {
				let note = K::Note::mint(&mut part.mint, &shared.minted);
				let visited = if plan.last {
					part.visited.find(&key, probe).ok_or(None)
				} else {
					part.visited.note(&key, probe, note).err().ok_or(Some(note))
				};
				match visited {
					Ok(to) => self.scribe.reach(slot, to),
					Err(None) => self.found.past = Some(order),
					Err(Some(note)) => {
						drop(key);
						K::Note::spend(&mut part.mint);
						self.scribe.reach(slot, note);
						part.reached.push(Reached {
							// The first step into it, as one thread takes them in order.
							order,
							state: self.spare.take().expect("stepped"),
							note,
							stamp: shared.ledger.stamp(probe),
						});
						self.count(plan, 1);
					}
				}
				continue;
			}
			let key = match key {
				Cow::Borrowed(_) => None,
				Cow::Owned(key) => Some(key),
			};
			let part = part::<C::Key, K>(probe, plan.active);
			let state = self.spare.take().expect("stepped");
			let bin = &mut self.bins[part];
			bin.steps.push(Step {
				probe,
				order,
				state,
				slot,
			});
			bin.keys.extend(key);
			if bin.steps.len() == BIN {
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
		} else if quiet && let Some(hit) = mode.rule(ViolationKind::Quiet, || state.quiet()) {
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
						(shared.goal)(&offer, plan.depth + 1, index, None);
						self.observing = false;
					}
				}
			}
		}
	}

	/// Step the level again, counting only what one thread steps of it before it stops: nothing
	/// past the first [`hit`](Shared::hit), and past the first step that
	/// [broke](Shared::broken) a rule, each state up to its first accepted step, which shows it is
	/// not quiet.
	fn tally(&mut self, plan: &Plan<M>) {
		let shared = self.shared;
		let (hit, broken) = (
			shared.hit.load(Ordering::Relaxed),
			shared.broken.load(Ordering::Relaxed),
		);
		let grain = grain(plan);
		loop {
			let from = shared.claimed.fetch_add(grain, Ordering::Relaxed);
			if from >= plan.len {
				return;
			}
			let to = plan.len.min(from + grain);
			for (at, state) in (from..to).zip(plan.states(from, to)) {
				let index = plan.first + at as u32;
				if shared.panicked() || order(index, 0) > hit {
					return;
				}
				self.events.clear();
				state.events(&mut self.events);
				let mut quiet = true;
				for (event, position) in self.events.iter().zip(0..) {
					if Taken::counted(state, event, &mut self.spare, &mut self.found.stats).is_some() {
						quiet = false;
						if order(index, position) > broken {
							break;
						}
					}
				}
				self.found.stats.quiet += usize::from(quiet);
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
		let mut empty = self.idle.pop().unwrap_or_else(|| Bin::empty(part));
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
	fn visit(
		&mut self,
		plan: &Plan<M>,
		mut bin: Bin<M, C, K, Slot<'l, M, C, K, L>>,
		part: &mut Part<M, C, K, L::Stamp>,
	) {
		let shared = self.shared;
		let canonical = shared.run.canonical;
		let before = part.reached.len();
		let mut keys = bin.keys.drain(..);
		for step in bin.steps.drain(..) {
			let Step {
				probe,
				order,
				mut state,
				slot,
			} = step;
			let stored = keys.next();
			let own = key(canonical, &state, stored.as_ref());
			let note = K::Note::mint(&mut part.mint, &shared.minted);
			let visited = if plan.last {
				part.visited.find(&own, probe)
			} else {
				part.visited.note(&own, probe, note).err()
			};
			let Some(to) = visited else {
				drop(own);
				if plan.last {
					let past = self.found.past.get_or_insert(order);
					*past = order.min(*past);
					self.reuse(state);
					continue;
				}
				K::Note::spend(&mut part.mint);
				self.scribe.reach(slot, note);
				let place = u32::try_from(part.reached.len()).expect("more than 2^32 states");
				part.places
					.insert_unique(K::hash(probe), (probe, place), |&(probe, _)| K::hash(probe));
				part.keys.extend(stored);
				part.reached.push(Reached {
					order,
					state,
					note,
					stamp: shared.ledger.stamp(probe),
				});
				continue;
			};
			self.scribe.reach(slot, to);
			let place = part.places.find(K::hash(probe), |&(other, place)| {
				let kept = &part.reached[place as usize];
				let kept = key(canonical, &kept.state, part.keys.get(place as usize));
				K::same((&own, probe), (&kept, other))
			});
			if let Some(&(_, place)) = place {
				drop(own);
				// Its key, if kept, equals the one there.
				let kept = &mut part.reached[place as usize];
				if order < kept.order {
					kept.order = order;
					std::mem::swap(&mut kept.state, &mut state);
				}
			}
			self.reuse(state);
		}
		drop(keys);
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
		part.keys.clear();
		// Freed rather than kept, as it takes far more than the bins a wide level is found in.
		let reached = std::mem::take(&mut part.reached);
		let share = |reached: &Reached<_, _, _>| {
			let at = (step_of(reached.order).0 - plan.first) as usize;
			at * plan.active / plan.len
		};
		let mut counts = vec![0; plan.active];
		reached.iter().for_each(|reached| counts[share(reached)] += 1);
		let mut dealt: Vec<_> = counts.iter().map(|&count| Vec::with_capacity(count)).collect();
		for reached in reached {
			dealt[share(&reached)].push(Some(reached));
		}
		for (post, count) in shared.posts.iter().zip(counts) {
			post.share.fetch_add(count, Ordering::Relaxed);
		}
		*lock(&post.dealt) = dealt;
	}

	/// Put its share of the new states in order, then check their invariant.
	fn place(&mut self, plan: &Plan<M>) {
		let shared = self.shared;
		// How many states come before its share, and how many are in it.
		let mut before = 0;
		let share;
		let mut alone = None;
		let mut dealt = Vec::new();
		if plan.active == 1 {
			let part = lock(&shared.posts[0].part);
			share = part.reached.len();
			alone = Some(part);
		} else if plan.crew == 1 {
			for post in &shared.posts[..plan.active] {
				let part = &mut *lock(&post.part);
				part.places.clear();
				part.keys.clear();
				dealt.push(part.reached.drain(..).map(Some).collect::<Vec<_>>());
			}
			share = dealt.iter().map(Vec::len).sum();
		} else {
			for post in &shared.posts[..self.index] {
				before += post.share.load(Ordering::Relaxed);
			}
			share = shared.posts[self.index].share.load(Ordering::Relaxed);
			for post in &shared.posts[..plan.active] {
				dealt.push(std::mem::take(&mut lock(&post.dealt)[self.index]));
			}
		}

		let next = plan.first as usize + plan.len + before;
		let room = plan.room.saturating_sub(before);
		let found = &mut self.found;
		let placed = share.min(room);
		found.nodes.reserve_exact(placed);
		found.next.reserve_exact(placed);
		found.notes.reserve_exact(placed);
		found.stamps.reserve_exact(placed);
		let mut place = |reached: Reached<_, _, _>| {
			let Reached {
				order,
				state,
				note,
				stamp,
			} = reached;
			let i = found.nodes.len();
			if i < room {
				let (parent, event) = step_of(order);
				found.nodes.push(Node { parent, event });
				found.next.push(state);
				found.notes.push(note);
				found.stamps.push(stamp);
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
		if let Some(mut part) = alone {
			// Its one thread took the steps in order.
			part.reached.drain(..).for_each(&mut place);
		} else {
			// Sorted by reference, as states may be large.
			let mut sorted = Vec::with_capacity(share);
			for (from, dealt) in (0u32..).zip(&dealt) {
				let orders = dealt.iter().flatten().map(|reached| reached.order);
				sorted.extend(orders.zip(0u32..).map(|(order, i)| (order, from, i)));
			}
			sorted.sort_unstable();
			for (_, from, i) in sorted {
				place(dealt[from as usize][i as usize].take().expect("placed once"));
			}
		}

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
			if let Some(hit) = shared
				.run
				.mode
				.rule(ViolationKind::Invariant, || self.found.next[i].invariant())
			{
				self.broke(at, hit, Some((next + i) as u32));
				break;
			}
		}
	}
}

#[cfg(test)]
mod test;
