//! Named goals share the rule search. Only a complete pass can establish absence.

use std::borrow::Cow;
use std::fmt;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};

use super::*;
use crate::search::{At, End, Names, Node, What, path, trace};
use crate::step::Taken;

/// A shortest path to a named goal.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Witness<W> {
	/// The registered name.
	pub name: Cow<'static, str>,
	/// A shortest trace or event sequence. Parallel checker runs may choose different ties.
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

/// A passing search: every rule held and every registered goal was reached.
///
/// A [checker](Checker) stores a [trace](Trace) per goal. A [history search](Histories)
/// stores a vector of events per goal. The report owns these paths, so reading one never
/// runs the model or a goal again.
///
/// ```
/// use std::sync::atomic::{AtomicUsize, Ordering};
///
/// use klaw::{Machine, Step};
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
///     fn step(&self, _: &(), cx: Step<'_, Self>) -> klaw::Transition {
///         cx.update(|next| next.0 = !self.0)
///     }
/// }
///
/// let asked = AtomicUsize::new(0);
/// let report = klaw::checker(Toggle(false))
///     .cover("on", |t| {
///         asked.fetch_add(1, Ordering::Relaxed);
///         t.0
///     })
///     .cover_step("off again", |before, (), after| before.0 && !after.0)
///     .check()
///     .unwrap();
/// assert_eq!((report.stats.distinct, asked.load(Ordering::Relaxed)), (2, 2));
/// assert_eq!(report.witness("off again").unwrap().events.len(), 2);
/// ```
#[non_exhaustive]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Report<P> {
	/// Counts from the complete search, excluding witness replay.
	pub stats: Stats,
	witnesses: Vec<Witness<P>>,
}

impl<P> Report<P> {
	/// A shortest path to a goal, or `None` if no goal has the name.
	pub fn witness(&self, name: &str) -> Option<&P> {
		self.witnesses
			.iter()
			.find(|witness| witness.name == name)
			.map(|witness| &witness.path)
	}

	/// One shortest witness per goal, in registration order.
	pub fn witnesses(&self) -> &[Witness<P>] {
		&self.witnesses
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

/// A goal of a search on any number of threads.
pub(crate) type Goal<'a, M> = dyn Fn(&Offer<'_, M>) -> bool + Sync + 'a;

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

	pub(crate) fn has_step_goals(&self) -> bool {
		!self.1.is_empty()
	}

	/// A completed history search already has its paths, in registration order.
	pub(crate) fn histories<E>(self, stats: Stats, hits: Vec<Option<Vec<E>>>) -> Result<Report<Vec<E>>, Error<Vec<E>>> {
		self.require(stats, hits.iter().map(|hit| hit.as_ref().map(Vec::len)))?;
		let witnesses = self
			.0
			.into_iter()
			.zip(hits)
			.map(|((name, _), hit)| Witness {
				name,
				path: hit.expect("all goals reached"),
			})
			.collect();
		Ok(Report { stats, witnesses })
	}
}

/// Whether the goal at `index` holds of `offer`, noting in `at`, which only a search on one thread has,
/// that it is asked.
fn ask<M: Machine, P: Fn(&Offer<'_, M>) -> bool + ?Sized>(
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
	/// Check every goal before spending any work building witnesses.
	fn require<T>(
		&self,
		stats: Stats,
		depths: impl ExactSizeIterator<Item = Option<usize>> + Clone,
	) -> Result<(), Error<T>> {
		assert_eq!(depths.len(), self.0.len());
		if depths.clone().all(|depth| depth.is_some()) {
			return Ok(());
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

impl<'a, M: Machine + 'a, S, C, A, G, P> Checker<'a, M, S, C, A, G, P> {
	/// Require a state `pred` holds in, on a [`check`](Checker::check),
	/// [`live`](Checker::live), or [`properties`](Checker::properties) run. A broken rule, exceeded
	/// bound, broken property or [`Error::Vacuous`] takes precedence over a missing goal.
	///
	/// Goals must be deterministic and answer alike for states sharing a
	/// [`canonical`](Checker::canonical) or [`quotient`](Checker::quotient) key. They see only states that keep the invariant.
	///
	/// A goal must be `Sync` on any number of threads, so [`parallel`](Checker::parallel) and
	/// [`threads`](Checker::threads) may come before or after it. The machine need not be. A goal
	/// that notes what it is asked takes an atomic or a `Mutex`, not a `Cell`:
	///
	/// ```compile_fail,E0277
	/// # use klaw::{Machine, Step};
	/// # #[derive(Clone, Debug, PartialEq, Eq, Hash)]
	/// # struct Idle;
	/// # impl Machine for Idle {
	/// #     type Event = ();
	/// #     fn events(&self, _: &mut Vec<()>) {}
	/// #     fn step(&self, _: &(), cx: Step<'_, Self>) -> klaw::Transition {
	/// #         cx.refuse()
	/// #     }
	/// # }
	/// let asked = std::cell::Cell::new(false);
	/// let _ = klaw::checker(Idle).cover("asked", |_| asked.replace(true));
	/// ```
	///
	/// # Panics
	///
	/// If the name is already registered.
	pub fn cover(
		mut self,
		name: impl Into<Cow<'static, str>>,
		pred: impl Fn(&M) -> bool + Sync + 'a,
	) -> Checker<'a, M, S, C, A, crate::builder::WithGoals, P> {
		self.goals.add(name, Box::new(state(pred)));
		self.with_goal_state()
	}

	/// As [`cover`](Checker::cover), for a state where no event is enabled. The goal passes only
	/// where [`quiet`](Machine::quiet) accepts such a state.
	pub fn cover_quiet(
		mut self,
		name: impl Into<Cow<'static, str>>,
		pred: impl Fn(&M) -> bool + Sync + 'a,
	) -> Checker<'a, M, S, C, A, crate::builder::WithGoals, P> {
		self.goals.add(name, Box::new(quiet(pred)));
		self.with_goal_state()
	}

	/// As [`cover`](Checker::cover), for an enabled step, given the state it leaves, its event,
	/// and the state it reaches. Its witness ends with that event. Steps into already visited
	/// states count, so a model need not record in its state that a step was taken.
	pub fn cover_step(
		mut self,
		name: impl Into<Cow<'static, str>>,
		pred: impl Fn(&M, &M::Event, &M) -> bool + Sync + 'a,
	) -> Checker<'a, M, S, C, A, crate::builder::WithGoals, P> {
		self.goals.add_step(name, Box::new(step(pred)));
		self.with_goal_state()
	}

	fn with_goal_state(self) -> Checker<'a, M, S, C, A, crate::builder::WithGoals, P> {
		self.with_markers()
	}
}

/// A serial search can save the end of each selected path, even for non-Send events.
/// In particular, keep the last step itself for a goal on a step into a visited state.
pub(crate) struct Hits<'g, 'a, M: Machine> {
	goals: &'g Goals<Goal<'a, M>>,
	hits: Vec<Option<(usize, End<M>)>>,
}

impl<'g, 'a, M: Machine> Hits<'g, 'a, M> {
	pub(crate) fn new(goals: &'g Goals<Goal<'a, M>>) -> Self {
		Self {
			goals,
			hits: goals.0.iter().map(|_| None).collect(),
		}
	}

	pub(crate) fn observe(&mut self, offer: &Offer<'_, M>, depth: usize, index: u32, at: Option<&At>) -> bool {
		for (i, ((_, goal), hit)) in self.goals.0.iter().zip(&mut self.hits).enumerate() {
			if hit.is_none() && ask(i, goal, offer, at) {
				*hit = Some((depth, offer.end(index)));
			}
		}
		false
	}

	pub(crate) fn report(self, stats: Stats, init: &M, nodes: &[Node]) -> Result<Report<Trace<M>>, Error<Trace<M>>> {
		let depths = self.hits.iter().map(|hit| hit.as_ref().map(|(depth, _)| *depth));
		self.goals.require(stats, depths)?;
		let witnesses = self
			.goals
			.0
			.iter()
			.zip(self.hits)
			.map(|((name, _), hit)| {
				let (_, end) = hit.expect("all goals reached");
				Witness {
					name: name.clone(),
					path: trace(init, nodes, end),
				}
			})
			.collect();
		Ok(Report { stats, witnesses })
	}
}

impl<'a, M: Machine + 'a, C: Canonical<M> + 'a, A: AuditReady, G>
	Checker<'a, M, Full, C, A, G, crate::builder::NoProperties>
{
	/// Visit every reachable state, checking every rule, and stop at the first broken one.
	/// A pass requires every [coverage goal](Checker::cover) and returns a shortest witness
	/// for each, breaking ties in offer order.
	///
	/// With goals, the search records an 8-byte parent link per state, follows the selected
	/// paths and frees the links before returning. Without goals it only builds the tree
	/// on a second search if it needs a trace.
	///
	/// # Panics
	///
	/// If the second search or the replay ends somewhere else because [`events`](Machine::events) or `step`
	/// is not deterministic.
	///
	/// If the model or a goal panics, such as by a `debug_assert!`, again with a `String` naming
	/// the events reaching the panic, breadth first, before the original message. A payload that
	/// is not a string is resumed after printing them. The model must be deterministic for the
	/// events to be named.
	pub fn check(mut self) -> Result<Report<Trace<M>>, Error<Trace<M>>> {
		self.validate(true, &self.goals.0, self.goals.has_step_goals(), None);
		let mut progress = std::mem::take(&mut self.progress);
		let run = self.run(Check);
		if self.goals.is_empty() {
			let stats = matching!(self.fingerprint, K => run.check::<K>(&mut progress))?;
			return Ok(Report {
				stats,
				witnesses: Vec::new(),
			});
		}
		let mut hits = Hits::new(&self.goals);
		let names = Names {
			goal: &|i| &self.goals.0[i].0,
			..Names::NONE
		};
		let mut nodes = Vec::new();
		let result = matching!(self.fingerprint, K => run.search(
			Some(|offer: &Offer<'_, M>, depth, index, at: Option<&At>| hits.observe(offer, depth, index, at)),
			names,
			&mut Visited::<C::Key, K>::default(),
			&mut nodes,
			&mut progress,
		));
		let stats = run.checked(&nodes, result, &mut progress)?;
		hits.report(stats, &self.init, &nodes)
	}
}

/// Past every index.
const UNSEEN: u64 = u64::MAX;

/// Where each goal first held. All observations of a goal in one level have the
/// same depth, since it is either a state goal or a step goal.
pub(crate) struct Seen<'g, P: ?Sized> {
	goals: &'g Goals<P>,
	depths: Depths,
	/// The index of the state where each goal holds, or from which a step reaches it.
	indices: Vec<AtomicU64>,
}

impl<'g, P: ?Sized> Seen<'g, P> {
	/// Workers cannot send events to the caller. Recover the last event of a step
	/// goal at its recorded source, and check that each path still reaches its goal.
	pub(crate) fn report<M: Machine>(
		self,
		stats: Stats,
		init: &M,
		nodes: &[Node],
	) -> Result<Report<Trace<M>>, Error<Trace<M>>>
	where
		P: Fn(&Offer<'_, M>) -> bool,
	{
		self.goals
			.require(stats, self.depths.iter().map(|depth| depth.get().copied()))?;
		let witnesses = (self.goals.0.iter().zip(self.depths).zip(self.indices))
			.map(|(((name, holds), depth), index)| {
				let depth = depth.into_inner().expect("all goals reached");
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
				Witness {
					name: name.clone(),
					path: Trace {
						init: init.clone(),
						events,
					},
				}
			})
			.collect();
		Ok(Report { stats, witnesses })
	}

	pub(crate) fn new(goals: &'g Goals<P>) -> Self {
		Self {
			goals,
			depths: goals.0.iter().map(|_| OnceLock::new()).collect(),
			indices: goals.0.iter().map(|_| AtomicU64::new(UNSEEN)).collect(),
		}
	}

	/// Whether, before a level is expanded, some goal on a step is yet to be reached, so the
	/// level's steps must be offered.
	pub(crate) fn steps(&self) -> bool {
		self.goals.1.iter().any(|&goal| self.depths[goal].get().is_none())
	}

	/// Note each goal reached by `offer` in or out of state `index`.
	pub(crate) fn observe<M: Machine>(&self, offer: &Offer<'_, M>, depth: usize, index: u32, at: Option<&At>)
	where
		P: Fn(&Offer<'_, M>) -> bool,
	{
		let goals = self.goals.0.iter().zip(&self.depths).zip(&self.indices);
		for (i, (((_, goal), reached), first)) in goals.enumerate() {
			let open = u64::from(index) < first.load(Ordering::Relaxed);
			if open && ask(i, goal, offer, at) {
				let _ = reached.set(depth);
				first.fetch_min(index.into(), Ordering::Relaxed);
			}
		}
	}
}

impl<M: Machine, P: Fn(&Offer<'_, M>) -> bool + Sync + ?Sized> crate::parallel::Observe<M> for Seen<'_, P> {
	type Local = ();

	fn empty(&self) -> bool {
		self.goals.is_empty()
	}

	fn steps(&self) -> bool {
		self.steps()
	}

	fn offer(&self, _: &mut (), offer: &Offer<'_, M>, depth: usize, index: u32, at: Option<&At>) -> bool {
		if at.is_some() {
			self.observe(offer, depth, index, at);
			return false;
		}
		// Indices within this level are arbitrary. Ask throughout the level so
		// an earlier goal panic in serial order cannot be hidden by a later hit.
		for (((_, goal), reached), first) in self.goals.0.iter().zip(&self.depths).zip(&self.indices) {
			if reached.get().is_none_or(|&d| d == depth) && goal(offer) && reached.set(depth).is_ok() {
				first.store(index.into(), Ordering::Relaxed);
			}
		}
		false
	}

	fn reset(&mut self) {
		*self = Self::new(self.goals);
	}
}

impl<'a, M, C, A: AuditReady, G> Checker<'a, M, Parallel, C, A, G, crate::builder::NoProperties>
where
	M: Machine + Send + Sync,
	C: Canonical<M> + Sync,
	C::Key: Send,
{
	/// As [`check`](Checker::check) on one thread, on the [threads](Checker::threads) set.
	/// With coverage goals, the caller builds the witnesses from the workers' parent links.
	///
	/// # Panics
	///
	/// As on one thread. A second search can also miss a violation if states
	/// sharing a key disagree, or if [`fingerprint`](Checker::fingerprint) merges
	/// states whose `Hash` skips a field that `Eq` compares.
	/// A goal that is not deterministic, or that answers differently for states sharing a key,
	/// can panic while witnesses are built before the report returns.
	pub fn check(mut self) -> Result<Report<Trace<M>>, Error<Trace<M>>> {
		let goals = &self.goals;
		self.validate(true, &goals.0, goals.has_step_goals(), None);
		let mut progress = std::mem::take(&mut self.progress);
		let mut seen = Seen::new(goals);
		let names = Names {
			goal: &|i| &goals.0[i].0,
			..Names::NONE
		};
		let mut nodes = Vec::new();
		let run = self.run(Check);
		let result = matching!(self.fingerprint, K => run.parallel::<K>(
			self.searches, &mut seen, names, &mut nodes, &mut progress
		));
		let stats = run.checked(&nodes, result, &mut progress)?;
		seen.report(stats, &self.init, &nodes)
	}
}

#[cfg(test)]
mod test;
