//! The breadth-first search every safety check and `find` runs, on one thread.

use std::cell::Cell;
use std::collections::VecDeque;
use std::fmt;
use std::panic::AssertUnwindSafe;

#[cfg(doc)]
use crate::Checker;
use crate::coverage::Offer;
use crate::error::Breach;
use crate::hash::{Engine, Fingerprint};
use crate::matching::{Canonical, Compact, Prefix, Probe, SERIAL_BATCH, SHALLOW, Visited, fingerprint};
use crate::progress::Hook;
use crate::step::Taken;
use crate::{Bound, Error, Exceeded, Machine, SearchPhase, Stats, Trace, ViolationKind, panic, step};

/// The states in a level worth another thread: with fewer, handing states over costs more than
/// the thread saves, unless steps prove expensive.
pub(crate) const SPREAD: usize = 128;

/// How much of the model to audit before a search.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Audit {
	Off,
	/// Every concrete state within the search's bounds.
	Full,
	/// As `Full`, but at most this many concrete states.
	Limit(usize),
	/// One representative per reduced key, plus two steps of behavior at each merge.
	Merges,
}

/// The bounds a search stops at.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Bounds {
	pub(crate) states: Option<usize>,
	pub(crate) depth: Option<usize>,
	pub(crate) replay: Option<ReplayLimit>,
}

impl Bounds {
	/// The state bound, if `admitted` states already fill it.
	pub(crate) fn full(self, admitted: usize) -> Option<Bound> {
		self.states.filter(|&n| admitted >= n).map(Bound::States)
	}

	/// The depth bound, if a step out of a state `depth` steps in passes it.
	pub(crate) fn deepest(self, depth: usize) -> Option<Bound> {
		self.depth.filter(|&d| depth >= d).map(Bound::Depth)
	}

	/// The bound a new state passes, a step out of one `depth` steps in, once `admitted` are in.
	// As one match, since chaining the checks above costs every step a tenth more instructions.
	pub(crate) fn passed(self, admitted: usize, depth: usize) -> Option<Bound> {
		match self {
			Self { states: Some(n), .. } if admitted >= n => Some(Bound::States(n)),
			Self { depth: Some(d), .. } if depth >= d => Some(Bound::Depth(d)),
			_ => None,
		}
	}
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ReplayLimit {
	/// Reproduce the full verdict, including counts for steps past a bound.
	Verdict(usize),
	/// Stop before expanding this state, where the first search was told to.
	Stopped(u32),
}

/// How many states a search expands between two calls of [`on_progress`](Checker::on_progress)
/// within a level, a power of two. Tests poll at every state, to stop at each.
pub(crate) const POLL: usize = if cfg!(test) { 1 } else { 4096 };

/// What a search is for, which decides whether rules are checked and what stops it early.
pub(crate) trait Mode: Copy {
	/// What stopped the search at a state.
	type Hit: Copy + PartialEq + fmt::Debug + Send;

	/// What a rule stops the search with, if checked and broken.
	fn rule(self, kind: ViolationKind, rule: impl FnOnce() -> Result<(), &'static str>) -> Option<Self::Hit>;

	/// What a goal that holds stops the search with, if it does.
	fn found(self) -> Option<Self::Hit>;
}

/// Check every rule, stopping at a broken one; goals only observe.
#[derive(Clone, Copy)]
pub(crate) struct Check;

/// Stop where a goal holds, checking no rule.
#[derive(Clone, Copy)]
pub(crate) struct Find;

impl Mode for Check {
	/// The rule broken.
	type Hit = Breach;

	#[inline]
	fn rule(self, kind: ViolationKind, rule: impl FnOnce() -> Result<(), &'static str>) -> Option<Breach> {
		rule().err().map(|rule| Breach { rule, kind })
	}

	fn found(self) -> Option<Breach> {
		None
	}
}

impl Mode for Find {
	type Hit = ();

	#[inline]
	fn rule(self, _: ViolationKind, _: impl FnOnce() -> Result<(), &'static str>) -> Option<()> {
		None
	}

	fn found(self) -> Option<()> {
		Some(())
	}
}

/// What every pass of one search shares, on one thread or several.
pub(crate) struct Run<'a, M, C, D> {
	pub(crate) init: &'a M,
	pub(crate) bounds: Bounds,
	pub(crate) canonical: &'a C,
	pub(crate) mode: D,
}

impl<M, C, D: Copy> Copy for Run<'_, M, C, D> {}

impl<M, C, D: Copy> Clone for Run<'_, M, C, D> {
	fn clone(&self) -> Self {
		*self
	}
}

impl<M, C, D> Run<'_, M, C, D> {
	/// The same search again, stopping at `limit`.
	pub(crate) fn until(self, limit: ReplayLimit) -> Self {
		let bounds = Bounds {
			replay: Some(limit),
			..self.bounds
		};
		Self { bounds, ..self }
	}
}

impl<M: Machine, C: Canonical<M>> Run<'_, M, C, Check> {
	/// A check without goals records links only when reconstructing a failure.
	pub(crate) fn check(self, progress: &mut Hook<'_>) -> Result<Stats, Error<Trace<M>>> {
		let goal = None::<fn(&Offer<'_, M>, usize, u32, Option<&At>) -> bool>;
		let at = At::new();
		// The visited set is a temporary, so it and the frontier are freed before a replay
		// allocates its own.
		let first = std::panic::catch_unwind(AssertUnwindSafe(|| self.explore(goal, &mut (), &mut (), &at, progress)));
		let first = first.unwrap_or_else(|payload| {
			let Some(depth) = at.depth.get() else {
				// Not the model, so no events led to it.
				std::panic::resume_unwind(payload);
			};
			// The model panicked, so search again keeping each state's way in, to name the events
			// to where it does. Never expand a deeper level if the panic disappears.
			self.until(ReplayLimit::Verdict(depth)).search(
				goal,
				Names::NONE,
				&mut (),
				&mut Vec::new(),
				&mut Hook::default(),
			);
			std::panic::resume_unwind(payload)
		});
		// The search is deterministic, so a second one ends at the same verdict and depth, and
		// keeping each state's way in costs only the states up to there.
		let (stats, limit) = match &first {
			Search::Done(stats) => return Ok(*stats),
			Search::Exceeded(Bound::Stopped, stats, _, end) => (stats, ReplayLimit::Stopped(end.index)),
			Search::Hit(_, stats, _) | Search::Exceeded(_, stats, _, _) => (stats, ReplayLimit::Verdict(stats.depth)),
		};
		// The verdict stands, so what this answers changes nothing.
		progress.tell(*stats, SearchPhase::Replay);
		let mut nodes = Vec::new();
		let replay = self
			.until(limit)
			.search(goal, Names::NONE, &mut (), &mut nodes, &mut Hook::default());
		assert!(
			replay.same(&first),
			"a second search reached a different verdict: `events` or `step` is not deterministic"
		);
		self.verdict(&nodes, replay)
	}

	/// Announce trace reconstruction only for a failed safety check.
	pub(crate) fn checked(
		self,
		nodes: &[Node],
		result: Search<M, Breach>,
		progress: &mut Hook<'_>,
	) -> Result<Stats, Error<Trace<M>>> {
		if let Search::Hit(_, stats, _) | Search::Exceeded(_, stats, _, _) = &result {
			progress.tell(*stats, SearchPhase::Replay);
		}
		self.verdict(nodes, result)
	}

	/// A search's verdict, its trace replayed along `nodes`.
	pub(crate) fn verdict(self, nodes: &[Node], search: Search<M, Breach>) -> Result<Stats, Error<Trace<M>>> {
		match search {
			Search::Done(stats) => Ok(stats),
			Search::Hit(breach, stats, end) => Err(Error::Violation(Box::new(
				breach.violation(trace(self.init, nodes, end), Some(stats)),
			))),
			Search::Exceeded(bound, stats, levels, end) => Err(Error::Exceeded(Box::new(Exceeded {
				bound,
				stats,
				levels,
				trace: trace(self.init, nodes, end),
			}))),
		}
	}
}

impl<M: Machine, C: Canonical<M>> Run<'_, M, C, Find> {
	/// What [`find`](Checker::find) reports of a search, its trace replayed along `nodes`.
	pub(crate) fn witness(
		self,
		nodes: &[Node],
		search: Search<M, ()>,
	) -> Result<Option<Trace<M>>, Box<Exceeded<Trace<M>>>> {
		match search {
			Search::Done(_) => Ok(None),
			Search::Hit((), _, end) => Ok(Some(trace(self.init, nodes, end))),
			Search::Exceeded(bound, stats, levels, end) => Err(Box::new(Exceeded {
				bound,
				stats,
				levels,
				trace: trace(self.init, nodes, end),
			})),
		}
	}
}

/// Shared breadth-first cursor carried from the exact-prefix phase into the sharded phase.
struct Cursor<M: Machine, H> {
	stats: Stats,
	levels: Vec<usize>,
	expanded: usize,
	queued: usize,
	level_end: usize,
	deeper: Option<(H, End<M>)>,
	passed: Option<(Bound, usize, End<M>)>,
	due: usize,
	events: Vec<M::Event>,
	spare: Option<M>,
}

/// State and transition handed from the exact-prefix phase to the sharded phase on split.
struct SplitState<M> {
	state: M,
	position: usize,
	print: Fingerprint,
	child: u32,
}

/// Outcome of probing a search phase's visited table.
enum Visit {
	Hit(u32),
	/// Admitted directly into the shallow prefix (no clone, no queue push).
	InPrefix {
		print: Fingerprint,
		child: u32,
	},
	/// Admitted with the concrete state still in `spare`.
	InSpare {
		print: Fingerprint,
		child: u32,
	},
	/// Unadmitted miss (bound or record limit).
	Miss,
	/// Full prefix missed on an admissible state: split and continue sharded.
	Split {
		print: Fingerprint,
		child: u32,
	},
}

/// Phase-specific visited storage and queue for [`Run::explore_phase`].
/// Monomorphizing the single search loop per phase keeps `Prefix` out of the
/// sharded stack frame without duplicating the search engine.
trait Frontier<M: Machine, C: Canonical<M>> {
	fn pop(&mut self, expanded: usize) -> M;
	fn push(&mut self, state: M, spare: &mut Option<M>);
	fn push_front(&mut self, _state: M) {
		unreachable!("only sharded frontier returns unexpanded batch states")
	}
	fn state(&self, child: u32) -> &M;
	fn note_serial_batch(&mut self, _prints: &[Fingerprint], _next_id: u32, _ids: &mut [u32]) -> u32 {
		unreachable!("only sharded frontier batches probes")
	}
	fn wants_batch(&self) -> bool {
		false
	}
	fn batch_scratch(&mut self) -> &mut BatchScratch<M> {
		unreachable!("only sharded frontier owns batch scratch")
	}
	#[expect(clippy::too_many_arguments, reason = "hot-path frontier probe")]
	fn visit(
		&mut self,
		canonical: &C,
		engine: Engine,
		spare: &mut Option<M>,
		admit: Option<u32>,
		index: u32,
		step: Option<u32>,
		depth: usize,
		expanded: usize,
		at: &At,
		restore: impl Fn(u32, u32, &M, &[(u32, u32)]) -> C::Key,
	) -> Visit;
}

struct PrefixFrontier<M, C: Canonical<M>> {
	prefix: Prefix<C::Key, M>,
	queue: VecDeque<M>,
	separate: bool,
}

impl<M: Machine, C: Canonical<M>> PrefixFrontier<M, C> {
	fn new(prefix: Prefix<C::Key, M>, init: &M) -> Self {
		// An identity search reads unexpanded states straight from the shallow
		// prefix, avoiding a second copy until either deep replay begins or
		// the prefix splits.
		let separate = C::REDUCED;
		let mut queue = VecDeque::new();
		if separate {
			queue.push_back(init.clone());
		}
		Self {
			prefix,
			queue,
			separate,
		}
	}

	#[cold]
	#[inline(never)]
	fn split<T: Compact>(mut self, engine: Engine, expanded: usize) -> ShardedFrontier<M, T> {
		let mut queue = BlockQueue::new();
		if self.separate {
			for state in self.queue.drain(..) {
				queue.push_back(state);
			}
		} else {
			queue.reserve_tail(self.prefix.len() - expanded);
		}
		let separate = self.separate;
		let table = self.prefix.split::<T>(engine, |j, key| {
			if !separate && j >= expanded {
				queue.push_back(C::state(key));
			}
		});
		ShardedFrontier {
			table,
			queue,
			batch: BatchScratch::new(),
		}
	}
}

impl<M: Machine, C: Canonical<M>> Frontier<M, C> for PrefixFrontier<M, C> {
	#[inline]
	fn pop(&mut self, expanded: usize) -> M {
		if !self.separate {
			C::state(self.prefix.key(expanded).clone())
		} else {
			self.queue.pop_front().expect("queued state")
		}
	}

	#[inline]
	fn push(&mut self, state: M, spare: &mut Option<M>) {
		if self.separate {
			self.queue.push_back(state);
		} else {
			*spare = Some(state);
		}
	}

	#[inline]
	fn state(&self, child: u32) -> &M {
		C::as_state(self.prefix.key(child as usize))
	}

	#[inline]
	fn visit(
		&mut self,
		canonical: &C,
		engine: Engine,
		spare: &mut Option<M>,
		admit: Option<u32>,
		index: u32,
		step: Option<u32>,
		depth: usize,
		expanded: usize,
		at: &At,
		restore: impl Fn(u32, u32, &M, &[(u32, u32)]) -> C::Key,
	) -> Visit {
		let print;
		let mut moved = false;
		let take_spare = std::mem::needs_drop::<C::Key>() && !self.separate && depth + 1 < SHALLOW;
		let probe = if take_spare && let Some(slot) = canonical.take_state_key(spare) {
			print = engine.digest(slot.as_ref().expect("stepped"));
			moved = true;
			self.prefix.probe_owned(slot, print, engine, admit.is_some())
		} else {
			let next = spare.as_ref().expect("stepped");
			let key = canonical.key(next);
			print = engine.digest(&*key);
			let was_shallow = self.prefix.is_shallow();
			let result = self.prefix.probe(
				key,
				print,
				engine,
				admit.is_some(),
				Some(at),
				|| {
					(
						depth + 1,
						Node {
							parent: index,
							event: step.unwrap_or_else(|| at.overflow("more than 2^32 events")),
						},
						next,
					)
				},
				restore,
			);
			if matches!(result, Probe::New)
				&& std::mem::needs_drop::<C::Key>()
				&& !self.separate
				&& was_shallow
				&& !self.prefix.is_shallow()
			{
				// Deep keys are replayed rather than stored, so move the
				// unexpanded shallow tail into the ordinary queue now.
				self.separate = true;
				let shallow = self.prefix.len() - 1;
				self.queue.reserve((shallow - expanded + 1).next_power_of_two());
				for j in expanded..shallow {
					self.queue.push_back(C::state(self.prefix.key(j).clone()));
				}
			}
			result
		};
		match probe {
			Probe::Hit(to) => Visit::Hit(to),
			Probe::New => {
				let child = admit.expect("admitted new state");
				if moved {
					Visit::InPrefix { print, child }
				} else {
					Visit::InSpare { print, child }
				}
			}
			Probe::Miss => match admit {
				Some(child) => Visit::Split { print, child },
				None => Visit::Miss,
			},
		}
	}
}

/// Target byte size per block in [`BlockQueue`]. Frees drained blocks as the BFS frontier shrinks
/// instead of retaining a power-of-two `VecDeque` at peak width alongside the full visited table.
const QUEUE_BLOCK_BYTES: usize = if cfg!(miri) { 1 << 9 } else { 1 << 16 };

/// A chunked FIFO queue of fixed-size `Vec` blocks.
///
/// The front block is stored reversed so `pop_front` is `Vec::pop` and `push_front` is `Vec::push`.
struct BlockQueue<M> {
	front: Vec<M>,
	middle: VecDeque<Vec<M>>,
	tail: Vec<M>,
	/// One recycled block so steady-state turnover allocates nothing while shrinking releases blocks.
	spare: Option<Vec<M>>,
}

impl<M> BlockQueue<M> {
	const CAP: usize = {
		let size = if size_of::<M>() == 0 { 1 } else { size_of::<M>() };
		let count = QUEUE_BLOCK_BYTES / size;
		if count < 16 { 16 } else { count }
	};

	fn new() -> Self {
		Self {
			front: Vec::new(),
			middle: VecDeque::new(),
			tail: Vec::new(),
			spare: None,
		}
	}

	fn reserve_tail(&mut self, expected: usize) {
		let cap = expected.min(Self::CAP);
		if cap > self.tail.capacity() {
			self.tail.reserve_exact(cap - self.tail.len());
		}
	}

	#[inline]
	fn push_back(&mut self, value: M) {
		if self.tail.len() == Self::CAP {
			self.flush_tail();
		}
		self.tail.push(value);
	}

	#[cold]
	#[inline(never)]
	fn flush_tail(&mut self) {
		let next = self.spare.take().unwrap_or_else(|| Vec::with_capacity(Self::CAP));
		let full = std::mem::replace(&mut self.tail, next);
		self.middle.push_back(full);
	}

	#[inline]
	fn pop_front(&mut self) -> Option<M> {
		if let Some(value) = self.front.pop() {
			return Some(value);
		}
		self.refill()
	}

	#[inline]
	fn push_front(&mut self, value: M) {
		self.front.push(value);
	}

	#[cold]
	#[inline(never)]
	fn refill(&mut self) -> Option<M> {
		if self.front.capacity() >= Self::CAP && self.spare.is_none() {
			self.spare = Some(std::mem::take(&mut self.front));
		} else {
			self.front = Vec::new();
		}
		if let Some(mut block) = self.middle.pop_front() {
			block.reverse();
			self.front = block;
			return self.front.pop();
		}
		if !self.tail.is_empty() {
			std::mem::swap(&mut self.front, &mut self.tail);
			self.front.reverse();
			return self.front.pop();
		}
		None
	}
}

struct BatchState<M> {
	index: u32,
	state: M,
	cand_end: u16,
	tail_generated: u32,
	tail_refused: u32,
	quiet: bool,
}

struct BatchCand<M: Machine> {
	event_pos: u32,
	delta_generated: u32,
	delta_refused: u32,
	next: M,
	event: Option<M::Event>,
}

struct BatchScratch<M: Machine> {
	states: Vec<BatchState<M>>,
	cands: Vec<BatchCand<M>>,
	prints: Vec<Fingerprint>,
}

impl<M: Machine> BatchScratch<M> {
	fn new() -> Self {
		Self {
			states: Vec::new(),
			cands: Vec::new(),
			prints: Vec::new(),
		}
	}

	fn clear(&mut self) {
		self.states.clear();
		self.cands.clear();
		self.prints.clear();
	}
}

struct ShardedFrontier<M: Machine, T> {
	table: T,
	queue: BlockQueue<M>,
	batch: BatchScratch<M>,
}

impl<M: Machine, C: Canonical<M>, T: Compact> Frontier<M, C> for ShardedFrontier<M, T> {
	#[inline]
	fn pop(&mut self, _: usize) -> M {
		self.queue.pop_front().expect("queued state")
	}

	#[inline]
	fn push(&mut self, state: M, _: &mut Option<M>) {
		self.queue.push_back(state);
	}

	#[inline]
	fn push_front(&mut self, state: M) {
		self.queue.push_front(state);
	}

	#[inline]
	fn state(&self, _: u32) -> &M {
		unreachable!("sharded frontier never stores states in prefix")
	}

	#[inline]
	fn note_serial_batch(&mut self, prints: &[Fingerprint], next_id: u32, ids: &mut [u32]) -> u32 {
		self.table.note_serial_batch(prints, next_id, ids)
	}

	#[inline]
	fn wants_batch(&self) -> bool {
		self.table.wants_batch()
	}

	#[inline]
	fn batch_scratch(&mut self) -> &mut BatchScratch<M> {
		&mut self.batch
	}

	#[inline]
	fn visit(
		&mut self,
		canonical: &C,
		engine: Engine,
		spare: &mut Option<M>,
		admit: Option<u32>,
		_: u32,
		_: Option<u32>,
		_: usize,
		_: usize,
		_: &At,
		_: impl Fn(u32, u32, &M, &[(u32, u32)]) -> C::Key,
	) -> Visit {
		let next = spare.as_ref().expect("stepped");
		let print = fingerprint(canonical, engine, next);
		match admit {
			Some(child) => match self.table.insert(print, child) {
				Ok(()) => Visit::InSpare { print, child },
				Err(to) => Visit::Hit(to),
			},
			None => match self.table.find(print) {
				Some(to) => Visit::Hit(to),
				None => Visit::Miss,
			},
		}
	}
}

/// A level about to be expanded, every state above it checked without a verdict.
pub(crate) struct Level<K, M> {
	/// Its states, whose indices run up to the count of those distinct.
	pub(crate) prefix: Prefix<K, M>,
	pub(crate) print: Fingerprint,
	/// The counts so far, its states among the distinct.
	pub(crate) stats: Stats,
	/// The states admitted at each depth, through this one.
	pub(crate) levels: Vec<usize>,
}

/// How a search ended, at the state its trace ends at.
pub(crate) enum Search<M: Machine, H> {
	/// Every reachable state visited.
	Done(Stats),
	/// A rule broken or a goal met, as the [`Mode`] says, with what the search covered until then.
	Hit(H, Stats, End<M>),
	/// A bound passed, with the states admitted at each depth.
	Exceeded(Bound, Stats, Vec<usize>, End<M>),
}

impl<M: Machine, H: PartialEq> Search<M, H> {
	/// Whether a second search ended as this one did; the last event, which need not be
	/// `Eq`, is not compared.
	pub(crate) fn same(&self, other: &Self) -> bool {
		match (self, other) {
			(Self::Hit(hit, stats, end), Self::Hit(other_hit, other_stats, other_end)) => {
				hit == other_hit && stats == other_stats && end.same(other_end)
			}
			(
				Self::Exceeded(bound, stats, levels, end),
				Self::Exceeded(other_bound, other_stats, other_levels, other_end),
			) => bound == other_bound && stats == other_stats && levels == other_levels && end.same(other_end),
			_ => false,
		}
	}
}

/// Where a trace ends: visited state `index`, which is `state`, then a step by `last` if any.
pub(crate) struct End<M: Machine> {
	pub(crate) index: u32,
	pub(crate) state: M,
	pub(crate) last: Option<M::Event>,
}

impl<M: Machine> End<M> {
	pub(crate) fn same(&self, other: &Self) -> bool {
		self.index == other.index && self.state == other.state && self.last.is_some() == other.last.is_some()
	}
}

/// A visited state's way in: its parent's index, and the position in the parent's
/// [`events`](Machine::events) of the event from there, so it holds no event.
#[derive(Clone, Copy)]
pub(crate) struct Node {
	pub(crate) parent: u32,
	pub(crate) event: u32,
}

/// What a search keeps of each visited state's way in.
pub(crate) trait Tree {
	/// The next state visited was reached from state `parent` by its `event`th event.
	fn add(&mut self, parent: u32, event: u32);

	/// Panic again with `payload`, which the model panicked with evaluating `at`, naming the
	/// events to there if kept.
	fn blame<M: Machine>(&self, init: &M, at: &At, names: Names<'_>, payload: panic::Payload) -> !;
}

/// Nothing, for a search that builds no trace unless it stops.
impl Tree for () {
	fn add(&mut self, _: u32, _: u32) {}

	fn blame<M: Machine>(&self, _: &M, _: &At, _: Names<'_>, payload: panic::Payload) -> ! {
		std::panic::resume_unwind(payload)
	}
}

/// Each state's [`Node`], indexed in visiting order; the initial state is its own parent.
impl Tree for Vec<Node> {
	fn add(&mut self, parent: u32, event: u32) {
		self.push(Node { parent, event });
	}

	fn blame<M: Machine>(&self, init: &M, at: &At, names: Names<'_>, payload: panic::Payload) -> ! {
		if at.depth.get().is_none() {
			std::panic::resume_unwind(payload);
		}
		// Replaying steps the model already took; one that now panics is not deterministic, so
		// only the first panic is resumed.
		let replayed = std::panic::catch_unwind(AssertUnwindSafe(|| {
			let (events, state) = path(init, self, at.index.get());
			let event = at.event.get().map(|position| {
				let mut offered = Vec::new();
				state.events(&mut offered);
				offered.swap_remove(position as usize)
			});
			let event = event.as_ref().map(|event| event as &dyn fmt::Debug);
			panic::context(at.what.get().describe(names), &events, event)
		}));
		match replayed {
			Ok(context) => panic::repanic(payload, context),
			Err(_) => std::panic::resume_unwind(payload),
		}
	}
}

/// What a search keeps of the states it visits beyond each one's way in, telling them apart
/// by the [`fingerprint`] of each.
pub(crate) trait Record<M: Machine> {
	/// What keeps the fingerprints after the prefix.
	type Table: Compact;

	/// How many states it holds, or `None` if as many as a `u32` indexes.
	const LIMIT: Option<u32> = None;
	/// What a search panics with on reaching a new state past the limit.
	const OVERFLOW: &'static str = "more than 2^32 states";
	/// Whether [`step`](Record::step) records non-stutter edges and therefore needs each event
	/// retained across a sharded lookup batch.
	const RECORDS_STEPS: bool = true;

	/// Record each discovery once, in index order.
	fn visit(&mut self, _print: Fingerprint, _index: u32, _at: &At) {}

	/// The next state in index order is about to be expanded, noting in `at` each property asked
	/// of it.
	fn expand(&mut self, state: &M, at: &At);

	/// Whether a step of the state being expanded, `state`, into the visited `next`, known by
	/// `to`, leads back to an equal state, so that it goes unrecorded; as does every step where
	/// nothing reads them.
	fn stutters(&self, _state: &M, _next: &M, _to: &u32) -> bool {
		true
	}

	/// A step of the state being expanded, `state`, by `event` into the visited `next`, known
	/// by `to`, that is no [stutter](Record::stutters), noting in `at` whether fairness or which
	/// property is asked of it.
	fn step(&mut self, state: &M, event: &M::Event, next: &M, to: u32, at: &At);
}

impl<M: Machine> Record<M> for () {
	type Table = Visited;
	const RECORDS_STEPS: bool = false;

	fn expand(&mut self, _: &M, _: &At) {}

	fn step(&mut self, _: &M, _: &M::Event, _: &M, _: u32, _: &At) {}
}

/// What a search is evaluating: `what` of state `index`, or of its step by its `event`th event.
/// Each is set apart, since a search sets them on every step.
pub(crate) struct At {
	/// The level being expanded, even when checking a child a step deeper.
	/// Progress callbacks and index limits have no model path to replay.
	depth: Cell<Option<usize>>,
	pub(crate) what: Cell<What>,
	pub(crate) index: Cell<u32>,
	pub(crate) event: Cell<Option<u32>>,
}

impl At {
	fn new() -> Self {
		Self {
			depth: Cell::new(Some(0)),
			what: Cell::new(What::Invariant),
			index: Cell::new(0),
			event: Cell::new(None),
		}
	}

	#[cold]
	pub(crate) fn overflow(&self, message: &'static str) -> ! {
		self.depth.set(None);
		panic!("{message}")
	}

	pub(crate) fn state(&self, index: u32, event: Option<u32>) {
		self.index.set(index);
		self.event.set(event);
	}

	pub(crate) fn save(&self) -> (What, u32, Option<u32>) {
		(self.what.get(), self.index.get(), self.event.get())
	}

	pub(crate) fn restore(&self, (what, index, event): (What, u32, Option<u32>)) {
		self.what.set(what);
		self.index.set(index);
		self.event.set(event);
	}

	pub(crate) fn clear_depth(&self) {
		self.depth.set(None);
	}
}

/// Resolve registration indices only when explaining a panic. These lookups stay on the
/// searching thread even when workers share the search.
#[derive(Clone, Copy)]
pub(crate) struct Names<'a> {
	pub(crate) goal: &'a dyn Fn(usize) -> &'a str,
	pub(crate) property: &'a dyn Fn(usize) -> &'a str,
}

impl Names<'_> {
	pub(crate) const NONE: Self = Self {
		goal: &|_| unreachable!("no registered goals"),
		property: &|_| unreachable!("no properties"),
	};
}

/// The model's code a search runs.
#[derive(Clone, Copy)]
pub(crate) enum What {
	Invariant,
	/// The state's own `Hash` or `Eq`.
	Matching,
	Canonical,
	Quotient,
	/// The property at this index.
	Property(usize),
	Events,
	Step,
	Transition,
	Fairness,
	/// The goal at this index, or else the one a `find*` seeks.
	Goal(Option<usize>),
	Quiet,
}

impl What {
	/// What a search keyed by `C` evaluates to match a state.
	pub(crate) fn keying<M, C: Canonical<M>>() -> Self {
		match (C::REDUCED, C::BISIMILAR) {
			(true, true) => Self::Quotient,
			(true, false) => Self::Canonical,
			(false, _) => Self::Matching,
		}
	}

	fn describe(self, names: Names<'_>) -> String {
		match self {
			Self::Invariant => "`invariant`",
			Self::Matching => panic::MATCHING,
			Self::Canonical => "the canonical key",
			Self::Quotient => "the quotient key",
			Self::Property(i) => return format!("property {:?}", (names.property)(i)),
			Self::Events => "`events`",
			Self::Step => "`step`",
			Self::Transition => "`transition`",
			Self::Fairness => "`fairness`",
			Self::Goal(Some(i)) => return format!("goal {:?}", (names.goal)(i)),
			Self::Goal(None) => "a goal",
			Self::Quiet => "`quiet`",
		}
		.to_owned()
	}
}

impl<M: Machine, C: Canonical<M>, D: Mode> Run<'_, M, C, D> {
	/// Recover a deep key from the original sequence of event positions, updating `at`
	/// so any panic in `events`, `step`, or keying blames the replayed step.
	#[cold]
	#[inline(never)]
	pub(crate) fn restore(
		self,
		target: u32,
		checkpoint_index: u32,
		checkpoint: &M,
		steps: &[(u32, u32)],
		at: Option<&At>,
	) -> C::Key {
		let saved = at.map(At::save);
		if let Some(at) = at {
			at.state(checkpoint_index, None);
			at.what.set(What::Matching);
		}
		let mut state = checkpoint.clone();
		let mut spare = None;
		let mut offered = Vec::new();
		for &(parent, position) in steps.iter().rev() {
			if let Some(at) = at {
				at.state(parent, None);
				at.what.set(What::Events);
			}
			offered.clear();
			state.events(&mut offered);
			let Some(event) = offered.get(position as usize) else {
				if let Some(at) = at {
					at.clear_depth();
				}
				panic!("fewer events on prefix replay: `events` is not deterministic");
			};
			if let Some(at) = at {
				at.state(parent, Some(position));
				at.what.set(What::Step);
			}
			if step::advance(&mut state, event, &mut spare, None).is_err() {
				if let Some(at) = at {
					at.clear_depth();
				}
				panic!("a recorded step did not replay on prefix replay: `events` or `step` is not deterministic");
			}
		}
		if let Some(at) = at {
			at.state(target, None);
			at.what.set(What::keying::<M, C>());
		}
		let key = self.canonical.key(&state).into_owned();
		if let (Some(at), Some(saved)) = (at, saved) {
			at.restore(saved);
		}
		key
	}

	/// Visit every reachable state until the [`Mode`] stops the search, matching states by
	/// their canonical keys, and keeping each state's way in in `tree`. `goal` is given each state
	/// or step offered, the events to there, the index of the state it is in or leaves, and where to
	/// note the named goal it asks; `None` spares offering any. `progress` is told how far it is, and may stop it.
	///
	/// If the model panics, panic again naming the events to where it did, if `tree` keeps them.
	pub(crate) fn search(
		self,
		goal: Option<impl FnMut(&Offer<'_, M>, usize, u32, Option<&At>) -> bool>,
		names: Names<'_>,
		record: &mut impl Record<M>,
		tree: &mut impl Tree,
		progress: &mut Hook<'_>,
	) -> Search<M, D::Hit> {
		self.blame(tree, names, |tree, at| self.explore(goal, record, tree, at, progress))
	}

	/// Run `search`, which records in an [`At`] what it evaluates, naming the events to there if
	/// it panics and `tree` keeps them.
	pub(crate) fn blame<T, W: Tree>(self, tree: &mut W, names: Names<'_>, search: impl FnOnce(&mut W, &At) -> T) -> T {
		let at = At::new();
		// The search is abandoned once the model panics, so nothing half-updated is observed.
		match std::panic::catch_unwind(AssertUnwindSafe(|| search(tree, &at))) {
			Ok(result) => result,
			Err(payload) => tree.blame(self.init, &at, names, payload),
		}
	}

	/// Visit the initial state, or `Err` of the verdict if it needs no expanding.
	pub(crate) fn start(self, tree: &mut impl Tree, at: &At) -> Result<Level<C::Key, M>, Search<M, D::Hit>> {
		let Self { init, bounds, .. } = self;
		let root = || End {
			index: 0,
			state: init.clone(),
			last: None,
		};
		// The initial state is past this bound, so none of its rules or goals are checked.
		if let Some(bound) = bounds.full(0) {
			let empty = Stats {
				distinct: 0,
				queue: 0,
				..Stats::START
			};
			return Err(Search::Exceeded(bound, empty, vec![0], root()));
		}
		if let Some(hit) = self.mode.rule(ViolationKind::Invariant, || init.invariant()) {
			return Err(Search::Hit(hit, Stats::START, root()));
		}
		at.what.set(What::keying::<M, C>());
		let engine = Engine::detect();
		let key = self.canonical.key(init);
		let print = engine.digest(&*key);
		let mut prefix = Prefix::new();
		assert!(matches!(
			prefix.probe(
				key,
				print,
				engine,
				true,
				Some(at),
				|| (0, Node { parent: 0, event: 0 }, init),
				|_, _, _, _| unreachable!("empty prefix")
			),
			Probe::New
		));
		tree.add(0, 0);
		Ok(Level {
			prefix,
			print,
			stats: Stats::START,
			levels: vec![1],
		})
	}

	/// Search from the initial state, recording in `at` what it evaluates.
	fn explore<R: Record<M>>(
		self,
		mut goal: Option<impl FnMut(&Offer<'_, M>, usize, u32, Option<&At>) -> bool>,
		record: &mut R,
		tree: &mut impl Tree,
		at: &At,
		progress: &mut Hook<'_>,
	) -> Search<M, D::Hit> {
		let level = match self.start(tree, at) {
			Ok(level) => level,
			Err(search) => return search,
		};
		let engine = Engine::detect();
		record.visit(level.print, 0, at);
		let Level {
			prefix,
			print: _,
			stats,
			levels,
		} = level;
		let mut prefix_frontier = PrefixFrontier::<M, C>::new(prefix, self.init);
		let mut cursor = Cursor {
			level_end: stats.distinct,
			stats,
			levels,
			expanded: 0,
			queued: 1,
			deeper: None,
			passed: None,
			due: match self.bounds.replay {
				Some(ReplayLimit::Stopped(index)) => index as usize,
				_ => progress.now(0),
			},
			events: Vec::new(),
			spare: None,
		};
		let split = match self.explore_phase::<R, _, false>(
			&mut prefix_frontier,
			&mut cursor,
			None,
			&mut goal,
			record,
			tree,
			at,
			progress,
		) {
			Ok(search) => return search,
			Err(split) => split,
		};
		let mut sharded = prefix_frontier.split::<R::Table>(engine, cursor.expanded);
		assert!(
			sharded.table.insert(split.print, split.child).is_ok(),
			"Hash changed during split"
		);
		match self.explore_phase::<R, _, true>(
			&mut sharded,
			&mut cursor,
			Some(split),
			&mut goal,
			record,
			tree,
			at,
			progress,
		) {
			Ok(search) => search,
			Err(_) => unreachable!("sharded phase never splits"),
		}
	}

	/// Run the serial breadth-first loop against one [`Frontier`].
	/// Monomorphized separately for [`PrefixFrontier`] and [`ShardedFrontier`] so the sharded
	/// phase has no `Prefix` state, branches, or register spills on its stack frame.
	#[expect(clippy::too_many_arguments, reason = "monomorphized serial search phase")]
	#[inline(never)]
	fn explore_phase<R: Record<M>, F: Frontier<M, C>, const RESUME: bool>(
		self,
		frontier: &mut F,
		cursor: &mut Cursor<M, D::Hit>,
		resuming: Option<SplitState<M>>,
		goal: &mut Option<impl FnMut(&Offer<'_, M>, usize, u32, Option<&At>) -> bool>,
		record: &mut R,
		tree: &mut impl Tree,
		at: &At,
		progress: &mut Hook<'_>,
	) -> Result<Search<M, D::Hit>, SplitState<M>> {
		let Self {
			bounds,
			canonical,
			mode,
			..
		} = self;
		let mark = |what| at.what.set(what);
		let has_goal = goal.is_some();
		// Whether a check offers each step once its next state is known to keep the invariant.
		let observed = has_goal && mode.found().is_none();
		let mut ask = |offer: &Offer<'_, M>, depth, index| match goal {
			Some(goal) => {
				mark(What::Goal(None));
				goal(offer, depth, index, Some(at))
			}
			None => false,
		};
		let keying = What::keying::<M, C>();
		let engine = Engine::detect();
		let Cursor {
			stats,
			levels,
			expanded,
			queued,
			level_end,
			deeper,
			passed,
			due,
			events,
			spare,
		} = cursor;

		// When resuming right after a prefix split, finish admitting the split-triggering
		// state and then continue from the next event of that same state.
		let mut resume = if RESUME
			&& let Some(SplitState {
				state,
				position: split_pos,
				print: split_print,
				child: split_child,
			}) = resuming
		{
			let split_index = (*expanded - 1) as u32;
			let event = &events[split_pos];
			let step = u32::try_from(split_pos).ok();
			record.visit(split_print, split_child, at);
			let next = spare.take().expect("stepped");
			let Ok(pos32) = u32::try_from(split_pos) else {
				at.overflow("more than 2^32 events");
			};
			tree.add(split_index, pos32);
			stats.distinct += 1;
			at.state(split_child, None);
			mark(What::Invariant);
			if let Some(hit) = mode.rule(ViolationKind::Invariant, || next.invariant()) {
				*deeper = Some((
					hit,
					End {
						index: split_child,
						state: next,
						last: None,
					},
				));
			} else {
				at.state(split_index, step);
				mark(What::Matching);
				if !record.stutters(&state, &next, &split_child) {
					record.step(&state, event, &next, split_child, at);
				}
				if observed {
					ask(&Offer::step(&state, event, &next), stats.depth + 1, split_index);
				}
				*queued += 1;
				frontier.push(next, spare);
			}
			Some((split_index, state, split_pos + 1))
		} else {
			None
		};

		let mut skip_batch = 0usize;

		loop {
			if RESUME
				&& !std::mem::needs_drop::<M>()
				&& frontier.wants_batch()
				&& resume.is_none()
				&& skip_batch == 0
				&& deeper.is_none()
				&& passed.is_none()
				&& !has_goal
				&& bounds.replay.is_none()
				&& bounds.deepest(stats.depth).is_none()
				&& *expanded < *level_end
				&& *expanded < *due
				&& stats.distinct + SERIAL_BATCH < u32::MAX as usize
				&& bounds.states.is_none_or(|n| stats.distinct + SERIAL_BATCH < n)
				&& R::LIMIT.is_none_or(|l| stats.distinct + SERIAL_BATCH < l as usize)
			{
				match self.sharded_batch(
					frontier,
					stats,
					expanded,
					queued,
					*level_end,
					*due,
					deeper,
					events,
					spare,
					record,
					tree,
					at,
					engine,
					&mut resume,
					&mut skip_batch,
				) {
					Some(search) => return Ok(search),
					None => continue,
				}
			}
			skip_batch = skip_batch.saturating_sub(1);
			let (index, state, start, mut quiet) = if RESUME && let Some((index, state, start)) = resume.take() {
				(index, state, start, false)
			} else {
				if *expanded >= *queued {
					break;
				}
				// Admitting a state checked that its index fits.
				let index = *expanded as u32;
				if *expanded == *level_end {
					if let Some((hit, end)) = deeper.take() {
						return Ok(Search::Hit(hit, *stats, end));
					}
					if bounds.replay == Some(ReplayLimit::Verdict(stats.depth)) {
						// A second search that would go deeper than the first went another way.
						return Ok(Search::Done(*stats));
					}
					stats.depth += 1;
					at.depth.set(Some(stats.depth));
					levels.push(stats.distinct - *level_end);
					*level_end = stats.distinct;
					*due = progress.now(*expanded).min(*due);
				}
				at.state(index, None);
				mark(keying);
				let state = frontier.pop(*expanded);
				if *expanded == *due {
					at.depth.set(None);
					let stops = bounds.replay.is_some() || progress.explore(*stats, levels);
					at.depth.set(Some(stats.depth));
					// A rule already broken is reported once the level is done, as if never told to stop.
					if stops && deeper.is_none() {
						// Cloned, as moving it would cost every state a check of whether it was.
						let end = Offer::State {
							state: &state,
							quiet: false,
						}
						.end(index);
						// In place of any bound passed in this level, as less is now known.
						*passed = Some((Bound::Stopped, stats.depth, end));
						break;
					}
					*due = progress.due(*expanded, POLL);
				}
				*expanded += 1;
				record.expand(&state, at);
				mark(What::Events);
				events.clear();
				state.events(events);
				(index, state, 0, true)
			};
			if !RESUME || deeper.is_none() || quiet {
				for (offset, event) in events[start..].iter().enumerate() {
					let position = start + offset;
					// Positions past 2^32 are reported once admitted, so none is marked.
					let step = u32::try_from(position).ok();
					at.state(index, step);
					mark(What::Step);
					let Some(taken) = Taken::counted(&state, event, spare, stats) else {
						continue;
					};
					quiet = false;
					if deeper.is_some() {
						// Only whether `state` is quiet is still open, and this step answered it.
						break;
					}
					let after = taken.next.unwrap_or(&state);
					if passed.as_ref().is_none_or(|(_, depth, _)| *depth == stats.depth) {
						mark(What::Transition);
						if let Some(hit) = mode.rule(taken.kind(), || taken.check(&state, event)) {
							*deeper = Some((hit, Offer::step(&state, event, after).end(index)));
							break;
						}
						// A check asks below instead, once `next` is known to keep the invariant.
						if let Some(hit) = mode.found() {
							let offer = Offer::step(&state, event, after);
							if ask(&offer, stats.depth + 1, index) {
								return Ok(Search::Hit(hit, *stats, offer.end(index)));
							}
						}
					}
					if passed.is_some() {
						// Admitting nothing more, so whether the next state is new does not matter.
						continue;
					}
					if taken.next.is_none() {
						// Still in `state`, which is visited, and a stutter, which `record` ignores.
						if observed {
							ask(&Offer::step(&state, event, after), stats.depth + 1, index);
						}
						continue;
					}
					// `None` once `record` is full, so only a new state past its limit stops the search.
					let child = u32::try_from(stats.distinct)
						.ok()
						.filter(|&child| R::LIMIT.is_none_or(|limit| child < limit));
					mark(keying);
					let bound = bounds.passed(stats.distinct, stats.depth);
					let admit = child.filter(|_| bound.is_none());
					let (print, child, in_prefix) = match frontier.visit(
						canonical,
						engine,
						spare,
						admit,
						index,
						step,
						stats.depth,
						*expanded,
						at,
						|target, cp_index, start, steps| self.restore(target, cp_index, start, steps, Some(at)),
					) {
						Visit::Hit(to) => {
							let next = spare.as_ref().expect("stepped");
							mark(What::Matching);
							if !record.stutters(&state, next, &to) {
								record.step(&state, event, next, to, at);
							}
							if observed {
								ask(&Offer::step(&state, event, next), stats.depth + 1, index);
							}
							continue;
						}
						Visit::InPrefix { print, child } => (print, child, true),
						Visit::InSpare { print, child } => (print, child, false),
						Visit::Miss => {
							if let Some(bound) = bound {
								let next = spare.as_ref().expect("stepped");
								let offer = Offer::step(&state, event, next);
								*passed = Some((bound, stats.depth, offer.end(index)));
								continue;
							}
							at.overflow(R::OVERFLOW);
						}
						Visit::Split { print, child } => {
							return Err(SplitState {
								state,
								position,
								print,
								child,
							});
						}
					};
					record.visit(print, child, at);
					let Ok(position) = u32::try_from(position) else {
						at.overflow("more than 2^32 events");
					};
					tree.add(index, position);
					stats.distinct += 1;
					at.state(child, None);
					mark(What::Invariant);
					let owned = (!in_prefix).then(|| spare.take().expect("stepped"));
					let next = owned.as_ref().unwrap_or_else(|| frontier.state(child));
					if let Some(hit) = mode.rule(ViolationKind::Invariant, || next.invariant()) {
						let end = End {
							index: child,
							state: owned.unwrap_or_else(|| frontier.state(child).clone()),
							last: None,
						};
						*deeper = Some((hit, end));
						break;
					}
					// Recorded once the invariant holds, so a property's step predicate never sees a
					// state that breaks it.
					at.state(index, step);
					mark(What::Matching);
					if !record.stutters(&state, next, &child) {
						record.step(&state, event, next, child, at);
					}
					if observed {
						ask(&Offer::step(&state, event, next), stats.depth + 1, index);
					}
					*queued += 1;
					if let Some(next) = owned {
						frontier.push(next, spare);
					}
				}
			}
			stats.queue = stats.queue.max(*queued - *expanded);
			stats.quiet += usize::from(quiet);
			at.state(index, None);
			let offer = Offer::State { state: &state, quiet };
			if ask(&offer, stats.depth, index)
				&& let Some(hit) = mode.found()
			{
				return Ok(Search::Hit(hit, *stats, offer.end(index)));
			}
			mark(What::Quiet);
			if quiet && let Some(hit) = mode.rule(ViolationKind::Quiet, || state.quiet()) {
				return Ok(Search::Hit(hit, *stats, offer.end(index)));
			}
		}
		if let Some((hit, end)) = deeper.take() {
			return Ok(Search::Hit(hit, *stats, end));
		}
		Ok(match passed.take() {
			Some((bound, _, end)) => Search::Exceeded(bound, *stats, std::mem::take(levels), end),
			None => Search::Done(*stats),
		})
	}

	/// Expand a batch of states from the current sharded BFS level so up to [`SERIAL_BATCH`]
	/// primary visited-table cache lines load concurrently in hardware Line Fill Buffers while
	/// preserving exact serial admission order, verdict priority, counts, and panic blame.
	#[expect(clippy::too_many_arguments, reason = "batched sharded BFS step")]
	#[inline]
	fn sharded_batch<R: Record<M>, F: Frontier<M, C>>(
		self,
		frontier: &mut F,
		stats: &mut Stats,
		expanded: &mut usize,
		queued: &mut usize,
		level_end: usize,
		due: usize,
		deeper: &mut Option<(D::Hit, End<M>)>,
		events: &mut Vec<M::Event>,
		spare: &mut Option<M>,
		record: &mut R,
		tree: &mut impl Tree,
		at: &At,
		engine: Engine,
		resume: &mut Option<(u32, M, usize)>,
		skip_batch: &mut usize,
	) -> Option<Search<M, D::Hit>> {
		let Self { canonical, mode, .. } = self;
		let mut batch = std::mem::replace(frontier.batch_scratch(), BatchScratch::new());
		batch.clear();

		// Cap states popped per batch so wide stutter-only levels stay O(SERIAL_BATCH)
		// in memory and preserve BlockQueue's bounded-block reclamation.
		let max_states = (level_end.min(due) - *expanded).min(SERIAL_BATCH * 2);
		let mut next_index = *expanded as u32;
		let mut transition_hit: Option<(D::Hit, End<M>)> = None;
		let mut resume_at: Option<usize> = None;
		let mut current: Option<M> = None;

		// Phase 1: generate up to `SERIAL_BATCH` moving candidate transitions without mutating
		// `visited`, `record`, `tree`, or `stats`. A single `catch_unwind` wraps the entire batch
		// so the hot loop pays zero per-step unwind overhead; on any panic we restore every popped
		// state to the front of the queue and replay those states unbatched for exact verdict
		// priority and `At` blame.
		let phase1 = std::panic::catch_unwind(AssertUnwindSafe(|| {
			let mut stopped = false;
			for s_off in 0..max_states {
				if batch.cands.len() >= SERIAL_BATCH || stopped {
					break;
				}
				let state = frontier.pop(*expanded + s_off);
				let index = next_index;
				next_index += 1;
				current = Some(state);
				let state_ref = current.as_ref().expect("current state");
				let cand_start = batch.cands.len();
				let mut quiet = true;
				let mut delta_gen = 0u32;
				let mut delta_ref = 0u32;

				events.clear();
				state_ref.events(events);

				let total_events = events.len();
				for (position, event_ref) in events.iter().enumerate() {
					let Ok(event_pos) = u32::try_from(position) else {
						resume_at = Some(position);
						stopped = true;
						break;
					};
					let mut local_stats = Stats::START;
					local_stats.generated = 0;
					local_stats.refused = 0;

					let Some(taken) = Taken::counted(state_ref, event_ref, spare, &mut local_stats) else {
						delta_ref += local_stats.refused as u32;
						continue;
					};
					delta_gen += local_stats.generated as u32;
					delta_ref += local_stats.refused as u32;
					quiet = false;

					let after = taken.next.unwrap_or(state_ref);
					if let Some(hit) = mode.rule(taken.kind(), || taken.check(state_ref, event_ref)) {
						transition_hit = Some((hit, Offer::step(state_ref, event_ref, after).end(index)));
						stopped = true;
						break;
					}
					let Some(next) = taken.next else {
						continue;
					};
					let print = fingerprint(canonical, engine, next);
					let next = spare.take().expect("stepped");
					batch.prints.push(print);
					batch.cands.push(BatchCand {
						event_pos,
						delta_generated: delta_gen,
						delta_refused: delta_ref,
						next,
						event: None,
					});
					delta_gen = 0;
					delta_ref = 0;
					if batch.cands.len() == SERIAL_BATCH {
						if position + 1 < total_events {
							resume_at = Some(position + 1);
						}
						stopped = true;
						break;
					}
				}

				if R::RECORDS_STEPS {
					let cand_end = batch.cands.len();
					if cand_end > cand_start {
						let mut drained = events.drain(..).enumerate();
						for cand in &mut batch.cands[cand_start..cand_end] {
							let target = cand.event_pos as usize;
							for (pos, ev) in drained.by_ref() {
								if pos == target {
									cand.event = Some(ev);
									break;
								}
							}
						}
					}
				}

				let cand_end = batch.cands.len() as u16;
				batch.states.push(BatchState {
					index,
					state: current.take().expect("current state"),
					cand_end,
					tail_generated: delta_gen,
					tail_refused: delta_ref,
					quiet,
				});
				if quiet {
					// Never speculate past a quiet state whose `quiet()` rule may stop the search.
					stopped = true;
				}
			}
		}));

		if phase1.is_err() {
			let mut popped = batch.states.len();
			if let Some(state) = current.take() {
				frontier.push_front(state);
				popped += 1;
			}
			for bs in batch.states.drain(..).rev() {
				frontier.push_front(bs.state);
			}
			batch.cands.clear();
			batch.prints.clear();
			*skip_batch = popped.max(1);
			*frontier.batch_scratch() = batch;
			return None;
		}

		// Phase 1.5: touch all primary 64-byte visited buckets concurrently and insert new entries
		// in one pass. Safe even if Phase 2 breaks early on a violation or panic because `visited`
		// is never probed again once `deeper.is_some()`, a quiet violation returns, or search unwinds.
		let mut batch_ids = [0u32; SERIAL_BATCH];
		let new_mask = if !batch.prints.is_empty() {
			frontier.note_serial_batch(
				&batch.prints,
				stats.distinct as u32,
				&mut batch_ids[..batch.prints.len()],
			)
		} else {
			0
		};

		// Phase 2: commit candidates and states in exact serial BFS order.
		let mut result: Option<Search<M, D::Hit>> = None;
		{
			let BatchScratch { states, cands, prints } = &mut batch;
			let total_states = states.len();
			let mut cands_iter = cands.drain(..);
			let mut c_idx = 0usize;
			let mut states_iter = states.drain(..).enumerate();
			while let Some((s_idx, bs)) = states_iter.next() {
				let is_last = s_idx + 1 == total_states;
				*expanded += 1;
				at.state(bs.index, None);
				record.expand(&bs.state, at);

				let mut broke = false;
				while c_idx < bs.cand_end as usize {
					let cand = cands_iter.next().expect("batch candidate");
					let print = prints[c_idx];
					let is_new = (new_mask >> c_idx) & 1 != 0;
					let to = batch_ids[c_idx];
					c_idx += 1;

					stats.generated += cand.delta_generated as usize;
					stats.refused += cand.delta_refused as usize;
					at.state(bs.index, Some(cand.event_pos));

					if !is_new {
						at.what.set(What::Matching);
						if R::RECORDS_STEPS && !record.stutters(&bs.state, &cand.next, &to) {
							record.step(&bs.state, cand.event.as_ref().expect("event"), &cand.next, to, at);
						}
						continue;
					}

					let child = stats.distinct as u32;
					record.visit(print, child, at);
					tree.add(bs.index, cand.event_pos);
					stats.distinct += 1;
					at.state(child, None);
					at.what.set(What::Invariant);
					if let Some(hit) = mode.rule(ViolationKind::Invariant, || cand.next.invariant()) {
						*deeper = Some((
							hit,
							End {
								index: child,
								state: cand.next,
								last: None,
							},
						));
						broke = true;
						break;
					}
					at.state(bs.index, Some(cand.event_pos));
					at.what.set(What::Matching);
					if R::RECORDS_STEPS && !record.stutters(&bs.state, &cand.next, &child) {
						record.step(&bs.state, cand.event.as_ref().expect("event"), &cand.next, child, at);
					}
					*queued += 1;
					frontier.push(cand.next, spare);
				}

				if broke {
					stats.queue = stats.queue.max(*queued - *expanded);
					for (_, rem) in states_iter.by_ref().rev() {
						frontier.push_front(rem.state);
					}
					break;
				}

				stats.generated += bs.tail_generated as usize;
				stats.refused += bs.tail_refused as usize;

				if is_last && let Some(hit_end) = transition_hit.take() {
					*deeper = Some(hit_end);
					stats.queue = stats.queue.max(*queued - *expanded);
					break;
				}

				if is_last && let Some(pos) = resume_at.take() {
					if R::RECORDS_STEPS {
						at.state(bs.index, None);
						at.what.set(What::Events);
						events.clear();
						bs.state.events(events);
					}
					*resume = Some((bs.index, bs.state, pos));
					break;
				}

				stats.queue = stats.queue.max(*queued - *expanded);
				stats.quiet += usize::from(bs.quiet);
				at.state(bs.index, None);
				at.what.set(What::Quiet);
				if bs.quiet
					&& let Some(hit) = mode.rule(ViolationKind::Quiet, || bs.state.quiet())
				{
					result = Some(Search::Hit(
						hit,
						*stats,
						Offer::State {
							state: &bs.state,
							quiet: true,
						}
						.end(bs.index),
					));
					break;
				}
			}
		}

		*frontier.batch_scratch() = batch;
		result
	}
}

/// Replay the path to `end` from `init`.
pub(crate) fn trace<M: Machine>(init: &M, nodes: &[Node], end: End<M>) -> Trace<M> {
	let (mut events, state) = path(init, nodes, end.index);
	assert!(
		state == end.state,
		"a replayed path reached a different state: `events` or `step` is not deterministic"
	);
	events.extend(end.last);
	Trace {
		init: init.clone(),
		events,
	}
}

/// Replay the path to state `index` from `init`, offering each state its events again to
/// find the one at each node's position, returning those events and the state reached.
pub(crate) fn path<M: Machine>(init: &M, nodes: &[Node], index: u32) -> (Vec<M::Event>, M) {
	let mut positions = Vec::new();
	let mut at = index;
	while at != 0 {
		let node = nodes[at as usize];
		positions.push(node.event);
		at = node.parent;
	}

	let mut state = init.clone();
	let mut spare = None;
	let mut offered = Vec::new();
	let events = positions
		.into_iter()
		.rev()
		.map(|position| {
			offered.clear();
			state.events(&mut offered);
			assert!(
				(position as usize) < offered.len(),
				"a replayed state offered fewer events: `events` is not deterministic"
			);
			let event = offered.swap_remove(position as usize);
			step::advance(&mut state, &event, &mut spare, None)
				.expect("a recorded step replays: `events` or `step` is not deterministic");
			event
		})
		.collect();
	(events, state)
}

#[cfg(test)]
mod test;
