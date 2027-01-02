//! Why a search gave no pass, and the path that shows it.

use std::borrow::Cow;
use std::fmt;

use crate::trace::write_steps;
#[cfg(doc)]
use crate::{Checker, Commit, Histories, History, HistoryStep, Property, Rules, Walk};
use crate::{Machine, Replay, Stats, Trace, Uncovered};

/// Why every fairness promise permits a lasso's cycle. Classes are listed by step, then by their
/// `Debug` text, so the same lasso reads the same on any number of threads.
#[non_exhaustive]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LassoFairness {
	/// Fair classes taken by the cycle, with the first step that takes each one.
	pub taken: Vec<LassoFairnessTaken>,
	/// Weakly fair classes enabled somewhere in the cycle but disabled at least once.
	pub disabled_weak: Vec<LassoFairnessDisabledWeak>,
	/// Fair classes enabled at no state in the cycle.
	pub never_enabled: Vec<LassoFairnessNeverEnabled>,
}

/// A fair class taken by a lasso cycle.
#[non_exhaustive]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LassoFairnessTaken {
	/// The class's `Debug` representation.
	pub class: String,
	/// Whether the class is strongly fair. `false` means weakly fair.
	pub strong: bool,
	/// The first cycle step that takes the class, numbered from the initial state.
	pub step: usize,
}

/// A weakly fair class that a lasso cycle disables at least once.
#[non_exhaustive]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LassoFairnessDisabledWeak {
	/// The class's `Debug` representation.
	pub class: String,
	/// The first cycle step whose state disables the class, numbered from the initial state.
	pub step: usize,
}

/// A fair class that a lasso cycle never enables.
#[non_exhaustive]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LassoFairnessNeverEnabled {
	/// The class's `Debug` representation.
	pub class: String,
	/// Whether the class is strongly fair. `false` means weakly fair.
	pub strong: bool,
}

impl fmt::Display for LassoFairness {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		if self.taken.is_empty() && self.disabled_weak.is_empty() && self.never_enabled.is_empty() {
			return write!(f, "no fair class is enabled");
		}
		let mut section = true;
		if !self.taken.is_empty() {
			write!(f, "taken ")?;
			for (i, taken) in self.taken.iter().enumerate() {
				if i > 0 {
					write!(f, ", ")?;
				}
				write!(f, "{}({})", if taken.strong { "Strong" } else { "Weak" }, taken.class)?;
			}
			section = false;
		}
		if !self.disabled_weak.is_empty() {
			if !section {
				write!(f, "; ")?;
			}
			write!(f, "disabled ")?;
			for (i, disabled) in self.disabled_weak.iter().enumerate() {
				if i > 0 {
					write!(f, ", ")?;
				}
				write!(f, "Weak({}) at step {}", disabled.class, disabled.step)?;
			}
			section = false;
		}
		if !self.never_enabled.is_empty() {
			if !section {
				write!(f, "; ")?;
			}
			write!(f, "never enabled: ")?;
			for (i, never) in self.never_enabled.iter().enumerate() {
				if i > 0 {
					write!(f, ", ")?;
				}
				write!(f, "{}({})", if never.strong { "Strong" } else { "Weak" }, never.class)?;
			}
		}
		Ok(())
	}
}

/// A path that breaks a rule or property, `P` being a [`Trace`] for a [`Checker`] and the
/// events for a [history search](mod@crate::history).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Counterexample<P> {
	/// The path to a broken rule; for a step rule its last step is the one that breaks it. Or the
	/// path that breaks a [property](Property) of the state graph: to a state that breaks
	/// [`recoverable`](Property::recoverable), or past a deadline such as
	/// [`eventually_within`](Property::eventually_within).
	Trace(P),
	/// A behavior that breaks a [property](Property) of fair behaviors, which only
	/// [`live`](Checker::live) reports.
	Lasso {
		/// The path to where the cycle starts.
		stem: P,
		/// The path from the stem's last state back to it, or under
		/// [`quotient`](Checker::quotient) to one sharing its key, which the behavior repeats
		/// forever; no events where it stops stepping (stutters) there.
		cycle: P,
	},
}

/// What kind of rule or [property](Property) a [`Violation`] breaks.
#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ViolationKind {
	/// [`Machine::invariant`] or [`History::invariant`].
	Invariant,
	/// A rule a step itself names, by [`Commit::rule`] or [`Commit::require`], or a history names during
	/// [`History::init`] or [`History::step`] through [`Rules`] or [`HistoryStep`].
	StepRule,
	/// [`Machine::transition`].
	Transition,
	/// [`Machine::quiet`] or [`History::quiet`], which a deadlock breaks by default.
	Quiet,
	/// A property of fair behaviors, broken by a lasso, such as
	/// [`eventually`](Property::eventually).
	Liveness,
	/// [`Property::recoverable`] and its variants.
	Recoverability,
	/// [`Property::eventually_within`] or [`Property::leads_to_within`].
	Deadline,
	/// A property of what came before, such as [`Property::once`].
	Past,
}

/// A rule broken, before its path is known.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Breach {
	pub(crate) rule: &'static str,
	pub(crate) kind: ViolationKind,
}

impl Breach {
	pub(crate) fn violation<P>(self, path: P, stats: Option<Stats>) -> Violation<P> {
		Violation {
			rule: Cow::Borrowed(self.rule),
			kind: self.kind,
			path: Counterexample::Trace(path),
			lasso_fairness: None,
			stats,
		}
	}
}

/// A broken rule or property, and a shortest path that breaks it.
#[non_exhaustive]
#[derive(Clone, PartialEq, Eq)]
pub struct Violation<P> {
	/// The rule's or [property's](Property) name.
	pub rule: Cow<'static, str>,
	/// What kind of rule or property it is.
	pub kind: ViolationKind,
	/// The path that breaks it.
	pub path: Counterexample<P>,
	/// Why the cycle satisfies every fairness promise, if this is a liveness lasso.
	pub(crate) lasso_fairness: Option<Box<LassoFairness>>,
	/// What the search covered: for a rule, until it stopped there, and for a property, every
	/// state. `None` for a [`Walk`], which searches nothing. [`Stats::depth`] is the depth a
	/// [`Checker`] was expanding, so the last step of a trace may be one deeper.
	pub stats: Option<Stats>,
}

impl<P> Violation<P> {
	/// The path to the broken rule or state, or the stem of a lasso.
	pub fn trace(&self) -> &P {
		match &self.path {
			Counterexample::Trace(trace) => trace,
			Counterexample::Lasso { stem, .. } => stem,
		}
	}

	/// Whether a [property](Property) is broken by a lasso, rather than a rule or property by a
	/// trace.
	pub fn is_lasso(&self) -> bool {
		matches!(self.path, Counterexample::Lasso { .. })
	}

	/// Why the cycle satisfies every fairness promise, or `None` for a trace violation.
	pub fn lasso_fairness(&self) -> Option<&LassoFairness> {
		self.lasso_fairness.as_deref()
	}

	pub(crate) fn set_lasso_fairness(&mut self, fairness: Option<Box<LassoFairness>>) {
		self.lasso_fairness = fairness;
	}
}

impl<M: Machine> Violation<Trace<M>> {
	/// The events a lasso repeats forever, empty where it stutters, or `None` for a trace.
	pub fn cycle(&self) -> Option<&[M::Event]> {
		match &self.path {
			Counterexample::Trace(_) => None,
			Counterexample::Lasso { cycle, .. } => Some(&cycle.events),
		}
	}

	/// A cursor replaying the trace, then a lasso's cycle once.
	pub fn replay(&self) -> Replay<'_, M> {
		let trace = self.trace();
		Replay::new(&trace.init, &trace.events, self.cycle().unwrap_or_default())
	}
}

/// Shows only the first 16 and last 48 steps of a longer lasso or trace, as [`Trace`]'s
/// `Display` does.
impl<M: Machine> fmt::Display for Violation<Trace<M>> {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		let trace = self.trace();
		let stem = trace.events.len();
		let Some(cycle) = self.cycle() else {
			return write!(f, "{} broken after {stem} steps:\n{trace}", self.rule);
		};
		write!(f, "{} broken by a lasso of {stem} steps", self.rule)?;
		if cycle.is_empty() {
			writeln!(f, " that then stutters forever:")?;
		} else {
			writeln!(
				f,
				" that then repeats steps {} to {} forever:",
				stem + 1,
				stem + cycle.len()
			)?;
		}
		write_steps(f, self.replay(), stem + cycle.len(), Some((stem, cycle.len())))?;
		if let Some(fairness) = self.lasso_fairness() {
			if cycle.is_empty() && fairness.taken.is_empty() && fairness.disabled_weak.is_empty() {
				write!(f, "cycle fairness: no fair class is enabled at step {stem}")?;
				if !fairness.never_enabled.is_empty() {
					write!(f, "; {fairness}")?;
				}
				writeln!(f)?;
			} else {
				writeln!(f, "cycle fairness: {fairness}")?;
			}
		}
		Ok(())
	}
}

/// The same text as `Display`.
impl<P> fmt::Debug for Violation<P>
where
	Self: fmt::Display,
{
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		fmt::Display::fmt(self, f)
	}
}

impl<P> std::error::Error for Violation<P> where Self: fmt::Display {}

/// A complete search found no state that triggered one or more conditional [properties](Property).
#[non_exhaustive]
#[derive(Clone, PartialEq, Eq)]
pub struct Vacuous {
	/// Counts from the complete search.
	pub stats: Stats,
	/// Properties with unreachable triggers, in registration order, excluding those that
	/// [allow vacuity](Property::allow_vacuous).
	pub properties: Vec<Cow<'static, str>>,
}

impl fmt::Display for Vacuous {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		let Stats {
			distinct, depth, quiet, ..
		} = self.stats;
		write!(
			f,
			"vacuous properties {:?} after {distinct} distinct states (depth {depth}, {quiet} quiet). \
			 Use .allow_vacuous() if unreachable triggers are expected",
			self.properties
		)
	}
}

/// The same text as `Display`.
impl fmt::Debug for Vacuous {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		fmt::Display::fmt(self, f)
	}
}

impl std::error::Error for Vacuous {}

/// Why a check gave no pass, `P` being what it reports paths as: a [`Trace`] for
/// [`check`](Checker::check), [`live`](Checker::live) and
/// [`properties`](Checker::properties), and the events for a
/// [history check](Histories::check). Each payload is boxed, so a `Result` holding one stays
/// small however large the machine.
#[non_exhaustive]
#[derive(Clone, PartialEq, Eq)]
pub enum Error<P> {
	/// A rule or property is broken.
	Violation(Box<Violation<P>>),
	/// The search outgrew a bound before reaching a verdict.
	Exceeded(Box<Exceeded<P>>),
	/// A complete pass missed named goals.
	Uncovered(Box<Uncovered>),
	/// A complete search found no counterexample but left conditional properties untriggered.
	Vacuous(Box<Vacuous>),
}

impl<P> Error<P> {
	/// The broken rule or property, if any.
	pub fn violation(&self) -> Option<&Violation<P>> {
		match self {
			Self::Violation(violation) => Some(violation),
			_ => None,
		}
	}

	/// Consume the error into its broken rule or property, if any.
	pub fn into_violation(self) -> Option<Violation<P>> {
		match self {
			Self::Violation(violation) => Some(*violation),
			_ => None,
		}
	}

	/// The exceeded bound, if any.
	pub fn exceeded(&self) -> Option<&Exceeded<P>> {
		match self {
			Self::Exceeded(exceeded) => Some(exceeded),
			_ => None,
		}
	}

	/// Consume the error into its exceeded bound, if any.
	pub fn into_exceeded(self) -> Option<Exceeded<P>> {
		match self {
			Self::Exceeded(exceeded) => Some(*exceeded),
			_ => None,
		}
	}

	/// The missed goals reported by [`Error::Uncovered`].
	pub fn uncovered(&self) -> Option<&Uncovered> {
		match self {
			Self::Uncovered(uncovered) => Some(uncovered),
			_ => None,
		}
	}

	/// Consume the error into the missed goals reported by [`Error::Uncovered`].
	pub fn into_uncovered(self) -> Option<Uncovered> {
		match self {
			Self::Uncovered(uncovered) => Some(*uncovered),
			_ => None,
		}
	}

	/// The properties reported by [`Error::Vacuous`].
	pub fn vacuous(&self) -> Option<&Vacuous> {
		match self {
			Self::Vacuous(vacuous) => Some(vacuous),
			_ => None,
		}
	}

	/// Consume the error into the properties reported by [`Error::Vacuous`].
	pub fn into_vacuous(self) -> Option<Vacuous> {
		match self {
			Self::Vacuous(vacuous) => Some(*vacuous),
			_ => None,
		}
	}

	/// The counts from the search, or `None` for a violation without search counts.
	pub fn stats(&self) -> Option<Stats> {
		match self {
			Self::Violation(violation) => violation.stats,
			Self::Exceeded(exceeded) => Some(exceeded.stats),
			Self::Uncovered(uncovered) => Some(uncovered.stats),
			Self::Vacuous(vacuous) => Some(vacuous.stats),
		}
	}

	/// The broken rule's or [property's](Property) name, or `None` without a [`Violation`].
	pub fn rule(&self) -> Option<&str> {
		self.violation().map(|violation| violation.rule.as_ref())
	}
}

impl<P> fmt::Display for Error<P>
where
	Violation<P>: fmt::Display,
	Exceeded<P>: fmt::Display,
{
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		match self {
			Self::Violation(violation) => fmt::Display::fmt(violation, f),
			Self::Exceeded(exceeded) => fmt::Display::fmt(exceeded, f),
			Self::Uncovered(uncovered) => fmt::Display::fmt(uncovered, f),
			Self::Vacuous(vacuous) => fmt::Display::fmt(vacuous, f),
		}
	}
}

/// The same text as `Display`.
impl<P> fmt::Debug for Error<P>
where
	Self: fmt::Display,
{
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		fmt::Display::fmt(self, f)
	}
}

impl<P> std::error::Error for Error<P> where Self: fmt::Display {}

/// A search bound, as set on the [`Checker`] or [`Histories`]. A step past a depth and a count at
/// once reports the count, [`States`](Bound::States) or [`Histories`](Bound::Histories).
#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Bound {
	/// [`max_states`](Checker::max_states): this many distinct states.
	States(usize),
	/// [`Checker::max_depth`]: this many steps from the initial state, or
	/// [`Histories::max_depth`]: this many events.
	Depth(usize),
	/// The callback of [`Checker::on_progress`] or [`Histories::on_progress`] broke off the
	/// search.
	Stopped,
	/// [`Histories::max_histories`]: this many distinct histories.
	Histories(usize),
}

/// A search that reached past a bound, without a verdict: it admitted no state past it, but
/// checked every state it admitted.
///
/// - [`find`](Checker::find) and [`find_quiet`](Checker::find_quiet) ran their goal on every
///   admitted state, and no rules. [`find_step`](Checker::find_step) ran its goal on the steps
///   a check runs `transition` on.
/// - [`check`](Checker::check), [`live`](Checker::live) and
///   [`properties`](Checker::properties) ran the invariant on every admitted state,
///   [`quiet`](Machine::quiet) on every admitted state with no enabled event, and
///   the step rules, [`transition`](Machine::transition) and [`Commit::rule`], on every step out of
///   the level whose step first reached past the bound, including steps into states left out. They
///   ran them on no step out of a deeper level, even between two admitted states: a state
///   left out could break a rule with a shorter trace, so they cannot tell whether such a
///   violation is a shortest one. A violation the unbounded search reports may therefore not
///   appear here. `live` and `properties` reached no verdict on any property, though they may
///   have evaluated property predicates.
/// - A [history search](mod@crate::history) under [`max_depth`](Histories::max_depth) checked every
///   history up to the depth, and none longer. Under [`max_histories`](Histories::max_histories)
///   it checked every history it admitted.
/// - [`Bound::Stopped`] differs: the search halts where its callback broke, so the states still
///   queued were admitted and keep the invariant, but neither their quiet rule nor any step out of
///   them was checked. A history search can stop before settling the last level or during
///   deferred merge comparisons, even after exploration. Its counts describe exploration
///   alone and give no assurance about unexamined continuations.
#[non_exhaustive]
#[derive(Clone, PartialEq, Eq)]
pub struct Exceeded<P> {
	/// The bound passed.
	pub bound: Bound,
	/// What the search covered, the states past the bound excluded. For a history search
	/// [`Stats::generated`] also counts one for each history that a history past the bound extends.
	pub stats: Stats,
	/// The states admitted at each depth from the initial state's, through
	/// [`stats.depth`](Stats::depth), which shows where the search grew. Under a
	/// [`States`](Bound::States) bound the deepest count stops at the bound, so that level may be
	/// wider than it shows, and under [`Stopped`](Bound::Stopped) the states already found a level
	/// deeper are only in [`stats.distinct`](Stats::distinct).
	pub levels: Vec<usize>,
	/// A shortest path to a state past the bound, which shows what keeps the search
	/// growing. Serial searches choose the first in offer order.
	/// Under [`Stopped`](Bound::Stopped), to the state it would have expanded next,
	/// or for a parallel check to a state in the interrupted level. Once every state was visited,
	/// the path leads to the last of them. If a history search stops during a deferred
	/// merge audit, the trace is the merged history it was about to compare, which can
	/// be shorter than the deepest admitted history.
	pub trace: P,
}

impl<P> Exceeded<P> {
	/// Write what the search of `what` covered, up to the path.
	pub(crate) fn summary(&self, f: &mut fmt::Formatter<'_>, what: &str) -> fmt::Result {
		match self.bound {
			Bound::Stopped => write!(f, "stopped by `on_progress`")?,
			bound => write!(f, "{bound:?} exceeded")?,
		}
		write!(f, " after {} distinct {what}, per depth [", self.stats.distinct)?;
		// The first levels and the last, which show the growth that hit the bound.
		const HEAD: usize = 4;
		const TAIL: usize = 6;
		let elided = self.levels.len() > HEAD + TAIL + 1;
		for (i, level) in self.levels.iter().enumerate() {
			if elided && (HEAD..self.levels.len() - TAIL).contains(&i) {
				if i == HEAD {
					write!(f, ", ...")?;
				}
				continue;
			}
			if i > 0 {
				write!(f, ", ")?;
			}
			write!(f, "{level}")?;
		}
		write!(f, "]")?;
		if self.stats.refused > 0 {
			write!(f, ", {} offered events refused", self.stats.refused)?;
		}
		Ok(())
	}
}

impl<M: Machine> fmt::Display for Exceeded<Trace<M>> {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		self.summary(f, "states")?;
		write!(f, ", reaching:\n{}", self.trace)
	}
}

/// The same text as `Display`.
impl<P> fmt::Debug for Exceeded<P>
where
	Self: fmt::Display,
{
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		fmt::Display::fmt(self, f)
	}
}

impl<P> std::error::Error for Exceeded<P> where Self: fmt::Display {}
