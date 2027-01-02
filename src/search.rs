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
use crate::matching::{Canonical, Compact, Prefix, Probe, Visited, fingerprint};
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

	/// What the first rule `taken` breaks, a step of `base` by `event`, stops the search with, if
	/// checked and broken.
	fn step<M: Machine>(self, taken: &Taken<'_, M>, base: &M, event: &M::Event) -> Option<Self::Hit>;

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

	#[inline]
	fn step<M: Machine>(self, taken: &Taken<'_, M>, base: &M, event: &M::Event) -> Option<Breach> {
		taken.breach(base, event)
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

	#[inline]
	fn step<M: Machine>(self, _: &Taken<'_, M>, _: &M, _: &M::Event) -> Option<()> {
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

enum Tables<K, M, T> {
	One(Prefix<K, M>),
	Sharded(T),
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
	/// Recover a deep key from the original sequence of event positions.
	pub(crate) fn restore(self, checkpoint: &M, positions: &[u32]) -> C::Key {
		let mut state = checkpoint.clone();
		let mut spare = None;
		let mut offered = Vec::new();
		for &position in positions.iter().rev() {
			offered.clear();
			state.events(&mut offered);
			let event = offered.get(position as usize).expect("fewer events on prefix replay");
			step::advance(&mut state, event, &mut spare, None).expect("a recorded step replays");
		}
		self.canonical.key(&state).into_owned()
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
				|| (0, Node { parent: 0, event: 0 }, init),
				|_, _| unreachable!("empty prefix")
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
		let Self {
			bounds,
			canonical,
			mode,
			..
		} = self;
		let mark = |what| at.what.set(what);
		// Whether a check offers each step once its next state is known to keep the invariant.
		let observed = goal.is_some() && mode.found().is_none();
		let mut ask = |offer: &Offer<'_, M>, depth, index| match &mut goal {
			Some(goal) => {
				mark(What::Goal(None));
				goal(offer, depth, index, Some(at))
			}
			None => false,
		};
		let keying = What::keying::<M, C>();
		let engine = Engine::detect();
		record.visit(level.print, 0, at);
		let Level {
			prefix,
			print: _,
			mut stats,
			// The states admitted at each depth up to the one being expanded, each counted once its
			// level's first state is expanded, so every state of the level above was.
			mut levels,
		} = level;
		// A step out of a deeper level breaking a rule is ignored, since a
		// state left out may break one with a shorter trace.
		let mut passed = None;
		let mut matching = Tables::<_, _, R::Table>::One(prefix);
		// Only an inline identity key is always kept in the prefix. Deep
		// heap-backed keys are replayed and need the ordinary queue.
		let separate = C::REDUCED || std::mem::needs_drop::<C::Key>();
		let mut queue = VecDeque::new();
		if separate {
			queue.push_back(self.init.clone());
		}
		let mut events = Vec::new();
		// What a step builds its next state in, taken once that state is admitted.
		let mut spare = None;
		// The states to expand have the indices from here on: only a state that breaks an invariant
		// is left out, and nothing is admitted after it.
		let mut expanded = 0usize;
		let mut queued = 1;
		// The index of the first state a level deeper than the one being expanded.
		let mut level_end = stats.distinct;
		// A rule broken by a step out of this level, reported once the level's quiet states and
		// goals, whose traces are a step shorter, are checked.
		let mut deeper: Option<(D::Hit, End<M>)> = None;
		// The state to call `progress` or stop before expanding, past every one if neither, so a
		// search without a callback pays one comparison a state.
		let mut due = match bounds.replay {
			Some(ReplayLimit::Stopped(index)) => index as usize,
			_ => progress.now(expanded),
		};
		while expanded < queued {
			// Admitting a state checked that its index fits.
			let index = expanded as u32;
			if expanded == level_end {
				if let Some((hit, end)) = deeper {
					return Search::Hit(hit, stats, end);
				}
				if bounds.replay == Some(ReplayLimit::Verdict(stats.depth)) {
					// A second search that would go deeper than the first went another way.
					return Search::Done(stats);
				}
				stats.depth += 1;
				at.depth.set(Some(stats.depth));
				levels.push(stats.distinct - level_end);
				level_end = stats.distinct;
				due = progress.now(expanded).min(due);
			}
			at.state(index, None);
			mark(keying);
			let state = match &matching {
				Tables::One(prefix) if !separate => C::state(prefix.key(expanded).clone()),
				_ => queue.pop_front().expect("queued state"),
			};
			if expanded == due {
				at.depth.set(None);
				let stops = bounds.replay.is_some() || progress.explore(stats, &levels);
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
					passed = Some((Bound::Stopped, stats.depth, end));
					break;
				}
				due = progress.due(expanded, POLL);
			}
			expanded += 1;
			record.expand(&state, at);
			mark(What::Events);
			events.clear();
			state.events(&mut events);
			let mut quiet = true;
			for (position, event) in events.drain(..).enumerate() {
				// Positions past 2^32 are reported once admitted, so none is marked.
				let step = u32::try_from(position).ok();
				at.state(index, step);
				mark(What::Step);
				let Some(taken) = Taken::counted(&state, &event, &mut spare, &mut stats) else {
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
					if let Some(hit) = mode.step(&taken, &state, &event) {
						deeper = Some((hit, Offer::step(&state, &event, after).end(index)));
						break;
					}
					// A check asks below instead, once `next` is known to keep the invariant.
					if let Some(hit) = mode.found() {
						let offer = Offer::step(&state, &event, after);
						if ask(&offer, stats.depth + 1, index) {
							return Search::Hit(hit, stats, offer.end(index));
						}
					}
				}
				if passed.is_some() {
					// Admitting nothing more, so whether the next state is new does not matter.
					continue;
				}
				let Some(next) = taken.next else {
					// Still in `state`, which is visited, and a stutter, which `record` ignores.
					if observed {
						ask(&Offer::step(&state, &event, after), stats.depth + 1, index);
					}
					continue;
				};
				// `None` once `record` is full, so only a new state past its limit stops the search.
				let child = u32::try_from(stats.distinct)
					.ok()
					.filter(|&child| R::LIMIT.is_none_or(|limit| child < limit));
				mark(keying);
				let bound = bounds.passed(stats.distinct, stats.depth);
				let admit = child.filter(|_| bound.is_none());
				let print;
				let visited = match &mut matching {
					Tables::One(prefix) => {
						let key = canonical.key(next);
						print = engine.digest(&*key);
						match prefix.probe(
							key,
							print,
							engine,
							admit.is_some(),
							|| {
								(
									stats.depth + 1,
									Node {
										parent: index,
										event: step.unwrap_or_else(|| at.overflow("more than 2^32 events")),
									},
									next,
								)
							},
							|start, positions| self.restore(start, positions),
						) {
							Probe::Hit(i) => Err(i),
							Probe::New => Ok(admit),
							Probe::Miss => {
								if let Some(i) = admit {
									let prefix = std::mem::replace(prefix, Prefix::new());
									if !separate {
										// Match the ordinary frontier's doubling schedule. Starting
										// from the exact length here can double its eventual peak.
										queue.reserve((prefix.len() - expanded).next_power_of_two());
									}
									let mut table = prefix.split::<R::Table>(engine, |j, key| {
										if !separate && j >= expanded {
											queue.push_back(C::state(key));
										}
									});
									assert!(table.insert(print, i).is_ok(), "Hash changed during split");
									matching = Tables::Sharded(table);
								}
								Ok(admit)
							}
						}
					}
					Tables::Sharded(table) => {
						print = fingerprint(canonical, engine, next);
						match admit {
							Some(i) => table.insert(print, i).map(|()| Some(i)),
							None => table.find(print).map_or(Ok(None), Err),
						}
					}
				};
				let new = match visited {
					Ok(new) => new,
					Err(to) => {
						mark(What::Matching);
						if !record.stutters(&state, next, &to) {
							record.step(&state, &event, next, to, at);
						}
						if observed {
							ask(&Offer::step(&state, &event, next), stats.depth + 1, index);
						}
						continue;
					}
				};
				if let Some(bound) = bound {
					let offer = Offer::step(&state, &event, next);
					passed = Some((bound, stats.depth, offer.end(index)));
					continue;
				}
				let (Some(child), Some(to)) = (child, new) else {
					at.overflow(R::OVERFLOW);
				};
				record.visit(print, child, at);
				let next = spare.take().expect("stepped");
				let Ok(position) = u32::try_from(position) else {
					at.overflow("more than 2^32 events");
				};
				tree.add(index, position);
				stats.distinct += 1;
				at.state(child, None);
				mark(What::Invariant);
				if let Some(hit) = mode.rule(ViolationKind::Invariant, || next.invariant()) {
					let end = End {
						index: child,
						state: next,
						last: None,
					};
					deeper = Some((hit, end));
					break;
				}
				// Recorded once the invariant holds, so a property's step predicate never sees a
				// state that breaks it.
				at.state(index, step);
				mark(What::Matching);
				if !record.stutters(&state, &next, &to) {
					record.step(&state, &event, &next, to, at);
				}
				if observed {
					ask(&Offer::step(&state, &event, &next), stats.depth + 1, index);
				}
				queued += 1;
				if separate || matches!(matching, Tables::Sharded(_)) {
					queue.push_back(next);
				}
			}
			stats.queue = stats.queue.max(queued - expanded);
			stats.quiet += usize::from(quiet);
			at.state(index, None);
			let offer = Offer::State { state: &state, quiet };
			if ask(&offer, stats.depth, index)
				&& let Some(hit) = mode.found()
			{
				return Search::Hit(hit, stats, offer.end(index));
			}
			mark(What::Quiet);
			if quiet && let Some(hit) = mode.rule(ViolationKind::Quiet, || state.quiet()) {
				return Search::Hit(hit, stats, offer.end(index));
			}
		}
		if let Some((hit, end)) = deeper {
			return Search::Hit(hit, stats, end);
		}
		match passed {
			Some((bound, _, end)) => Search::Exceeded(bound, stats, levels, end),
			None => Search::Done(stats),
		}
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
