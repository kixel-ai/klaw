//! The breadth-first search every safety check and `find` runs, on one thread.

use std::cell::Cell;
use std::collections::VecDeque;
use std::fmt;
use std::panic::AssertUnwindSafe;

#[cfg(doc)]
use crate::Checker;
use crate::coverage::Offer;
use crate::error::Breach;
use crate::hash::Engine;
use crate::matching::{Canonical, Matching, Visited};
use crate::parallel::Pass;
use crate::progress::Hook;
use crate::step::Taken;
use crate::{Bound, Error, Exceeded, Machine, Parallel, SearchPhase, Stats, Trace, ViolationKind, panic, step};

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
	/// One representative per reduced key, plus every one-step merge target.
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
	/// Only quietness matters at the depth of the deepest witness.
	Coverage(usize),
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
	/// Search, giving `observe`, unless `None`, each state or step offered, the events to there, and
	/// where to note the goal it asks.
	/// Only the first search is told to stop by `progress`: the second goes as far as that did,
	/// so a callback reading a clock cannot part them.
	pub(crate) fn check<K: Matching<C::Key>>(
		self,
		observe: Option<impl Fn(&Offer<'_, M>, usize, Option<&At>)>,
		names: Names<'_>,
		progress: &mut Hook<'_>,
	) -> Result<Stats, Error<Trace<M>>> {
		let goal = observe.as_ref().map(|observe| {
			move |offer: &Offer<'_, M>, depth, _, at: Option<&At>| {
				observe(offer, depth, at);
				false
			}
		});
		// The visited set is a temporary, so it and the frontier are freed before a replay
		// allocates its own.
		let first = std::panic::catch_unwind(AssertUnwindSafe(|| {
			self.search(goal, names, &mut Visited::<C::Key, K>::default(), &mut (), progress)
		}));
		let first = first.unwrap_or_else(|payload| {
			if progress.panicked() {
				// Not the model, so no events led to it.
				std::panic::resume_unwind(payload);
			}
			// The model panicked, so search again keeping each state's way in, to name the events
			// to where it does. A search that now passes the panic is not deterministic.
			self.search(
				goal,
				names,
				&mut Visited::<C::Key, K>::default(),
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
		let replay = self.until(limit).search(
			Some(|_: &Offer<'_, M>, _, _, _: Option<&At>| false),
			names,
			&mut Visited::<C::Key, K>::default(),
			&mut nodes,
			&mut Hook::default(),
		);
		assert!(
			replay.same(&first),
			"a second search reached a different verdict: `events` or `step` is not deterministic"
		);
		self.verdict(&nodes, replay)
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

impl<M, C> Run<'_, M, C, Check>
where
	M: Machine + Send + Sync,
	C: Canonical<M> + Sync,
	C::Key: Send,
{
	/// Search keeping no way into any state, then, if that stops, again keeping them, to where
	/// one thread reaches the verdict. `observe` is given each state or step offered, the events
	/// to there, in the second the index of the state it is in or leaves, and, once on one thread,
	/// where to note the goal it asks. `steps` says, before each level, whether it must be given that level's steps, in the second search if `true`.
	pub(crate) fn check_parallel<K>(
		self,
		workers: Parallel,
		observe: impl Fn(&Offer<'_, M>, usize, Option<u32>, Option<&At>) + Sync,
		names: Names<'_>,
		steps: impl Fn(bool) -> bool,
		progress: &mut Hook<'_>,
	) -> Result<Stats, Error<Trace<M>>>
	where
		K: Matching<C::Key>,
		K::Small: Send,
		K::Shard: Send,
	{
		let stop = match self.pass::<K>(
			workers,
			&|offer, depth| observe(offer, depth, None, None),
			|| steps(false),
			progress,
		) {
			Pass::Done(stats) => return Ok(stats),
			Pass::Stopped(stop) => stop,
		};
		// A speculative goal panic may still lead to fresh exploration. Only replay of
		// a settled verdict is immune to cancellation.
		let mut silent = Hook::default();
		let progress = if stop.observing {
			progress.restart();
			progress
		} else {
			progress.tell(stop.stats, SearchPhase::Replay);
			&mut silent
		};
		// Observe again, as one thread may reach an observer's panic before the verdict.
		let goal = |offer: &Offer<'_, M>, depth, index, at: Option<&At>| {
			observe(offer, depth, Some(index), at);
			false
		};
		let mut nodes = Vec::new();
		// One thread reaches it by the level after the one that stopped: past the state bound, it
		// still expands the states it admitted, a level deeper, for their quiet rule.
		let run = match stop.observing {
			// One thread may not have observed there, and so go on.
			true => self,
			false => self.until(
				stop.interrupted
					.map_or(ReplayLimit::Verdict(stop.stats.depth + 1), ReplayLimit::Stopped),
			),
		};
		// The first search finished every level before the one it stopped in, so each state a step
		// out of them reaches is within the bounds and keeps the invariant.
		let unchecked = |depth| depth >= stop.stats.depth && steps(true);
		let mut replay = run.record::<K>(workers, &goal, names, unchecked, &mut nodes, progress);
		if stop.interrupted.is_some()
			&& let Search::Exceeded(Bound::Stopped, stats, _, _) = &mut replay
		{
			// The replay only reconstructs a shortest path into the interrupted level.
			*stats = stop.stats;
		}
		if let Search::Done(stats) = replay {
			if stop.observing {
				return Ok(stats);
			}
			if let Some(panic) = stop.panic {
				std::panic::resume_unwind(panic);
			}
			panic!(
				"a second search found no verdict where the first stopped: `events` or `step` is not \
				 deterministic, `Hash` skips a field `Eq` compares under `fingerprint`, or states \
				 sharing a key behave differently"
			);
		}
		self.verdict(&nodes, replay)
	}
}

/// A level about to be expanded, every state above it checked without a verdict.
pub(crate) struct Level<M: Machine> {
	/// Its states, whose indices run up to the count of those distinct.
	pub(crate) queue: VecDeque<M>,
	/// The counts so far, its states among the distinct.
	pub(crate) stats: Stats,
	/// The states admitted at each depth, through this one.
	pub(crate) levels: Vec<usize>,
	/// The first bound passed, the depth of the level that passed it, and the step past it.
	pub(crate) passed: Option<(Bound, usize, End<M>)>,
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
/// by `K` matching their keys, `Q`s.
pub(crate) trait Record<M: Machine, Q, K: Matching<Q>> {
	/// What it knows a visited state by.
	type Id;

	/// Mark the state keyed `key`, whose probe is `probe`, visited as state `index`: `Ok` if
	/// it is new, or else `Err` of the one already visited.
	fn visit(&mut self, key: &Q, probe: K::Probe, index: u32) -> Result<Self::Id, Self::Id>;

	/// The state keyed `key`, whose probe is `probe`, if visited, marking nothing.
	fn seen(&self, key: &Q, probe: K::Probe) -> Option<Self::Id>;

	/// The next state in index order is about to be expanded, noting in `at` each property asked
	/// of it.
	fn expand(&mut self, state: &M, at: &At);

	/// Whether a step of the state being expanded, `state`, into the visited `next`, known by
	/// `to`, leads back to an equal state, so that it goes unrecorded; as does every step where
	/// nothing reads them.
	fn stutters(&self, _state: &M, _next: &M, _to: &Self::Id) -> bool {
		true
	}

	/// A step of the state being expanded, `state`, by `event` into the visited `next`, known
	/// by `to`, that is no [stutter](Record::stutters), noting in `at` whether fairness or which
	/// property is asked of it.
	fn step(&mut self, state: &M, event: &M::Event, next: &M, to: Self::Id, at: &At);
}

impl<M: Machine, Q, K: Matching<Q>> Record<M, Q, K> for Visited<Q, K> {
	type Id = ();

	fn visit(&mut self, key: &Q, probe: K::Probe, _: u32) -> Result<(), ()> {
		if self.insert(key, probe) { Ok(()) } else { Err(()) }
	}

	fn seen(&self, key: &Q, probe: K::Probe) -> Option<()> {
		self.contains(key, probe).then_some(())
	}

	fn expand(&mut self, _: &M, _: &At) {}

	fn step(&mut self, _: &M, _: &M::Event, _: &M, (): (), _: &At) {}
}

/// What a search is evaluating: `what` of state `index`, or of its step by its `event`th event.
/// Each is set apart, since a search sets them on every step.
pub(crate) struct At {
	pub(crate) what: Cell<What>,
	pub(crate) index: Cell<u32>,
	pub(crate) event: Cell<Option<u32>>,
}

impl At {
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
	Progress,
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
			Self::Progress => "`on_progress`",
		}
		.to_owned()
	}
}

impl<M: Machine, C: Canonical<M>, D: Mode> Run<'_, M, C, D> {
	/// Visit every reachable state until the [`Mode`] stops the search, matching states by
	/// their canonical keys, and keeping each state's way in in `tree`. `goal` is given each state
	/// or step offered, the events to there, the index of the state it is in or leaves, and where to
	/// note the named goal it asks; `None` spares offering any. `progress` is told how far it is, and may stop it.
	///
	/// If the model panics, panic again naming the events to where it did, if `tree` keeps them.
	pub(crate) fn search<K: Matching<C::Key>>(
		self,
		goal: Option<impl FnMut(&Offer<'_, M>, usize, u32, Option<&At>) -> bool>,
		names: Names<'_>,
		record: &mut impl Record<M, C::Key, K>,
		tree: &mut impl Tree,
		progress: &mut Hook<'_>,
	) -> Search<M, D::Hit> {
		self.blame(tree, names, |tree, at| match self.start(record, tree, at) {
			Ok(level) => self.explore(level, goal, record, tree, at, progress),
			Err(search) => search,
		})
	}

	/// Run `search`, which records in an [`At`] what it evaluates, naming the events to there if
	/// it panics and `tree` keeps them.
	pub(crate) fn blame<T, W: Tree>(self, tree: &mut W, names: Names<'_>, search: impl FnOnce(&mut W, &At) -> T) -> T {
		let at = At {
			what: Cell::new(What::Invariant),
			index: Cell::new(0),
			event: Cell::new(None),
		};
		// The search is abandoned once the model panics, so nothing half-updated is observed.
		match std::panic::catch_unwind(AssertUnwindSafe(|| search(tree, &at))) {
			Ok(result) => result,
			Err(payload) => tree.blame(self.init, &at, names, payload),
		}
	}

	/// Visit the initial state, or `Err` of the verdict if it needs no expanding.
	pub(crate) fn start<K: Matching<C::Key>>(
		self,
		record: &mut impl Record<M, C::Key, K>,
		tree: &mut impl Tree,
		at: &At,
	) -> Result<Level<M>, Search<M, D::Hit>> {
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
		let key = self.canonical.key(init);
		let _ = record.visit(&key, K::probe(Engine::detect(), &key), 0);
		tree.add(0, 0);
		Ok(Level {
			queue: VecDeque::from([init.clone()]),
			stats: Stats::START,
			levels: vec![1],
			passed: None,
		})
	}

	/// Search on from a whole `level`, recording in `at` what it evaluates.
	pub(crate) fn explore<K: Matching<C::Key>>(
		self,
		level: Level<M>,
		mut goal: Option<impl FnMut(&Offer<'_, M>, usize, u32, Option<&At>) -> bool>,
		record: &mut impl Record<M, C::Key, K>,
		tree: &mut impl Tree,
		at: &At,
		progress: &mut Hook<'_>,
	) -> Search<M, D::Hit> {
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
		let Level {
			mut queue,
			mut stats,
			// The states admitted at each depth up to the one being expanded, each counted once its
			// level's first state is expanded, so every state of the level above was.
			mut levels,
			// The first bound passed and the depth of the level that passed it, reported once every
			// admitted state is checked without a verdict. A step out of a deeper level breaking a
			// rule is ignored, since a state left out may break one with a shorter trace.
			mut passed,
		} = level;
		let mut events = Vec::new();
		// What a step builds its next state in, taken once that state is admitted.
		let mut spare = None;
		// The states to expand have the indices from here on: only a state that breaks an invariant
		// is left out, and nothing is admitted after it.
		let mut expanded = stats.distinct - queue.len();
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
		while let Some(state) = queue.pop_front() {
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
				levels.push(stats.distinct - level_end);
				level_end = stats.distinct;
				due = progress.now(expanded).min(due);
			}
			at.state(index, None);
			if expanded == due {
				mark(What::Progress);
				let stops = bounds.replay.is_some() || progress.explore(stats, &levels);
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
				if deeper.is_some() || bounds.replay == Some(ReplayLimit::Coverage(stats.depth)) {
					// Only whether `state` is quiet is still open, and this step answered it.
					break;
				}
				let after = taken.next.unwrap_or(&state);
				if passed.as_ref().is_none_or(|(_, depth, _)| *depth == stats.depth) {
					mark(What::Transition);
					if let Some(hit) = mode.rule(taken.kind(), || taken.check(&state, &event)) {
						deeper = Some((hit, Offer::step(&state, &event, after).end(index)));
						continue;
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
				// `None` once 2^32 states are indexed, so only a new state past them stops the search.
				let child = u32::try_from(stats.distinct).ok();
				mark(keying);
				let key = canonical.key(next);
				let probe = K::probe(engine, &key);
				let bound = bounds.passed(stats.distinct, stats.depth);
				// At a bound or out of indices, only look `next` up, so a state that cannot be
				// admitted never grows the table.
				let visited = match (bound, child) {
					(None, Some(child)) => record.visit(&key, probe, child).map(Some),
					_ => record.seen(&key, probe).map_or(Ok(None), Err),
				};
				drop(key);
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
					panic!("more than 2^32 states");
				};
				let next = spare.take().expect("stepped");
				let Ok(position) = u32::try_from(position) else {
					panic!("more than 2^32 events");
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
					continue;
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
				queue.push_back(next);
			}
			stats.queue = stats.queue.max(queue.len());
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
