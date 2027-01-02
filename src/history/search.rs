//! The breadth-first search over histories that every check and find runs, on the calling thread.

use std::ops::{ControlFlow, Range};
use std::panic::resume_unwind;

use super::batch::{Batch, End, Extended};
use super::key::{self, Projected};
use super::{BufferedQuiet, Evaluator, GoalPanic, History, Limit, Scratch, Settled, Verdict, Visit};
use crate::panic::{Payload, blame, context};
use crate::progress::Hook;
use crate::search::Mode;
use crate::{Bound, Exceeded, Stats};

/// How many histories a search replays between two calls of
/// [`on_progress`](super::Histories::on_progress) within a level, a power of two. Tests poll at every
/// one, to stop at each.
pub(super) const POLL: usize = if cfg!(test) { 1 } else { 256 };

/// How a search ended.
pub(super) enum Outcome<E, H> {
	/// Every history up to the depth checked, with each goal's first shortest witness.
	Complete(Stats, Vec<Option<Vec<E>>>),
	/// A rule broken or a goal met, as the [`Mode`] says, by this history, with what the search
	/// covered until then.
	Hit(H, Stats, Vec<E>),
	/// A history reaches past a bound, or the caller stopped the search, without a verdict.
	Exceeded(Box<Exceeded<Vec<E>>>),
}

/// Goes on with the search, or ends it.
type Flow<E, H> = ControlFlow<Outcome<E, H>>;

/// An accepted history kept to extend: its parent's index, where the empty history is 0 and
/// the `i`th node is history `i + 1`, and the event extending it.
pub(super) struct Node<E> {
	pub(super) parent: u32,
	pub(super) event: E,
}

/// Whether a history to extend was already settled. Most are quiet and reach no goal, so only the
/// others keep a [`BufferedQuiet`].
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum QuietTag {
	Unsettled,
	Passed,
	Buffered,
}

/// What a level's histories offer, and what settling them early found.
struct Kept<E, H> {
	offers: Vec<E>,
	/// Where each history's offers end.
	ends: Vec<u32>,
	/// Each history's tag, up to the last that is settled.
	tags: Vec<QuietTag>,
	/// The results of the buffered ones, in order.
	quiet: Vec<BufferedQuiet<H>>,
}

impl<E, H> Kept<E, H> {
	fn new() -> Self {
		Self {
			offers: Vec::new(),
			ends: Vec::new(),
			tags: Vec::new(),
			quiet: Vec::new(),
		}
	}

	fn clear(&mut self) {
		self.offers.clear();
		self.ends.clear();
		self.tags.clear();
		self.quiet.clear();
	}

	/// Record a history after appending its offers.
	fn finish(&mut self, quiet: Option<BufferedQuiet<H>>) {
		let Ok(end) = u32::try_from(self.offers.len()) else {
			panic!("more than 2^32 offers in one level");
		};
		self.ends.push(end);
		if quiet.is_some() || !self.tags.is_empty() {
			self.tags.resize(self.ends.len() - 1, QuietTag::Unsettled);
			self.tags.push(match quiet {
				None => QuietTag::Unsettled,
				Some(BufferedQuiet::Settled((Ok(()), holding))) if holding.is_empty() => QuietTag::Passed,
				Some(quiet) => {
					self.quiet.push(quiet);
					QuietTag::Buffered
				}
			});
		}
	}
}

/// The parents a search is about to extend.
pub(super) struct Level<E> {
	pub(super) nodes: Vec<Node<E>>,
	/// Their indices, as in [`Node`].
	pub(super) parents: Range<usize>,
	/// Slot of the first parent to extend, and replays left before the next poll.
	pub(super) slot: usize,
	pub(super) budget: usize,
	pub(super) offers: Vec<E>,
	/// Where each parent's offers end.
	pub(super) ends: Vec<u32>,
	/// What to evaluate for the children at the start of this batch.
	pub(super) visit: Visit,
	/// How many children the search may still admit.
	pub(super) room: usize,
	/// Goals that were unreached before this level started.
	pub(super) hits: Vec<Option<Vec<E>>>,
	/// Which parents are already settled, up to the last that is.
	pub(super) quiet_tags: Vec<QuietTag>,
}

pub(super) type Dispatch<'s, E, H> = dyn FnMut(Level<E>, &mut Batch<E, H>) -> Level<E> + 's;

/// Scope the workers to the whole search, including its early returns.
pub(super) trait Ahead<H: History, D: Mode, G> {
	const ALONE: bool;
	fn workers(&self) -> usize {
		1
	}
	fn with_workers<R>(
		&self,
		evaluator: &Evaluator<'_, H, D, G>,
		run: impl FnOnce(&mut Dispatch<'_, H::Event, D::Hit>) -> R,
	) -> R;
}

impl<H: History, D: Mode, G> Ahead<H, D, G> for crate::builder::Full {
	const ALONE: bool = true;
	fn with_workers<R>(
		&self,
		_: &Evaluator<'_, H, D, G>,
		run: impl FnOnce(&mut Dispatch<'_, H::Event, D::Hit>) -> R,
	) -> R {
		run(&mut |level, _| level)
	}
}

/// Search every history of the model up to `limit`'s depth breadth first, recording each goal's
/// first shortest witness, and stopping at what the evaluator's [`Mode`] says, once more than
/// `histories` are accepted, or when `progress` says.
///
/// Levels retain parent links and flat offer buffers. A single-parent, single-offer chain
/// can move one live state forward. Otherwise only the current evaluation needs a state.
pub(super) fn search<H: History, D: Mode, G: Fn(&H, &H::State, bool) -> bool, A: Ahead<H, D, G>>(
	evaluator: &Evaluator<'_, H, D, G>,
	limit: Limit,
	histories: Option<usize>,
	progress: &mut Hook<'_>,
	ahead: &A,
) -> Outcome<H::Event, D::Hit> {
	if histories == Some(0) {
		return Outcome::Exceeded(Box::new(Exceeded {
			bound: Bound::Histories(0),
			stats: Stats {
				distinct: 0,
				queue: 0,
				..Stats::START
			},
			levels: vec![0],
			trace: Vec::new(),
		}));
	}
	ahead.with_workers(evaluator, |dispatch| {
		let mut search = Search::new(evaluator, limit, histories, progress, dispatch);
		match search.run::<A>() {
			// A find witness can be longer than one hidden at a merge. Check
			// pending comparisons against keys admitted up to that witness.
			ControlFlow::Break(hit @ Outcome::Hit(..)) if evaluator.mode.found().is_some() => {
				search.audit_deferred(true).unwrap_or(hit)
			}
			ControlFlow::Break(outcome) => outcome,
			ControlFlow::Continue(()) => search.finish(),
		}
	})
}

/// The level whose histories are being built.
#[derive(Clone, Copy)]
struct Turn {
	/// Their length.
	length: usize,
	/// Whether they are extended in turn, and so kept.
	keep: bool,
	/// Whether all are past a bound, so that each only shows that the one it extends is not terminal.
	past: bool,
	/// Whether they extend a single history.
	sole: bool,
}

/// How an accepted history counts.
#[derive(Clone, Copy)]
enum Place {
	/// As its own, at this path where an audit compares keys.
	Admitted(Option<u32>),
	/// As another history with its key.
	Merged,
	/// As evidence that the search exceeds its bound.
	Beyond,
}

/// The paths of admitted keys, for an audit to compare the histories that merge.
struct Trail<E> {
	paths: key::Paths<E>,
	/// Each [`Node`]'s path.
	nodes: Vec<u32>,
	/// A merge before the cap is settled. Only the ordered search knows which
	/// children and grandchildren fit, even with a single slot remaining.
	deferred: Vec<(u32, u32)>,
}

/// A search under way.
struct Search<'s, 'a, 'p, H: History, D: Mode, G> {
	evaluator: &'s Evaluator<'a, H, D, G>,
	progress: &'s mut Hook<'p>,
	ahead: &'s mut Dispatch<'s, H::Event, D::Hit>,
	/// The longest histories checked.
	depth: usize,
	/// The longest replayed: under `max_depth`, one event more, each only to settle whether the history
	/// it extends is terminal.
	last: usize,
	histories: Option<usize>,
	per_depth_keys: bool,
	/// Whether a history whose key was admitted is left out.
	reduced: bool,
	stats: Stats,
	/// The histories accepted of each length.
	levels: Vec<usize>,
	/// Each goal's witness.
	hits: Vec<Option<Vec<H::Event>>>,
	nodes: Vec<Node<H::Event>>,
	/// The histories accepted on this turn.
	next: Kept<H::Event, D::Hit>,
	/// The live state of the only history to extend.
	carried: Option<H::State>,
	trail: Option<Trail<H::Event>>,
	/// The first bound passed, and the first history past it, reported once every admitted history is
	/// checked without a verdict.
	exceeded: Option<(Bound, Vec<H::Event>)>,
	/// A child's broken rule, reported once the level's shorter histories are settled.
	pending: Option<(D::Hit, Vec<H::Event>)>,
	/// The [`replayed`] count to call `progress` at next, past every one if there is none.
	due: usize,
	/// The history at hand.
	path: Vec<H::Event>,
	scratch: Scratch<H::Event>,
}

impl<'s, 'a, 'p, H, D, G> Search<'s, 'a, 'p, H, D, G>
where
	H: History,
	D: Mode,
	G: Fn(&H, &H::State, bool) -> bool,
{
	fn new(
		evaluator: &'s Evaluator<'a, H, D, G>,
		limit: Limit,
		histories: Option<usize>,
		progress: &'s mut Hook<'p>,
		ahead: &'s mut Dispatch<'s, H::Event, D::Hit>,
	) -> Self {
		let (depth, last) = match limit {
			Limit::MaxDepth(depth) => (depth, depth.saturating_add(1)),
			Limit::UpTo(depth) => (depth, depth),
		};
		let keyed = evaluator.key.is_some();

		Self {
			evaluator,
			progress,
			ahead,
			depth,
			last,
			histories,
			per_depth_keys: limit.per_depth_keys(),
			reduced: keyed && (!evaluator.audit || evaluator.audit_merges),
			stats: Stats {
				queue: usize::from(last > 0),
				..Stats::START
			},
			levels: Vec::new(),
			hits: vec![None; evaluator.goals.len()],
			nodes: Vec::new(),
			next: Kept::new(),
			carried: None,
			trail: (keyed && evaluator.audit).then(|| Trail {
				paths: key::Paths::default(),
				deferred: Vec::new(),
				nodes: Vec::new(),
			}),
			exceeded: None,
			pending: None,
			due: 0,
			path: Vec::new(),
			scratch: Scratch::default(),
		}
	}

	fn run<A: Ahead<H, D, G>>(&mut self) -> Flow<H::Event, D::Hit> {
		self.levels.push(1);
		self.root()?;
		let mut current = Kept::new();
		let mut batch = Batch::default();
		// The indices of the histories one event shorter than those being built.
		let mut parents = 0..1;
		for length in 1..=self.last {
			std::mem::swap(&mut current, &mut self.next);
			self.next.clear();
			let turn = Turn {
				length,
				// The last level is never extended, so it is not kept.
				keep: length < self.last,
				past: length > self.depth || self.exceeded.is_some(),
				sole: parents.len() == 1,
			};
			let before = self.stats.distinct;
			self.extend_level::<A>(turn, parents.clone(), &mut current, &mut batch)?;
			if let Some((hit, events)) = self.pending.take() {
				return ControlFlow::Break(Outcome::Hit(hit, self.stats, events));
			}
			if self.stats.distinct > before {
				self.levels.push(self.stats.distinct - before);
			}
			parents = parents.end..self.nodes.len() + 1;
			if parents.is_empty() {
				break;
			}
			self.stats.queue = self.stats.queue.max(parents.len());
		}
		ControlFlow::Continue(())
	}

	/// Check the empty history, and keep it to extend.
	fn root(&mut self) -> Flow<H::Event, D::Hit> {
		let visit = Visit::new(false, self.last > 0);
		let (verdict, state, key, quiet) = self
			.evaluator
			.evaluate(&self.path, None, visit, &self.hits, &mut self.scratch)
			.unwrap_or_else(|(_, payload)| resume_unwind(payload));
		match verdict {
			Verdict::Disabled => unreachable!("no step refuses the empty history"),
			Verdict::Broken(hit) => return self.hit(hit),
			Verdict::Accepted(holding) => self.reach(&holding)?,
		}
		if let (Some(key), Some(Projected::Waiting(token))) = (self.evaluator.key, key) {
			let (audit, merges) = (self.evaluator.audit, self.evaluator.audit_merges);
			// Every entry starts with path zero, the empty history.
			blame(
				|| key.admit(&mut self.scratch.keys, token, 0, self.per_depth_keys, audit, merges),
				|| context("history key equality", &self.path, None),
			)
			.expect("the root fits in an empty table");
		}
		self.carried = state;
		self.next.offers.append(&mut self.scratch.offered);
		self.next.finish(quiet);
		ControlFlow::Continue(())
	}

	/// Extend each of `parents`, which `current` describes, by one event.
	fn extend_level<A: Ahead<H, D, G>>(
		&mut self,
		turn: Turn,
		parents: Range<usize>,
		current: &mut Kept<H::Event, D::Hit>,
		batch: &mut Batch<H::Event, D::Hit>,
	) -> Flow<H::Event, D::Hit> {
		let mut buffered = std::mem::take(&mut current.quiet).into_iter();

		// The first parent is extended after calling `progress`.
		self.due = self.progress.now(replayed(&self.stats));
		for (slot, parent) in parents.clone().enumerate() {
			if self.carried.is_some() && parent != 0 {
				// The sole parent extended the previous sole path by one event.
				self.path.push(self.nodes[parent - 1].event.clone());
			} else {
				write_path(&self.nodes, parent, &mut self.path);
			}
			debug_assert_eq!(self.path.len(), turn.length - 1);
			let state = self.carried.take();
			let quiet = match current.tags.get(slot) {
				None | Some(QuietTag::Unsettled) => None,
				Some(QuietTag::Passed) => Some(BufferedQuiet::Settled((Ok(()), Vec::new()))),
				Some(QuietTag::Buffered) => Some(buffered.next().expect("buffered quiet value")),
			};
			// Poll before dispatch, then drain the whole batch in order. The budget covers
			// all its offers and possible quiet replays, so no poll skips a completed rule.
			if !A::ALONE && batch.len() == 0 && (slot == 0 || self.progress.is_set() && self.pending.is_none()) {
				self.poll(turn)?;
				self.dispatch(turn, parents.clone(), slot, current, batch);
			}
			let last_in_batch = !A::ALONE && batch.len() == 1;
			let offers = offered(&current.offers, &current.ends, slot);
			self.extend_parent::<A>(turn, parent, offers, state, quiet, batch)?;
			if last_in_batch {
				if let Some(store) = self.evaluator.key {
					for arena in &mut batch.arenas {
						store.clear(&mut arena.scratch.keys);
					}
				}
				self.due = self.progress.now(replayed(&self.stats));
			}
		}
		ControlFlow::Continue(())
	}

	/// Call `progress` if it is due, ending the search where it says to.
	fn poll(&mut self, turn: Turn) -> Flow<H::Event, D::Hit> {
		let replayed = replayed(&self.stats);
		if replayed == self.due {
			// The level being extended is the last in `levels`, though its first child is counted.
			let extending = Stats {
				depth: turn.length - 1,
				..self.stats
			};
			// A rule already broken is reported once the level is done, as if never told to stop.
			if self.progress.explore(extending, &self.levels) && self.pending.is_none() {
				let trace = std::mem::take(&mut self.path);
				return ControlFlow::Break(self.exceed(Bound::Stopped, extending, trace));
			}
			self.due = self.progress.due(replayed, POLL);
		}
		ControlFlow::Continue(())
	}

	/// Have the parents from `slot` on extended ahead, as many as [`Ahead`] says.
	fn dispatch(
		&mut self,
		turn: Turn,
		parents: Range<usize>,
		slot: usize,
		current: &mut Kept<H::Event, D::Hit>,
		batch: &mut Batch<H::Event, D::Hit>,
	) {
		let level = Level {
			nodes: std::mem::take(&mut self.nodes),
			parents,
			slot,
			budget: self.due - replayed(&self.stats),
			offers: std::mem::take(&mut current.offers),
			ends: std::mem::take(&mut current.ends),
			visit: self.visit(turn).0,
			room: self.histories.map_or(usize::MAX, |n| n - self.stats.distinct),
			hits: std::mem::take(&mut self.hits),
			quiet_tags: std::mem::take(&mut current.tags),
		};
		let level = (self.ahead)(level, batch);
		self.nodes = level.nodes;
		self.hits = level.hits;
		current.offers = level.offers;
		current.ends = level.ends;
		current.tags = level.quiet_tags;
		// Completed worker batches are drained in parent order before polling again.
		if batch.len() != 0 {
			self.due = usize::MAX;
		}
	}

	/// How much of the next child matters, and whether it is known to be past a bound.
	fn visit(&self, turn: Turn) -> (Visit, bool) {
		let full = self.histories.is_some_and(|n| self.stats.distinct >= n);
		if full && self.reduced && !turn.past && self.exceeded.is_none() && self.pending.is_none() {
			// It may still merge into a history already admitted.
			let capped = Visit::Capped {
				per_depth: self.per_depth_keys,
				keep: turn.keep,
			};
			return (capped, false);
		}
		let beyond = turn.past || full;
		// Past a bound, or once a rule's breach is pending, children only matter to settle whether each
		// parent is terminal, which one accepted child does.
		(Visit::new(beyond || self.pending.is_some(), turn.keep), beyond)
	}

	/// Extend the history at hand, `parent`, by each of its distinct `offers`, then settle it if it
	/// turns out to be terminal. Its `state`, `quiet` result and any buffered children are used where
	/// they are known.
	fn extend_parent<A: Ahead<H, D, G>>(
		&mut self,
		turn: Turn,
		parent: usize,
		offers: &[H::Event],
		mut state: Option<H::State>,
		quiet: Option<BufferedQuiet<D::Hit>>,
		batch: &mut Batch<H::Event, D::Hit>,
	) -> Flow<H::Event, D::Hit> {
		let (mut children, end) = if !A::ALONE
			&& let Some(Extended { children, end }) = batch.next()
		{
			(Some(children), end)
		} else {
			(None, End::default())
		};
		let End {
			quiet: settled,
			mut panic,
			mut goal_panic,
		} = end;
		let mut enabled = false;
		let mut events = distinct(offers).peekable();
		let mut first = true;
		loop {
			// Before each child, and before a parent with none.
			self.poll(turn)?;
			let Some(event) = events.next() else {
				break;
			};
			self.path.push(event.clone());
			let (visit, beyond) = self.visit(turn);
			let (verdict, key, quiet, offers, keys) = match children.as_mut().and_then(|batch| batch.next()) {
				Some(child) => (
					child.verdict,
					child.key,
					child.quiet,
					Some(child.offers),
					Some(child.keys),
				),
				None => {
					// Probing, one thread would only replay this child, not reach a panic in its rules
					// or offers, so a panic ahead is not its own. In a level wholly past a bound, a
					// thread only replayed it too.
					let (goal_panic, panic) = (goal_panic.take(), panic.take());
					if turn.past || visit != Visit::Probe {
						self.raise(goal_panic);
						if let Some(payload) = panic {
							resume_unwind(payload);
						}
					}
					let last_offer = events.peek().is_none();
					let state = if last_offer { state.take() } else { None };
					if let Some(store) = self.evaluator.key
						&& (self.evaluator.admits.is_none() || matches!(visit, Visit::Capped { .. }))
					{
						store.clear(&mut self.scratch.keys);
					}
					let (verdict, child, key, quiet) = self
						.evaluator
						.evaluate(&self.path, state, visit, &self.hits, &mut self.scratch)
						.unwrap_or_else(|(_, payload)| resume_unwind(payload));
					if turn.sole && first && last_offer {
						self.carried = child;
					} else {
						// Its drop may panic, which leaks a block's value: rust-lang/rust#47949.
						drop(child);
					}
					(verdict, key, quiet, None, None)
				}
			};
			first = false;
			if verdict == Verdict::Disabled {
				self.stats.refused += 1;
				self.path.pop();
				continue;
			}
			enabled = true;
			let place = if beyond {
				Place::Beyond
			} else if visit == Visit::Probe {
				Place::Admitted(None)
			} else if matches!(verdict, Verdict::Broken(_)) {
				// Broken children are never admitted to the key table or merge-audited
				// (audit_merge calls rebuild, which panics on a broken step rule).
				// At Visit::Capped, distinct is already at the cap, so count as Merged.
				debug_assert!(!matches!(key, Some(Projected::Capped(_, None))));
				if let Some(Projected::Capped(token, _)) = key {
					self.evaluator
						.key
						.expect("capped key")
						.discard(keys.unwrap_or(&mut self.scratch.keys), token);
				}

				if matches!(visit, Visit::Capped { .. }) {
					Place::Merged
				} else {
					Place::Admitted(None)
				}
			} else {
				self.admit(turn, parent, event, visit, key, keys)
			};
			self.count(turn, place);
			match verdict {
				Verdict::Disabled => unreachable!("handled above"),
				Verdict::Broken(hit) if !matches!(place, Place::Beyond) => {
					// Probing, a child extended ahead may break a rule after the first that did.
					self.pending.get_or_insert_with(|| (hit, self.path.clone()));
				}
				Verdict::Accepted(holding) if !matches!(place, Place::Beyond) => {
					self.reach(&holding)?;
					if turn.keep
						&& visit != Visit::Probe
						&& let Place::Admitted(path) = place
					{
						let Ok(parent) = u32::try_from(parent) else {
							panic!("more than 2^32 histories kept to extend");
						};
						match offers {
							Some(offers) => self.next.offers.extend(offers),
							None => self.next.offers.append(&mut self.scratch.offered),
						}
						self.next.finish(quiet);
						self.nodes.push(Node {
							parent,
							event: event.clone(),
						});
						if let Some(trail) = &mut self.trail {
							trail.nodes.push(path.expect("admitted keyed history path"));
						}
					}
				}
				// Only a child extended ahead was checked past a bound.
				_ => {}
			}
			self.path.pop();
			if self.exceeded.is_some() || self.pending.is_some() {
				break;
			}
		}
		if enabled {
			return ControlFlow::Continue(());
		}
		self.settle(state, quiet, settled, panic, goal_panic)
	}

	/// Count the accepted history at hand.
	fn count(&mut self, turn: Turn, place: Place) {
		self.stats.generated += 1;
		match place {
			Place::Admitted(_) => {
				self.stats.distinct += 1;
				self.stats.depth = turn.length;
			}
			Place::Merged => {}
			Place::Beyond => {
				self.exceeded.get_or_insert_with(|| {
					let bound = match self.histories {
						Some(n) if self.stats.distinct >= n => Bound::Histories(n),
						_ => Bound::Depth(self.depth),
					};
					(bound, self.path.clone())
				});
			}
		}
	}

	/// Look up the `key` of the history at hand, which extends `parent` by `event`, admitting it if it
	/// is new and the bound has room. An audit compares it with the history it merges into.
	fn admit(
		&mut self,
		turn: Turn,
		parent: usize,
		event: &H::Event,
		visit: Visit,
		key: Option<Projected>,
		keys: Option<&mut key::Candidates>,
	) -> Place {
		let token = match key {
			Some(Projected::Admitted(true)) => return Place::Admitted(None),
			Some(Projected::Admitted(false)) => return Place::Merged,
			Some(Projected::Capped(token, path)) => {
				if self.evaluator.audit
					&& let Some(path) = path
				{
					self.audit_merge(turn.length, &self.path, true, path);
				}
				self.evaluator
					.key
					.expect("capped key")
					.discard(keys.unwrap_or(&mut self.scratch.keys), token);
				return if path.is_some() { Place::Merged } else { Place::Beyond };
			}
			Some(Projected::Waiting(token)) => {
				assert!(
					!matches!(visit, Visit::Capped { .. }),
					"worker batch crossed the history cap"
				);
				token
			}
			None => {
				assert!(
					!matches!(visit, Visit::Capped { .. }),
					"accepted capped child must carry a projected key"
				);
				return Place::Admitted(None);
			}
		};
		let Evaluator {
			audit, audit_merges, ..
		} = *self.evaluator;
		let key = self.evaluator.key.expect("projected key");
		let admission = blame(
			|| {
				key.admit(
					keys.unwrap_or(&mut self.scratch.keys),
					token,
					turn.length,
					self.per_depth_keys,
					audit,
					audit_merges,
				)
			},
			|| context("history key equality", &self.path, None),
		)
		.unwrap_or_else(|limit| panic!("{limit}"));
		if let Some(representative) = admission.audit_representative {
			if self.reduced && self.histories.is_some() && turn.keep && turn.length < self.depth {
				let trail = self.trail.as_mut().expect("key paths");
				let parent = if parent == 0 { 0 } else { trail.nodes[parent - 1] };
				let actual = trail.paths.push(parent, event.clone());
				trail.deferred.push((actual, representative));
			} else {
				self.audit_merge(turn.length, &self.path, false, representative);
			}
		}
		if self.reduced {
			if admission.entry.is_none() {
				return Place::Merged;
			}
			// All shards together must respect the same limit as a single table.
			assert!(
				u32::try_from(self.stats.distinct).is_ok(),
				"more than 2^32 history keys"
			);
		}
		Place::Admitted(self.trail.as_mut().map(|trail| {
			let parent = if parent == 0 { 0 } else { trail.nodes[parent - 1] };
			let path = trail.paths.push(parent, event.clone());
			if let Some(entry) = admission.entry {
				key.set_path(entry, path);
			}
			path
		}))
	}

	fn audit_deferred(&mut self, early: bool) -> Option<Outcome<H::Event, D::Hit>> {
		let trail = self.trail.as_ref()?;
		// An early witness can interrupt a level before it joins levels.
		let stats = Stats {
			depth: self.levels.len() - 1,
			..self.stats
		};
		let capped = early || self.histories == Some(stats.distinct);
		let mut path = Vec::new();
		for (i, &(actual, representative)) in trail.deferred.iter().enumerate() {
			trail.paths.write(actual, &mut path);
			if i.is_multiple_of(POLL) && self.progress.is_set() && self.progress.explore(stats, &self.levels) {
				return Some(self.exceed(Bound::Stopped, stats, path));
			}
			self.audit_merge(path.len(), &path, capped, representative);
		}
		None
	}

	/// Apply the later history's horizon to both paths. At up_to the leaf
	/// has no offers. At max_depth one more offer can settle terminality.
	fn audit_merge(&self, length: usize, actual: &[H::Event], capped: bool, representative: u32) {
		let mut path = Vec::new();
		let trail = self.trail.as_ref().expect("key paths");
		trail.paths.write(representative, &mut path);
		if length == self.last {
			return self.evaluator.audit_leaf_goals(actual, &path);
		}
		// Full audits already extend both paths and count this history too.
		let fills = !self.reduced && self.histories == Some(self.stats.distinct + 1);
		let visit = |depth| {
			if depth == self.depth || fills {
				Visit::Probe
			} else if capped {
				Visit::Capped {
					per_depth: self.per_depth_keys,
					keep: false,
				}
			} else {
				Visit::Check
			}
		};
		let child = (self.reduced && length + 1 < self.last).then(|| visit(length + 1));
		self.evaluator.audit_merge(actual, &path, visit(length), child);
	}

	/// Settle the history at hand, which is terminal, where the search checks quiet rules or goals.
	/// Its live `state`, and what settling it `early` or `ahead` found, are used where they are known.
	fn settle(
		&mut self,
		state: Option<H::State>,
		early: Option<BufferedQuiet<D::Hit>>,
		ahead: Option<Settled<D::Hit>>,
		panic: Option<Payload>,
		goal_panic: Option<GoalPanic>,
	) -> Flow<H::Event, D::Hit> {
		self.stats.quiet += 1;
		if !self.evaluator.settles {
			return ControlFlow::Continue(());
		}
		self.raise(goal_panic);
		let early = match early {
			Some(BufferedQuiet::Settled(settled)) => Some(settled),
			Some(BufferedQuiet::Panic(payload)) => resume_unwind(payload),
			Some(BufferedQuiet::GoalPanic(panic)) => {
				let (settled, (goal, payload)) = *panic;
				self.raise(Some((goal, payload)));
				let settled = self.evaluator.settle_after(goal, &self.path, settled, &self.hits);
				Some(settled.unwrap_or_else(|(_, payload)| resume_unwind(payload)))
			}
			None => None,
		};
		let (verdict, holding) = early.or(ahead).unwrap_or_else(|| {
			if let Some(payload) = panic {
				resume_unwind(payload);
			}
			let settled = self.evaluator.settle(&self.path, state.as_ref(), &self.hits);
			// Dropped before unwinding, as its drop may panic too.
			drop(state);
			settled.unwrap_or_else(|(_, payload)| resume_unwind(payload))
		});
		if let Err(hit) = verdict {
			return self.hit(hit);
		}
		self.reach(&holding)
	}

	/// Resume a goal's panic, unless the goal was reached first, so that one thread would not ask it.
	fn raise(&self, panic: Option<GoalPanic>) {
		if let Some((goal, payload)) = panic
			&& (self.evaluator.audit || self.hits[goal].is_none())
		{
			resume_unwind(payload);
		}
	}

	/// Record the history at hand as the witness of each goal in `holding` without one. Histories are
	/// evaluated, and terminal ones confirmed, shortest first in the order they are offered, so a
	/// goal's first witness is the one to keep.
	fn reach(&mut self, holding: &[usize]) -> Flow<H::Event, D::Hit> {
		for &goal in holding {
			self.hits[goal].get_or_insert_with(|| self.path.clone());
		}
		match self.evaluator.found() {
			Some(hit) if !holding.is_empty() => self.hit(hit),
			_ => ControlFlow::Continue(()),
		}
	}

	/// End the search at the history at hand.
	fn hit(&mut self, hit: D::Hit) -> Flow<H::Event, D::Hit> {
		ControlFlow::Break(Outcome::Hit(hit, self.stats, std::mem::take(&mut self.path)))
	}

	/// End the search by `bound` at `trace`, or at the witness a deferred find already holds.
	fn exceed(&mut self, bound: Bound, stats: Stats, trace: Vec<H::Event>) -> Outcome<H::Event, D::Hit> {
		if self.evaluator.defer_find
			&& let Some(events) = self.hits.iter_mut().find_map(Option::take)
		{
			let hit = self.evaluator.mode.found().expect("deferred find has a hit");
			return Outcome::Hit(hit, stats, events);
		}
		Outcome::Exceeded(Box::new(Exceeded {
			bound,
			stats,
			levels: std::mem::take(&mut self.levels),
			trace,
		}))
	}

	/// The outcome once no level is left.
	fn finish(mut self) -> Outcome<H::Event, D::Hit> {
		if let Some(stop) = self.audit_deferred(false) {
			return stop;
		}
		match self.exceeded.take() {
			Some((bound, trace)) => self.exceed(bound, self.stats, trace),
			None => Outcome::Complete(self.stats, self.hits),
		}
	}
}

/// Extending a parent replays each child, and settling a terminal one replays it, which may be all a
/// level does.
fn replayed(stats: &Stats) -> usize {
	stats.generated + stats.refused + stats.quiet
}

/// Keep first occurrences in order. `Event` only requires `Eq`, so each offer scans its
/// prefix linearly and a parent with all distinct offers takes quadratic time.
pub(super) fn distinct<E: Eq>(offers: &[E]) -> impl Iterator<Item = &E> {
	offers
		.iter()
		.enumerate()
		.filter(|&(position, event)| !offers[..position].contains(event))
		.map(|(_, event)| event)
}

/// Write the events of `history`, an index as in [`Node`], over `path`.
pub(super) fn write_path<E: Clone>(nodes: &[Node<E>], history: usize, path: &mut Vec<E>) {
	path.clear();
	let mut at = history;
	while at != 0 {
		let node = &nodes[at - 1];
		path.push(node.event.clone());
		at = node.parent as usize;
	}
	path.reverse();
}

/// What a level's `slot`th parent offers, of every parent's `offers` ending at `ends`.
pub(super) fn offered<'a, E>(offers: &'a [E], ends: &[u32], slot: usize) -> &'a [E] {
	let start = if slot == 0 { 0 } else { ends[slot - 1] as usize };
	&offers[start..ends[slot] as usize]
}
