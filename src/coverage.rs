//! Named goals share the rule search. Only a complete pass can establish absence.

use std::borrow::Cow;
use std::cell::LazyCell;
use std::fmt;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};

use super::*;
use crate::progress::Hook;
use crate::search::{At, End, Names, Node, ReplayLimit, What, path};
use crate::step::Taken;

/// A shortest path to a named goal.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Witness<W> {
	/// The registered name.
	pub name: Cow<'static, str>,
	/// The first shortest trace or event sequence in offer order.
	pub path: W,
}

/// A goal reached by a search that missed others.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Reached {
	/// The registered name.
	pub name: Cow<'static, str>,
	/// The events in its shortest witness.
	pub depth: usize,
}

/// A complete search passed all rules but missed goals.
#[derive(Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Uncovered {
	/// Counts from the complete search.
	pub stats: Stats,
	/// All missing goal names in registration order.
	pub missing: Vec<Cow<'static, str>>,
	/// The goals reached, in registration order.
	pub reached: Vec<Reached>,
}

impl fmt::Display for Uncovered {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		let Stats {
			distinct, depth, quiet, ..
		} = self.stats;
		let missing = &self.missing;
		write!(
			f,
			"uncovered goals {missing:?} after {distinct} distinct (depth {depth}, {quiet} quiet)"
		)?;
		for (i, Reached { name, depth }) in self.reached.iter().enumerate() {
			let lead = if i == 0 { "; reached:" } else { "," };
			write!(f, "{lead} {name:?} (depth {depth})")?;
		}
		Ok(())
	}
}

/// The same text as `Display`.
impl fmt::Debug for Uncovered {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		fmt::Display::fmt(self, f)
	}
}

impl std::error::Error for Uncovered {}

type Witnesses<M> = Vec<Witness<Trace<M>>>;

/// A passing search: every rule held and every registered goal was reached.
///
/// The counts are ready at once. The first [`witness`](Report::witness) read replays the
/// witnesses of all goals together and keeps them, so a report whose witnesses go unread
/// never searches again.
///
/// ```
/// use std::cell::Cell;
///
/// use klaw::{Disabled, Machine, Step};
///
/// #[derive(Clone, Debug, PartialEq, Eq, Hash)]
/// struct Toggle(bool);
///
/// impl Machine for Toggle {
///     type Event = ();
///
///     fn events(&self, out: &mut Vec<()>) {
///         out.push(());
///     }
///
///     fn step(&self, (): (), cx: &mut Step<'_, Self>) -> Result<(), Disabled> {
///         cx.mutate().0 = !self.0;
///         Ok(())
///     }
/// }
///
/// let asked = Cell::new(0);
/// let report = klaw::checker(Toggle(false))
///     .cover("on", |t| {
///         asked.set(asked.get() + 1);
///         t.0
///     })
///     .cover_step("off again", |before, (), after| before.0 && !after.0)
///     .check()
///     .unwrap();
/// assert_eq!((report.stats.distinct, asked.get()), (2, 2));
/// assert_eq!(report.witness("off again").unwrap().events.len(), 2);
/// ```
#[non_exhaustive]
pub struct Report<'a, M: Machine> {
	/// Counts from the complete search, excluding witness replay.
	pub stats: Stats,
	/// The goals' names in registration order.
	goals: Vec<Cow<'static, str>>,
	/// Their witnesses in the same order.
	witnesses: LazyCell<Witnesses<M>, Box<dyn FnOnce() -> Witnesses<M> + 'a>>,
}

impl<'a, M: Machine + 'a> Report<'a, M> {
	pub(crate) fn new(
		stats: Stats,
		goals: Vec<Cow<'static, str>>,
		replay: impl FnOnce() -> Vec<Trace<M>> + 'a,
	) -> Self {
		let names = goals.clone();
		// Without goals, free what a replay would need now.
		let witnesses: Box<dyn FnOnce() -> Witnesses<M> + 'a> = if goals.is_empty() {
			Box::new(Vec::new)
		} else {
			Box::new(move || {
				(names.into_iter().zip(replay()))
					.map(|(name, path)| Witness { name, path })
					.collect()
			})
		};
		Self {
			stats,
			goals,
			witnesses: LazyCell::new(witnesses),
		}
	}
}

impl<M: Machine> Report<'_, M> {
	/// The first shortest trace to a goal in offer order, or `None` if no goal has the name.
	///
	/// # Panics
	///
	/// As for [`witnesses`](Report::witnesses).
	pub fn witness(&self, name: &str) -> Option<&Trace<M>> {
		let index = self.goals.iter().position(|goal| *goal == name)?;
		Some(&self.witnesses()[index].path)
	}

	/// One shortest witness per goal, in registration order.
	///
	/// After [`check`](Checker::check), the first call searches again, on the threads the check
	/// ran on, up to the deepest witness. After [`live`](Checker::live) or
	/// [`properties`](Checker::properties), it only replays each witness's events.
	///
	/// # Panics
	///
	/// If the replay disagrees with the first search, because the model or a goal is not
	/// deterministic or a goal answers differently for states sharing a key.
	pub fn witnesses(&self) -> &[Witness<Trace<M>>] {
		&self.witnesses
	}
}

/// Shows the counts and goal names, replaying nothing.
impl<M: Machine> fmt::Debug for Report<'_, M> {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.debug_struct("Report")
			.field("stats", &self.stats)
			.field("goals", &self.goals)
			.finish_non_exhaustive()
	}
}

/// What a search asks goals about: each state it expands and each enabled step out of one,
/// steps into visited states included.
pub(crate) enum Offer<'s, M: Machine> {
	State {
		state: &'s M,
		quiet: bool,
	},
	Step {
		before: &'s M,
		event: &'s M::Event,
		after: &'s M,
	},
}

impl<'s, M: Machine> Offer<'s, M> {
	pub(crate) fn step(before: &'s M, event: &'s M::Event, after: &'s M) -> Self {
		Self::Step { before, event, after }
	}

	/// The trace's end where this is in, or steps out of, state `index`.
	pub(crate) fn end(&self, index: u32) -> End<M> {
		let (state, last) = match *self {
			Self::State { state, .. } => (state, None),
			Self::Step { before, event, .. } => (before, Some(event)),
		};
		End {
			index,
			state: state.clone(),
			last: last.cloned(),
		}
	}
}

/// A goal on any state.
pub(crate) fn state<M: Machine>(pred: impl Fn(&M) -> bool) -> impl Fn(&Offer<'_, M>) -> bool {
	move |offer| matches!(offer, Offer::State { state, .. } if pred(state))
}

/// A goal on a state where no event is enabled.
pub(crate) fn quiet<M: Machine>(pred: impl Fn(&M) -> bool) -> impl Fn(&Offer<'_, M>) -> bool {
	move |offer| matches!(offer, Offer::State { state, quiet: true } if pred(state))
}

/// A goal on an enabled step.
pub(crate) fn step<M: Machine>(pred: impl Fn(&M, &M::Event, &M) -> bool) -> impl Fn(&Offer<'_, M>) -> bool {
	move |offer| matches!(offer, Offer::Step { before, event, after } if pred(before, event, after))
}

/// The goals of a search on one thread.
pub(crate) type Local<'a, M> = dyn Fn(&Offer<'_, M>) -> bool + 'a;
/// The goals of a search on several.
pub(crate) type Shared<'a, M> = dyn Fn(&Offer<'_, M>) -> bool + Sync + 'a;

/// Named predicates in registration order, and the positions of those [added](Goals::add_step) as
/// asked only of steps.
pub(crate) struct Goals<P: ?Sized>(pub(crate) Vec<(Cow<'static, str>, Box<P>)>, Vec<usize>);

impl<P: ?Sized> Default for Goals<P> {
	fn default() -> Self {
		Self(Vec::new(), Vec::new())
	}
}

impl<P: ?Sized> Goals<P> {
	pub(crate) fn add(&mut self, name: impl Into<Cow<'static, str>>, pred: Box<P>) {
		let name = name.into();
		assert!(
			!self.0.iter().any(|(n, _)| *n == name),
			"duplicate coverage goal {name:?}"
		);
		self.0.push((name, pred));
	}

	/// As [`add`](Goals::add), for a goal only a step can reach, so a search on several threads
	/// can tell when no step need be offered.
	fn add_step(&mut self, name: impl Into<Cow<'static, str>>, pred: Box<P>) {
		self.add(name, pred);
		self.1.push(self.0.len() - 1);
	}

	pub(crate) fn is_empty(&self) -> bool {
		self.0.is_empty()
	}

	pub(crate) fn names(&self) -> Vec<Cow<'static, str>> {
		self.0.iter().map(|(name, _)| name.clone()).collect()
	}
}

impl<P: ?Sized> Goals<P> {
	/// No goal reached yet.
	fn unreached(&self) -> Depths {
		self.0.iter().map(|_| OnceLock::new()).collect()
	}

	/// Note each goal first reached by `offer`, `depth` events in, and in `at` each asked.
	fn observe<M: Machine>(&self, depths: &Depths, offer: &Offer<'_, M>, depth: usize, at: Option<&At>)
	where
		P: Fn(&Offer<'_, M>) -> bool,
	{
		for (i, ((_, goal), reached)) in self.0.iter().zip(depths).enumerate() {
			if reached.get().is_none() && ask(i, goal, offer, at) {
				reached.set(depth).expect("unreached");
			}
		}
	}
}

/// Whether the goal at `index` holds of `offer`, noting in `at`, which only a search on one thread has,
/// that it is asked.
pub(crate) fn ask<M: Machine, P: Fn(&Offer<'_, M>) -> bool + ?Sized>(
	index: usize,
	holds: &P,
	offer: &Offer<'_, M>,
	at: Option<&At>,
) -> bool {
	if let Some(at) = at {
		at.what.set(What::Goal(Some(index)));
	}
	holds(offer)
}

/// The events in each goal's shortest witness, once reached. Even parallel workers finish a
/// whole level before expanding a deeper state, so the first depth set is the least.
type Depths = Vec<OnceLock<usize>>;

impl<P: ?Sized> Goals<P> {
	/// Collect depths in registration order. Only a failed check needs names for the error.
	pub(crate) fn require<T>(
		&self,
		stats: Stats,
		depths: impl ExactSizeIterator<Item = Option<usize>> + Clone,
	) -> Result<Vec<usize>, Error<T>> {
		assert_eq!(depths.len(), self.0.len());
		if let Some(all) = depths.clone().collect() {
			return Ok(all);
		}
		let mut missing = Vec::new();
		let mut reached = Vec::new();
		for ((name, _), depth) in self.0.iter().zip(depths) {
			let name = name.clone();
			match depth {
				Some(depth) => reached.push(Reached { name, depth }),
				None => missing.push(name),
			}
		}
		Err(Error::Uncovered(Box::new(Uncovered {
			stats,
			missing,
			reached,
		})))
	}
}

impl<'a, M: Machine + 'a, C> Checker<'a, M, Full, C> {
	/// Require a state `pred` holds in, on a [`check`](Checker::check),
	/// [`live`](Checker::live), or [`properties`](Checker::properties) run. A broken rule or exceeded bound takes precedence over a
	/// missing goal.
	///
	/// Goals must be deterministic and answer alike for states sharing a
	/// [`canonical`](Checker::canonical) or [`quotient`](Checker::quotient) key. They see only states that keep the invariant.
	///
	/// Goals here may borrow anything, such as a `Cell`. For a search on several threads, call
	/// [`parallel`](Checker::parallel) or [`threads`](Checker::threads) first, after which they
	/// must be `Sync`.
	///
	/// # Panics
	///
	/// If the name is already registered.
	pub fn cover(mut self, name: impl Into<Cow<'static, str>>, pred: impl Fn(&M) -> bool + 'a) -> Self {
		self.goals.add(name, Box::new(state(pred)));
		self
	}

	/// As [`cover`](Checker::cover), for a state where no event is enabled. The goal passes only
	/// where [`quiet`](Machine::quiet) accepts such a state.
	pub fn cover_quiet(mut self, name: impl Into<Cow<'static, str>>, pred: impl Fn(&M) -> bool + 'a) -> Self {
		self.goals.add(name, Box::new(quiet(pred)));
		self
	}

	/// As [`cover`](Checker::cover), for an enabled step, given the state it leaves, its event,
	/// and the state it reaches. Its witness ends with that event. Steps into already visited
	/// states count, so a model need not record in its state that a step was taken.
	pub fn cover_step(
		mut self,
		name: impl Into<Cow<'static, str>>,
		pred: impl Fn(&M, &M::Event, &M) -> bool + 'a,
	) -> Self {
		self.goals.add(name, Box::new(step(pred)));
		self
	}
}

impl<'a, M: Machine + 'a, C> Checker<'a, M, Parallel, C> {
	/// As [`cover`](Checker::cover) on one thread, with a goal the threads can share.
	///
	/// ```compile_fail,E0277
	/// # use klaw::{Disabled, Machine, Step};
	/// # #[derive(Clone, PartialEq, Eq, Hash)]
	/// # struct Idle;
	/// # impl Machine for Idle {
	/// #     type Event = ();
	/// #     fn events(&self, _: &mut Vec<()>) {}
	/// #     fn step(&self, (): (), _: &mut Step<'_, Self>) -> Result<(), Disabled> {
	/// #         Err(Disabled)
	/// #     }
	/// # }
	/// let asked = std::cell::Cell::new(false);
	/// let _ = klaw::checker(Idle).parallel().cover("asked", |_| asked.replace(true));
	/// ```
	///
	/// # Panics
	///
	/// If the name is already registered.
	pub fn cover(mut self, name: impl Into<Cow<'static, str>>, pred: impl Fn(&M) -> bool + Sync + 'a) -> Self {
		self.shared.add(name, Box::new(state(pred)));
		self
	}

	/// As [`cover_quiet`](Checker::cover_quiet) on one thread, with a goal the threads can share.
	pub fn cover_quiet(mut self, name: impl Into<Cow<'static, str>>, pred: impl Fn(&M) -> bool + Sync + 'a) -> Self {
		self.shared.add(name, Box::new(quiet(pred)));
		self
	}

	/// As [`cover_step`](Checker::cover_step) on one thread, with a goal the threads can share.
	pub fn cover_step(
		mut self,
		name: impl Into<Cow<'static, str>>,
		pred: impl Fn(&M, &M::Event, &M) -> bool + Sync + 'a,
	) -> Self {
		self.shared.add_step(name, Box::new(step(pred)));
		self
	}
}

impl<'a, M: Machine + 'a, C: Canonical<M> + 'a> Checker<'a, M, Full, C> {
	/// Visit every reachable state, checking every rule, and stop at the first broken one.
	/// A pass also requires every [`cover`](Checker::cover) goal, and its [`Report`] replays
	/// their witnesses only if asked.
	///
	/// A passing check keeps no path to any state. One that stops searches again up to where
	/// it stopped, keeping each state's way in, to replay the trace.
	///
	/// # Panics
	///
	/// If [`step`](Machine::step) acts on an event it refuses, or if the second
	/// search or the replay ends somewhere else because [`events`](Machine::events) or `step`
	/// is not deterministic.
	///
	/// If the model or a goal panics, such as by a `debug_assert!`, again with a `String` naming
	/// the events reaching the panic, breadth first, before the original message. A payload that
	/// is not a string is resumed after printing them. The model must be deterministic for the
	/// events to be named, since only a second search keeps them.
	pub fn check(mut self) -> Result<Report<'a, M>, Error<Trace<M>>> {
		self.validate(true, &self.goals.0, None);
		let mut progress = std::mem::take(&mut self.progress);
		let depths = self.goals.unreached();
		let observe = |offer: &Offer<'_, M>, depth, at: Option<&At>| self.goals.observe(&depths, offer, depth, at);
		let stats = self.safety(
			(!self.goals.is_empty()).then_some(observe),
			Names {
				goal: &|i| &self.goals.0[i].0,
				..Names::NONE
			},
			&mut progress,
		)?;
		let depths = self
			.goals
			.require(stats, depths.iter().map(|depth| depth.get().copied()))?;
		Ok(Report::new(stats, self.goals.names(), move || self.witnesses(&depths)))
	}
}

impl<'a, M: Machine + 'a, C: Canonical<M> + 'a> Checker<'a, M, Full, C> {
	/// Search again for each goal's witness, given the events in each.
	fn witnesses(&self, depths: &[usize]) -> Vec<Trace<M>> {
		let first = First::new(&self.goals, depths);
		let mut nodes = Vec::new();
		let run = self.run(Find).until(first.limit());
		matching!(self.fingerprint, K => {
			run.search(
				Some(|offer: &Offer<'_, M>, depth, index, at: Option<&At>| first.observe(offer, depth, index, at)),
				Names { goal: &|i| &self.goals.0[i].0, ..Names::NONE },
				&mut Visited::<C::Key, K>::default(),
				&mut nodes,
				&mut Hook::default(),
			)
		});
		first.traces(&self.init, &nodes)
	}
}

/// A search for where each goal is first reached, given how many events in.
pub(crate) struct First<'g, P: ?Sized> {
	goals: &'g Goals<P>,
	depths: &'g [usize],
	/// The index of the first state found so far that each goal holds in, or on a step out of;
	/// [`UNSEEN`] before.
	indices: Vec<AtomicU64>,
}

/// Past every index.
const UNSEEN: u64 = u64::MAX;

impl<'g, P: ?Sized> First<'g, P> {
	fn new(goals: &'g Goals<P>, depths: &'g [usize]) -> Self {
		Self {
			goals,
			depths,
			indices: depths.iter().map(|_| AtomicU64::new(UNSEEN)).collect(),
		}
	}

	/// Every goal's, already found by a search at `depths` and in or out of the states `indices`.
	pub(crate) fn found(goals: &'g Goals<P>, depths: &'g [usize], indices: Vec<AtomicU64>) -> Self {
		Self { goals, depths, indices }
	}

	/// How far to search.
	fn limit(&self) -> ReplayLimit {
		ReplayLimit::Coverage(*self.depths.iter().max().expect("only goals have witnesses"))
	}

	/// Note the goals `offer`, `depth` events in and in or out of state `index`, reaches, and
	/// return whether no later state can reach any first. Several threads may each offer a level's
	/// states in any order. Note in `at` each goal asked.
	fn observe<M: Machine>(&self, offer: &Offer<'_, M>, depth: usize, index: u32, at: Option<&At>) -> bool
	where
		P: Fn(&Offer<'_, M>) -> bool,
	{
		let index = u64::from(index);
		let mut last = true;
		let goals = self.goals.0.iter().zip(self.depths).zip(&self.indices);
		for (i, (((_, goal), expected), first)) in goals.enumerate() {
			if first.load(Ordering::Relaxed) <= index {
				continue;
			}
			if *expected == depth && ask(i, goal, offer, at) {
				first.fetch_min(index, Ordering::Relaxed);
			} else {
				last = false;
			}
		}
		last
	}

	/// Each goal's witness, along `nodes`.
	pub(crate) fn traces<M: Machine>(self, init: &M, nodes: &[Node]) -> Vec<Trace<M>>
	where
		P: Fn(&Offer<'_, M>) -> bool,
	{
		(self.goals.0.iter().zip(self.depths).zip(self.indices))
			.map(|(((name, holds), &depth), index)| {
				let changed = || -> ! {
					panic!(
						"coverage changed for {name:?} during replay: check determinism and whether the \
						 goal agrees on states sharing a key"
					)
				};
				let Ok(index) = u32::try_from(index.into_inner()) else {
					changed();
				};
				let (mut events, state) = path(init, nodes, index);
				let mut offered = Vec::new();
				state.events(&mut offered);
				let mut spare = None;
				if events.len() < depth {
					// A step's goal, first held on one of this state's.
					let last = offered.into_iter().find(|event| {
						Taken::new(&state, event, &mut spare, None)
							.is_ok_and(|taken| holds(&Offer::step(&state, event, taken.next.unwrap_or(&state))))
					});
					events.push(last.unwrap_or_else(|| changed()));
				} else {
					// A state's goal, which the replay misses if it strayed from the search's path.
					let quiet = (offered.iter()).all(|event| Taken::new(&state, event, &mut spare, None).is_err());
					if !holds(&Offer::State { state: &state, quiet }) {
						changed();
					}
				}
				Trace {
					init: init.clone(),
					events,
				}
			})
			.collect()
	}
}

/// Where the goals of a check on several threads are first reached, found by two passes.
///
/// One thread asks no goal again once it is reached, so a goal that panics on a later state
/// stops nothing. Threads reach a level's states in any order, so the first pass asks of the
/// whole level each goal is reached in, and a panic there starts the second, which knows the
/// order.
pub(crate) struct Seen<'g, P: ?Sized> {
	goals: &'g Goals<P>,
	depths: Depths,
	/// As [`First::indices`], in the second pass.
	indices: Vec<AtomicU64>,
}

/// Where a search first reached every goal.
pub(crate) struct Reaches {
	/// The events to each.
	pub(crate) depths: Vec<usize>,
	/// As [`First::indices`].
	pub(crate) indices: Vec<AtomicU64>,
}

impl<'g, P: ?Sized> Seen<'g, P> {
	/// Where the goals were reached in a complete search that covered `stats`, always given
	/// indices, or `Err` if some were not.
	pub(crate) fn finish<T>(self, stats: Stats) -> Result<Reaches, Error<T>> {
		let depths = self
			.goals
			.require(stats, self.depths.iter().map(|depth| depth.get().copied()))?;
		Ok(Reaches {
			depths,
			indices: self.indices,
		})
	}

	pub(crate) fn new(goals: &'g Goals<P>) -> Self {
		Self {
			goals,
			depths: goals.unreached(),
			indices: goals.0.iter().map(|_| AtomicU64::new(UNSEEN)).collect(),
		}
	}

	/// Whether, before a level is expanded, some goal on a step is yet to be reached, so the
	/// level's steps must be offered: in the second pass if `again`, or else in the first.
	pub(crate) fn steps(&self, again: bool) -> bool {
		self.goals.1.iter().any(|&goal| match again {
			false => self.depths[goal].get().is_none(),
			true => self.indices[goal].load(Ordering::Relaxed) == UNSEEN,
		})
	}

	/// Note each goal reached by `offer`, `depth` events in, and in the second pass in or out of
	/// state `index`. Note in `at` each goal asked.
	pub(crate) fn observe<M: Machine>(&self, offer: &Offer<'_, M>, depth: usize, index: Option<u32>, at: Option<&At>)
	where
		P: Fn(&Offer<'_, M>) -> bool,
	{
		let goals = self.goals.0.iter().zip(&self.depths).zip(&self.indices);
		for (i, (((_, goal), reached), first)) in goals.enumerate() {
			let open = match index {
				None => reached.get().is_none_or(|&reached| reached == depth),
				Some(index) => u64::from(index) < first.load(Ordering::Relaxed),
			};
			if open && ask(i, goal, offer, at) {
				// Another thread may have set it, in this level, so to this depth.
				let _ = reached.set(depth);
				if let Some(index) = index {
					first.fetch_min(index.into(), Ordering::Relaxed);
				}
			}
		}
	}
}

impl<'a, M, C> Checker<'a, M, Parallel, C>
where
	M: Machine + Send + Sync + 'a,
	C: Canonical<M> + Sync + 'a,
	C::Key: Send,
{
	/// As [`check`](Checker::check) on one thread, on the [threads](Checker::threads) set.
	/// Its [`Report`] replays witnesses on them too.
	///
	/// # Panics
	///
	/// As on one thread, or if the second search finds no verdict where the first stopped,
	/// because [`events`](Machine::events) or [`step`](Machine::step) is not
	/// deterministic, or `Hash` skips a field that `Eq` compares under
	/// [`fingerprint`](Checker::fingerprint). Unlike on one thread, it does
	/// not check that the second search stops for the same reason as the first.
	pub fn check(self) -> Result<Report<'a, M>, Error<Trace<M>>> {
		let goals = &self.shared;
		self.validate(true, &goals.0, None);
		let seen = Seen::new(goals);
		let stats = self.safety(
			|offer, depth, index, at| seen.observe(offer, depth, index, at),
			Names {
				goal: &|i| &goals.0[i].0,
				..Names::NONE
			},
			|again| seen.steps(again),
		)?;
		let depths = seen.finish(stats)?.depths;
		Ok(Report::new(stats, goals.names(), move || self.witnesses(&depths)))
	}

	/// As [`witnesses`](Checker::witnesses) on one thread.
	fn witnesses(&self, depths: &[usize]) -> Vec<Trace<M>> {
		let first = First::new(&self.shared, depths);
		let mut nodes = Vec::new();
		let run = self.run(Find).until(first.limit());
		let goal = |offer: &Offer<'_, M>, depth, index, at: Option<&At>| first.observe(offer, depth, index, at);
		let names = Names {
			goal: &|i| &self.shared.0[i].0,
			..Names::NONE
		};
		matching!(self.fingerprint, K => run.record::<K>(self.searches, &goal, names, |_| false, &mut nodes));
		first.traces(&self.init, &nodes)
	}
}

#[cfg(test)]
mod test;
