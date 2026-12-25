//! Named goals share the rule search. Only a complete pass can establish absence.

use std::cell::LazyCell;
use std::fmt;
use std::sync::OnceLock;

use super::*;

/// A shortest path to a named goal.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Witness<W> {
	/// The registered name.
	pub name: &'static str,
	/// The first shortest trace or event sequence in offer order.
	pub path: W,
}

/// A goal reached by a search that missed others.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Reached {
	/// The registered name.
	pub name: &'static str,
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
	pub missing: Vec<&'static str>,
	/// The goals reached, in registration order.
	pub reached: Vec<Reached>,
}

impl fmt::Display for Uncovered {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		write!(f, "uncovered goals {:?} after {:?}", self.missing, self.stats)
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
	goals: Vec<&'static str>,
	/// Their witnesses in the same order.
	witnesses: LazyCell<Witnesses<M>, Box<dyn FnOnce() -> Witnesses<M> + 'a>>,
}

impl<'a, M: Machine + 'a> Report<'a, M> {
	pub(crate) fn new(stats: Stats, goals: Vec<&'static str>, replay: impl FnOnce() -> Vec<Trace<M>> + 'a) -> Self {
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
	/// After [`check`](Checker::check), the first call searches again on one thread, up to the
	/// deepest witness. After [`live`](Checker::live) or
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

/// Named predicates in registration order.
pub(crate) struct Goals<P: ?Sized>(pub(crate) Vec<(&'static str, Box<P>)>);

impl<P: ?Sized> Default for Goals<P> {
	fn default() -> Self {
		Self(Vec::new())
	}
}

impl<P: ?Sized> Goals<P> {
	pub(crate) fn add(&mut self, name: &'static str, pred: Box<P>) {
		assert!(
			!self.0.iter().any(|(n, _)| *n == name),
			"duplicate coverage goal {name:?}"
		);
		self.0.push((name, pred));
	}

	pub(crate) fn is_empty(&self) -> bool {
		self.0.is_empty()
	}

	pub(crate) fn names(&self) -> Vec<&'static str> {
		self.0.iter().map(|(name, _)| *name).collect()
	}
}

impl<P: ?Sized> Goals<P> {
	/// No goal reached yet.
	fn unreached(&self) -> Depths {
		self.0.iter().map(|_| OnceLock::new()).collect()
	}

	/// Note each goal first reached by `offer`, `depth` events in.
	fn observe<M: Machine>(&self, depths: &Depths, offer: &Offer<'_, M>, depth: usize)
	where
		P: Fn(&Offer<'_, M>) -> bool,
	{
		for ((_, holds), reached) in self.0.iter().zip(depths) {
			if reached.get().is_none() && holds(offer) {
				// Another thread may have set it, in this level, so to this depth.
				let _ = reached.set(depth);
			}
		}
	}
}

impl<'a, M: Machine> Goals<Shared<'a, M>> {
	fn local(self) -> Goals<Local<'a, M>> {
		Goals(self.0.into_iter().map(|(name, holds)| (name, holds as _)).collect())
	}
}

/// The events in each goal's shortest witness, once reached. Even parallel workers finish a
/// whole level before expanding a deeper state, so the first depth set is the least.
type Depths = Vec<OnceLock<usize>>;

/// Each goal's depth, or the error naming those never reached.
pub(crate) fn require(
	stats: Stats,
	goals: impl IntoIterator<Item = (&'static str, Option<usize>)>,
) -> Result<Vec<usize>, Box<Uncovered>> {
	let mut missing = Vec::new();
	let mut reached = Vec::new();
	for (name, depth) in goals {
		match depth {
			Some(depth) => reached.push(Reached { name, depth }),
			None => missing.push(name),
		}
	}
	if missing.is_empty() {
		Ok(reached.into_iter().map(|goal| goal.depth).collect())
	} else {
		Err(Box::new(Uncovered {
			stats,
			missing,
			reached,
		}))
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
	pub fn cover(mut self, name: &'static str, pred: impl Fn(&M) -> bool + 'a) -> Self {
		self.goals.add(name, Box::new(state(pred)));
		self
	}

	/// As [`cover`](Checker::cover), for a state where no event is enabled. The goal passes only
	/// where [`quiet`](Machine::quiet) accepts such a state.
	pub fn cover_quiet(mut self, name: &'static str, pred: impl Fn(&M) -> bool + 'a) -> Self {
		self.goals.add(name, Box::new(quiet(pred)));
		self
	}

	/// As [`cover`](Checker::cover), for an enabled step, given the state it leaves, its event,
	/// and the state it reaches. Its witness ends with that event. Steps into already visited
	/// states count, so a model need not record in its state that a step was taken.
	pub fn cover_step(mut self, name: &'static str, pred: impl Fn(&M, &M::Event, &M) -> bool + 'a) -> Self {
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
	pub fn cover(mut self, name: &'static str, pred: impl Fn(&M) -> bool + Sync + 'a) -> Self {
		self.shared.add(name, Box::new(state(pred)));
		self
	}

	/// As [`cover_quiet`](Checker::cover_quiet) on one thread, with a goal the threads can share.
	pub fn cover_quiet(mut self, name: &'static str, pred: impl Fn(&M) -> bool + Sync + 'a) -> Self {
		self.shared.add(name, Box::new(quiet(pred)));
		self
	}

	/// As [`cover_step`](Checker::cover_step) on one thread, with a goal the threads can share.
	pub fn cover_step(mut self, name: &'static str, pred: impl Fn(&M, &M::Event, &M) -> bool + Sync + 'a) -> Self {
		// The threads ask before they look the state reached up, so before a new one's invariant.
		let pred =
			move |before: &M, event: &M::Event, after: &M| after.invariant().is_ok() && pred(before, event, after);
		self.shared.add(name, Box::new(step(pred)));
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
	pub fn check(self) -> Result<Report<'a, M>, Error<Trace<M>>> {
		self.validate(true, &self.goals.0, None);
		let depths = self.goals.unreached();
		let stats = self.safety(|offer, depth| self.goals.observe(&depths, offer, depth))?;
		self.report(stats, depths)
	}

	fn report(self, stats: Stats, depths: Depths) -> Result<Report<'a, M>, Error<Trace<M>>> {
		let names = self.goals.names();
		let depths = depths.into_iter().map(OnceLock::into_inner);
		let depths = require(stats, names.iter().copied().zip(depths)).map_err(Error::Uncovered)?;
		Ok(Report::new(stats, names, move || self.witnesses(&depths)))
	}

	/// Search again for each goal's witness, given the events in each.
	fn witnesses(&self, depths: &[usize]) -> Vec<Trace<M>> {
		let goals = &self.goals.0;
		let deepest = *depths.iter().max().expect("only goals have witnesses");
		let mut ends: Vec<Option<End<M>>> = goals.iter().map(|_| None).collect();
		let mut left = goals.len();
		let collect = |offer: &Offer<'_, M>, depth, index| {
			for (((_, holds), expected), end) in goals.iter().zip(depths).zip(&mut ends) {
				if *expected == depth && end.is_none() && holds(offer) {
					*end = Some(offer.end(index));
					left -= 1;
				}
			}
			left == 0
		};
		let mut nodes = Vec::new();
		let run = self.run(Find).until(ReplayLimit::Coverage(deepest));
		matching!(self.fingerprint, K => {
			run.search(collect, &mut Visited::<C::Key, K>::default(), &mut nodes)
		});
		(goals.iter().zip(ends))
			.map(|((name, _), end)| {
				let end = end.unwrap_or_else(|| {
					panic!(
						"coverage changed for {name:?} during replay: check determinism and whether the \
						 goal agrees on states sharing a key"
					)
				});
				trace(&self.init, &nodes, end)
			})
			.collect()
	}
}

impl<'a, M, C> Checker<'a, M, Parallel, C>
where
	M: Machine + Send + Sync + 'a,
	C: Canonical<M> + Sync + 'a,
	C::Key: Send,
{
	/// As [`check`](Checker::check) on one thread, on the [threads](Checker::threads) set.
	/// Witnesses are replayed on one thread.
	///
	/// # Panics
	///
	/// As on one thread, or if the search on one thread finds no verdict where the one on
	/// several stopped, because [`events`](Machine::events) or [`step`](Machine::step) is not
	/// deterministic, or `Hash` skips a field that `Eq` compares under
	/// [`fingerprint`](Checker::fingerprint). Unlike on one thread, it does
	/// not check that the second search stops for the same reason as the first.
	pub fn check(self) -> Result<Report<'a, M>, Error<Trace<M>>> {
		let goals = &self.shared;
		self.validate(true, &goals.0, None);
		let depths = goals.unreached();
		let stats = self.safety(|offer, depth| goals.observe(&depths, offer, depth))?;
		let one = Checker {
			goals: self.shared.local(),
			shared: Goals::default(),
			init: self.init,
			audit: self.audit,
			fingerprint: self.fingerprint,
			bounds: self.bounds,
			searches: Full,
			canonical: self.canonical,
		};
		one.report(stats, depths)
	}
}

#[cfg(test)]
mod test;
