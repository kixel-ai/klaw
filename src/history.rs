//! Exact bounded history search over models whose state need not be cloneable or hashable.

use std::borrow::Cow;
use std::fmt;
use std::ops::{ControlFlow, Range};
use std::panic::{AssertUnwindSafe, resume_unwind};

use crate::coverage::Goals;
use crate::error::Breach;
use crate::panic::{Payload, blame, context};
use crate::progress::Hook;
use crate::search::{Check, Find, Mode};
use crate::{
	Bound, Counterexample, Disabled, Error, Exceeded, Full, Progress, Stats, Violation, ViolationKind, Witness,
};

/// Rules recorded while a history initializes or takes one event.
///
/// A value is created by klaw and passed to [`History::init`]. Models name the first rule that
/// fails with [`require`](Rules::require) or [`rule`](Rules::rule).
pub struct Rules {
	broken: Option<&'static str>,
}

impl Rules {
	fn new() -> Self {
		Self { broken: None }
	}

	/// Break `rule` unless `holds`.
	pub fn require(&mut self, holds: bool, rule: &'static str) {
		self.rule(if holds { Ok(()) } else { Err(rule) });
	}

	/// Record the first failed rule in `result`.
	pub fn rule(&mut self, result: Result<(), &'static str>) {
		if let Err(rule) = result {
			self.broken.get_or_insert(rule);
		}
	}

	fn broken(&self) -> Option<&'static str> {
		self.broken
	}
}

/// The consuming context passed to [`History::step`].
pub struct HistoryStep<'a, S> {
	output: &'a mut Option<S>,
	rules: &'a mut Option<&'static str>,
}

impl<'a, S> HistoryStep<'a, S> {
	pub(crate) fn new(output: &'a mut Option<S>, rules: &'a mut Option<&'static str>) -> Self {
		Self { output, rules }
	}

	/// Refuse the event. The state passed to `History::step` is dropped.
	pub fn refuse(self) -> crate::Transition {
		crate::Transition::accepted()
	}

	/// Accept the event without recording a step rule.
	pub fn accept(self, state: S) -> crate::Transition {
		*self.output = Some(state);
		crate::Transition::accepted()
	}

	/// Store `state` and borrow it while checking rules that depend on the resulting state.
	///
	/// A committed step cannot later be refused because this context is consumed:
	///
	/// ```compile_fail,E0382
	/// use klaw::{HistoryStep, Transition};
	///
	/// fn refuse_after_commit(cx: HistoryStep<'_, ()>) -> Transition {
	///     let (_, commit) = cx.commit(());
	///     commit.done();
	///     cx.refuse()
	/// }
	/// ```
	pub fn commit(self, state: S) -> (&'a S, HistoryCommit<'a>) {
		let output = self.output;
		*output = Some(state);
		let state = output.as_ref().expect("committed history state");
		(state, HistoryCommit { rules: self.rules })
	}
}

/// The rule-checking half of a committed [`HistoryStep`].
pub struct HistoryCommit<'a> {
	rules: &'a mut Option<&'static str>,
}

impl HistoryCommit<'_> {
	/// Record a failed step rule.
	pub fn rule(&mut self, result: Result<(), &'static str>) {
		if let Err(rule) = result {
			self.rules.get_or_insert(rule);
		}
	}

	/// Break `rule` unless `holds`.
	pub fn require(&mut self, holds: bool, rule: &'static str) {
		self.rule(if holds { Ok(()) } else { Err(rule) });
	}

	/// Finish the accepted step.
	pub fn done(self) -> crate::Transition {
		crate::Transition::accepted()
	}
}

/// A model advanced one event at a time without requiring its state to implement `Clone`, `Eq`,
/// or `Hash`.
pub trait History {
	/// What the environment offers.
	type Event: Clone + Eq + fmt::Debug;
	/// The live state. It is moved into each step and never matched by the search.
	type State;

	/// Create the empty-history state, recording rules that apply before any event.
	fn init(&self, _cx: &mut Rules) -> Self::State;

	/// Push every event that may extend `history`, given the current state. Equal offers are
	/// evaluated once at their first position.
	fn events(&self, history: &[Self::Event], state: &Self::State, out: &mut Vec<Self::Event>);

	/// Take `event`, consuming `state`. Call [`HistoryStep::refuse`] before doing any work when the
	/// event cannot happen, or [`HistoryStep::accept`] / [`HistoryStep::commit`] for an accepted
	/// event.
	fn step(&self, state: Self::State, event: &Self::Event, cx: HistoryStep<'_, Self::State>) -> crate::Transition;

	/// Check the rules every accepted state keeps.
	fn invariant(&self, _state: &Self::State) -> Result<(), &'static str> {
		Ok(())
	}

	/// Check a terminal state, which no event extends.
	fn quiet(&self, _state: &Self::State) -> Result<(), &'static str> {
		Err("Deadlock")
	}
}

/// A cursor that takes chosen history events while checking offers, step rules, invariants, and
/// quiet states. A failed event leaves the cursor at its last accepted prefix.
pub fn walk_history<H: History>(model: H) -> HistoryWalk<H> {
	let mut rules = Rules::new();
	let state = model.init(&mut rules);
	HistoryWalk {
		model,
		state: Some(state),
		events: Vec::new(),
		init_rule: rules.broken(),
		checked: false,
	}
}

/// A history cursor returned by [`walk_history`].
pub struct HistoryWalk<H: History> {
	model: H,
	state: Option<H::State>,
	events: Vec<H::Event>,
	init_rule: Option<&'static str>,
	checked: bool,
}

/// Why a [`HistoryWalk`] could not take an event or check a terminal state.
#[non_exhaustive]
pub enum HistoryWalkError<E> {
	/// The event was offered but refused by [`History::step`].
	Disabled(Box<crate::Refusal<E>>),
	/// Initialization, a step rule, or an invariant failed.
	Violation(Box<Violation<Vec<E>>>),
	/// An offered event was accepted, or the terminal state's quiet rule failed.
	NotQuiet(Box<crate::NotQuiet<E>>),
}

impl<E> HistoryWalkError<E> {
	/// Return the rule violation, if this error is one.
	pub fn violation(&self) -> Option<&Violation<Vec<E>>> {
		match self {
			Self::Violation(violation) => Some(violation),
			Self::Disabled(_) | Self::NotQuiet(_) => None,
		}
	}

	/// Consume the error and return its rule violation, if this error is one.
	pub fn into_violation(self) -> Option<Violation<Vec<E>>> {
		match self {
			Self::Violation(violation) => Some(*violation),
			Self::Disabled(_) | Self::NotQuiet(_) => None,
		}
	}

	/// Return the refused event, if this error is one.
	pub fn refusal(&self) -> Option<&crate::Refusal<E>> {
		match self {
			Self::Disabled(refusal) => Some(refusal),
			Self::Violation(_) | Self::NotQuiet(_) => None,
		}
	}

	/// Return the offered event that made the cursor non-quiet, if this error is one.
	pub fn not_quiet(&self) -> Option<&crate::NotQuiet<E>> {
		match self {
			Self::NotQuiet(not_quiet) => Some(not_quiet),
			Self::Disabled(_) | Self::Violation(_) => None,
		}
	}

	/// Return the name of the broken static rule, if this error is a rule violation.
	pub fn rule(&self) -> Option<&'static str> {
		self.violation().map(|violation| match &violation.rule {
			Cow::Borrowed(rule) => *rule,
			Cow::Owned(_) => unreachable!("history walks only static rules"),
		})
	}
}

impl<E: fmt::Debug> fmt::Display for HistoryWalkError<E> {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		match self {
			Self::Disabled(refusal) => fmt::Display::fmt(refusal, f),
			Self::Violation(violation) => fmt::Display::fmt(violation, f),
			Self::NotQuiet(not_quiet) => fmt::Display::fmt(not_quiet, f),
		}
	}
}

impl<E: fmt::Debug> fmt::Debug for HistoryWalkError<E> {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		fmt::Display::fmt(self, f)
	}
}

impl<E: fmt::Debug> std::error::Error for HistoryWalkError<E> {}

impl<H: History> HistoryWalk<H> {
	/// Take one offered event, preserving the prefix when it is refused or breaks a rule.
	pub fn step(&mut self, event: H::Event) -> Result<&H::State, HistoryWalkError<H::Event>> {
		self.check_init()?;
		let mut offered = Vec::new();
		blame(
			|| {
				self.model.events(
					&self.events,
					self.state.as_ref().expect("history walk state"),
					&mut offered,
				)
			},
			|| context("`events`", &self.events, None),
		);
		if !offered.contains(&event) {
			return Err(HistoryWalkError::Disabled(Box::new(crate::Refusal {
				step: self.events.len() + 1,
				event,
				offered: Some(offered),
			})));
		}
		let event_for_error = event.clone();
		let prefix = self.events.clone();
		match self.apply(event, &prefix) {
			Ok(()) => {
				self.events.push(event_for_error);
				Ok(self.state.as_ref().expect("history walk state"))
			}
			Err(error) => {
				self.restore(&prefix);
				Err(error)
			}
		}
	}

	/// Take events in order up to the first refusal or broken rule.
	pub fn run(&mut self, events: impl IntoIterator<Item = H::Event>) -> Result<&H::State, HistoryWalkError<H::Event>> {
		self.check_init()?;
		for event in events {
			self.step(event)?;
		}
		Ok(self.state.as_ref().expect("history walk state"))
	}

	/// Check that no offered event is accepted and that [`History::quiet`] permits stopping.
	pub fn check_quiet(&mut self) -> Result<(), HistoryWalkError<H::Event>> {
		self.check_init()?;
		let mut offered = Vec::new();
		blame(
			|| {
				self.model.events(
					&self.events,
					self.state.as_ref().expect("history walk state"),
					&mut offered,
				)
			},
			|| context("`events`", &self.events, None),
		);
		let prefix = self.events.clone();
		for event in offered {
			match self.probe(&event, &prefix) {
				Ok(true) => {
					return Err(HistoryWalkError::NotQuiet(Box::new(crate::NotQuiet {
						taken: self.events.len(),
						event,
					})));
				}
				Ok(false) => {}
				Err(error) => return Err(error),
			}
		}
		let quiet = blame(
			|| self.model.quiet(self.state.as_ref().expect("history walk state")),
			|| context("`quiet`", &self.events, None),
		);
		quiet.map_err(|rule| self.violation(rule, ViolationKind::Quiet, None))
	}

	/// The accepted state at the cursor.
	pub fn state(&self) -> &H::State {
		self.state.as_ref().expect("history walk state")
	}

	/// Consume the cursor into its accepted state.
	pub fn into_state(self) -> H::State {
		self.state.expect("history walk state")
	}

	/// The accepted event prefix.
	pub fn events(&self) -> &[H::Event] {
		&self.events
	}

	fn check_init(&mut self) -> Result<(), HistoryWalkError<H::Event>> {
		if let Some(rule) = self.init_rule {
			return Err(self.violation(rule, ViolationKind::StepRule, None));
		}
		if !self.checked {
			let result = blame(
				|| self.model.invariant(self.state.as_ref().expect("history walk state")),
				|| context("`invariant`", &self.events, None),
			);
			if let Err(rule) = result {
				return Err(self.violation(rule, ViolationKind::Invariant, None));
			}
			self.checked = true;
		}
		Ok(())
	}

	fn apply(&mut self, event: H::Event, prefix: &[H::Event]) -> Result<(), HistoryWalkError<H::Event>> {
		let mut output = None;
		let mut broken = None;
		let cx = HistoryStep::new(&mut output, &mut broken);
		let _ = blame(
			|| {
				self.model
					.step(self.state.take().expect("history walk state"), &event, cx)
			},
			|| context("`step`", &prefix, Some(&event)),
		);
		let Some(next) = output else {
			return Err(HistoryWalkError::Disabled(Box::new(crate::Refusal {
				step: prefix.len() + 1,
				event,
				offered: None,
			})));
		};
		self.state = Some(next);
		if let Some(rule) = broken {
			return Err(self.violation(rule, ViolationKind::StepRule, Some(event)));
		}
		let invariant = blame(
			|| self.model.invariant(self.state.as_ref().expect("history walk state")),
			|| context("`invariant`", &prefix, Some(&event)),
		);
		if let Err(rule) = invariant {
			return Err(self.violation(rule, ViolationKind::Invariant, Some(event)));
		}
		Ok(())
	}

	fn probe(&self, event: &H::Event, prefix: &[H::Event]) -> Result<bool, HistoryWalkError<H::Event>> {
		let state = self.rebuild(prefix);
		let mut output = None;
		let mut _broken = None;
		let cx = HistoryStep::new(&mut output, &mut _broken);
		let _ = blame(
			|| self.model.step(state, event, cx),
			|| context("`step`", &prefix, Some(event)),
		);
		let Some(_next) = output else { return Ok(false) };
		// An offered event that is accepted makes the state non-quiet even if its
		// post-step rule or invariant is broken. `step` reports those failures when
		// the caller explicitly takes the event.
		Ok(true)
	}

	fn rebuild(&self, prefix: &[H::Event]) -> H::State {
		let mut rules = Rules::new();
		let mut state = self.model.init(&mut rules);
		assert!(rules.broken().is_none(), "history init became nondeterministic");
		for event in prefix {
			let mut output = None;
			let mut broken = None;
			let cx = HistoryStep::new(&mut output, &mut broken);
			let _ = self.model.step(state, event, cx);
			state = output.expect("accepted history failed while rebuilding");
			assert!(broken.is_none(), "accepted history broke a rule while rebuilding");
		}
		state
	}

	fn restore(&mut self, prefix: &[H::Event]) {
		self.state = Some(self.rebuild(prefix));
		self.checked = true;
	}

	fn violation(&self, rule: &'static str, kind: ViolationKind, last: Option<H::Event>) -> HistoryWalkError<H::Event> {
		let mut events = self.events.clone();
		events.extend(last);
		HistoryWalkError::Violation(Box::new(Breach { rule, kind }.violation(events, None)))
	}
}

/// A search of every history of `model` up to a depth, run by [`check`](Histories::check) or
/// [`find`](Histories::find) once told what a history reaching past it means:
///
/// - [`max_depth`](Histories::max_depth) claims there is none, and fails if there is.
/// - [`up_to`](Histories::up_to) searches only a prefix of a model that goes on.
///
/// ```
/// use klaw::{History, HistoryStep, Rules, Transition};
///
/// struct Stack { cap: usize }
/// #[derive(Clone, Debug, PartialEq, Eq)]
/// enum Op { Push, Pop }
/// impl History for Stack {
///     type Event = Op;
///     type State = usize;
///     fn init(&self, _: &mut Rules) -> usize { 0 }
///     fn events(&self, _: &[Op], len: &usize, out: &mut Vec<Op>) {
///         out.push(Op::Push);
///         if *len > 0 { out.push(Op::Pop); }
///     }
///     fn step(&self, mut len: usize, op: &Op, cx: HistoryStep<'_, usize>) -> Transition {
///         match op { Op::Push => len += 1, Op::Pop => len -= 1 }
///         let (len, mut commit) = cx.commit(len);
///         commit.require(*len <= self.cap, "WithinCap");
///         commit.done()
///     }
/// }
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let stats = klaw::history(Stack { cap: 2 }).up_to(2).check()?.stats;
/// assert_eq!(stats.distinct, 4);
/// assert_eq!(stats.quiet, 0);
/// let full = klaw::history(Stack { cap: 2 }).up_to(2).find(|stack, len| *len == stack.cap)?;
/// assert_eq!(full, Some(vec![Op::Push, Op::Push]));
/// let report = klaw::history(Stack { cap: 2 }).up_to(2).cover("full", |stack, len| *len == stack.cap).check()?;
/// assert_eq!(report.witness("full").unwrap(), [Op::Push, Op::Push]);
/// let Err(klaw::Error::Violation(violation)) = klaw::history(Stack { cap: 2 }).up_to(3).check() else { panic!() };
/// assert_eq!(violation.rule, "WithinCap");
/// assert_eq!(violation.trace(), &[Op::Push, Op::Push, Op::Push]);
/// let missing = klaw::history(Stack { cap: 2 }).up_to(2).find(|_, len| *len == 3);
/// assert_eq!(missing?, None);
/// let Err(klaw::Error::Exceeded(exceeded)) = klaw::history(Stack { cap: 2 }).max_depth(2).check() else { panic!() };
/// assert_eq!(exceeded.trace, [Op::Push, Op::Push, Op::Push]);
/// # Ok(())
/// # }
/// ```
///
/// Without a depth, a search does not compile:
///
/// ```compile_fail,E0599
/// use klaw::{History, HistoryStep, Rules, Transition};
/// struct Empty;
/// impl History for Empty {
///     type Event = ();
///     type State = ();
///     fn init(&self, _: &mut Rules) {}
///     fn events(&self, _: &[()], _: &(), _: &mut Vec<()>) {}
///     fn step(&self, _: (), _: &(), cx: HistoryStep<'_, ()>) -> Transition { cx.accept(()) }
/// }
/// let _ = klaw::history(Empty).check();
/// ```
pub fn history<'a, H: History>(model: H) -> Histories<'a, H, Unset> {
	Histories {
		model,
		audit: false,
		histories: None,
		progress: Hook::default(),
		depth: Unset,
		searches: Full,
		goals: Goals::default(),
	}
}

/// A [`Histories`] not yet told its depth, which cannot run.
#[derive(Clone, Copy, Debug)]
pub struct Unset;

/// A [`Histories`] told its depth, by [`max_depth`](Histories::max_depth) or
/// [`up_to`](Histories::up_to).
#[derive(Clone, Copy, Debug)]
pub struct DepthPolicy(Limit);

/// The longest histories searched, and what one more event means.
#[derive(Clone, Copy, Debug)]
enum Limit {
	/// No history is longer, or the search is exceeded.
	MaxDepth(usize),
	/// Longer histories are left out.
	UpTo(usize),
}

/// A bounded history search, configured by [`history`], where `D` says whether its depth is set, and
/// `S` on how many threads it runs. `'a` is what the goals registered by [`cover`](Histories::cover)
/// borrow.
#[must_use = "a history search runs only when checked"]
pub struct Histories<'a, H: History, D = DepthPolicy, S = Full> {
	goals: Goals<Goal<'a, H>>,
	model: H,
	audit: bool,
	/// The most histories admitted.
	histories: Option<usize>,
	/// Called on the thread running the search.
	progress: Hook<'a>,
	depth: D,
	searches: S,
}

impl<'a, H: History, S> Histories<'a, H, Unset, S> {
	/// Require every history to end within `d` events, so a pass covers the whole model and
	/// checked the [quiet rule](History::quiet) at the end of every branch. If any history of `d`
	/// events can be extended, the search ends with [`Exceeded`] once every history up to `d` is
	/// checked without a verdict.
	pub fn max_depth(self, d: usize) -> Histories<'a, H, DepthPolicy, S> {
		self.limit(Limit::MaxDepth(d))
	}

	/// Search only the histories of at most `d` events, leaving out longer ones. One of `d`
	/// events is never extended, so it is never quiet, whether or not an event could extend it.
	/// A pass proves the rules only up to `d`.
	pub fn up_to(self, d: usize) -> Histories<'a, H, DepthPolicy, S> {
		self.limit(Limit::UpTo(d))
	}

	fn limit(self, limit: Limit) -> Histories<'a, H, DepthPolicy, S> {
		Histories {
			goals: self.goals,
			model: self.model,
			audit: self.audit,
			histories: self.histories,
			progress: self.progress,
			depth: DepthPolicy(limit),
			searches: self.searches,
		}
	}
}

/// A goal, asked of each accepted history as not known to be terminal, then of each terminal
/// one as that, so it calls its predicate for one of the two.
type Goal<'a, H> = dyn Fn(&H, &<H as History>::State, bool) -> bool + Sync + 'a;

/// What a find returns.
type Found<E> = Result<Option<Vec<E>>, Box<Exceeded<Vec<E>>>>;

/// A goal predicate panicked while a worker was evaluating a history.
type GoalPanic = (usize, Payload);

type NativeStepResult<H, S> = Result<(Verdict<H>, Option<S>), GoalPanic>;

/// A terminal history's quiet verdict and goals reached there.
type Settled<H> = (Result<(), H>, Vec<usize>);

/// A goal on any accepted history.
fn any<H: History>(pred: impl Fn(&H, &H::State) -> bool) -> impl Fn(&H, &H::State, bool) -> bool {
	move |model, observation, terminal| !terminal && pred(model, observation)
}

/// A goal on a terminal history.
fn quiet<H: History>(pred: impl Fn(&H, &H::State) -> bool) -> impl Fn(&H, &H::State, bool) -> bool {
	move |model, observation, terminal| terminal && pred(model, observation)
}

impl<'a, H: History + 'a, D, S> Histories<'a, H, D, S> {
	/// Repeat initialization, steps, offers, and rule checks, comparing acceptance and observable
	/// rule or goal results. Differences invisible to those callbacks cannot be detected.
	///
	/// # Panics
	///
	/// If the repeated evaluations disagree.
	pub fn audit(self) -> Self {
		Self { audit: true, ..self }
	}

	/// Admit at most `n` distinct histories, the empty one included, ending with
	/// [`Error::Exceeded`] by [`Bound::Histories`] once one more is accepted within the depth and
	/// every admitted one is checked. The rules are not checked on the histories left out. With `n`
	/// zero, nothing is admitted or checked, and every [`Stats`] count is zero.
	///
	/// A backstop for a model that branches: the depth still says what a pass means.
	///
	/// ```
	/// use klaw::{History, HistoryStep, Rules, Transition};
	/// struct Any;
	/// impl History for Any {
	///     type Event = u8;
	///     type State = ();
	///     fn init(&self, _: &mut Rules) {}
	///     fn events(&self, _: &[u8], _: &(), out: &mut Vec<u8>) { out.extend([0, 1, 2]); }
	///     fn step(&self, _: (), _: &u8, cx: HistoryStep<'_, ()>) -> Transition { cx.accept(()) }
	/// }
	/// let search = klaw::history(Any).max_histories(5).up_to(20);
	/// let Err(klaw::Error::Exceeded(exceeded)) = search.check() else { panic!() };
	/// assert_eq!(exceeded.bound, klaw::Bound::Histories(5));
	/// assert_eq!(exceeded.levels, [1, 3, 1]);
	/// assert_eq!(exceeded.trace, [0, 1]);
	/// ```
	pub fn max_histories(self, n: usize) -> Self {
		Self {
			histories: Some(n),
			..self
		}
	}

	/// Call `f` on the calling thread, always in [`Explore`](crate::SearchPhase::Explore), before
	/// extending each level of histories and every 256 replays on one thread. Parallel searches
	/// poll at level boundaries and between worker chunks, so the cadence and stopping point
	/// can vary with the thread count. The callback needs neither `Send` nor `Sync` and can be set
	/// before or after [`threads`](Histories::threads).
	///
	/// Once `f` breaks it
	/// is not called again, and the search ends with [`Error::Exceeded`] by [`Bound::Stopped`],
	/// unless it has already found a broken rule, which it reports once it is done with the level.
	///
	/// The later of two callbacks wins.
	pub fn on_progress(self, f: impl FnMut(&Progress<'_>) -> ControlFlow<()> + 'a) -> Self {
		Self {
			progress: Hook::new(f),
			..self
		}
	}

	/// Require an accepted history `pred` holds of, given the model and its live state. It is asked at most once of each history, except a worker may replay a
	/// child after ignoring a goal panic that an earlier history made irrelevant. It must be
	/// `Sync`, though the model need not be.
	///
	/// # Panics
	///
	/// If the name is already registered.
	pub fn cover(
		mut self,
		name: impl Into<Cow<'static, str>>,
		pred: impl Fn(&H, &H::State) -> bool + Sync + 'a,
	) -> Self {
		self.goals.add(name, Box::new(any(pred)));
		self
	}

	/// As [`cover`](Histories::cover), for a terminal history: one with no accepted extension, so
	/// its [quiet rule](History::quiet) is checked. A history at an [`up_to`](Histories::up_to)
	/// depth is never terminal, so cutting one off there does not meet the goal.
	pub fn cover_quiet(
		mut self,
		name: impl Into<Cow<'static, str>>,
		pred: impl Fn(&H, &H::State) -> bool + Sync + 'a,
	) -> Self {
		self.goals.add(name, Box::new(quiet(pred)));
		self
	}
}

/// A passing history search: every rule held and every registered goal was reached.
#[non_exhaustive]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Report<E> {
	/// Counts from the complete search.
	pub stats: Stats,
	witnesses: Vec<Witness<Vec<E>>>,
}

impl<E> Report<E> {
	/// The first shortest history reaching a goal in offer order, or `None` if no goal has the
	/// name.
	pub fn witness(&self, name: &str) -> Option<&[E]> {
		let witness = self.witnesses.iter().find(|witness| witness.name == name)?;
		Some(&witness.path)
	}

	/// One shortest witness per goal, in registration order.
	pub fn witnesses(&self) -> &[Witness<Vec<E>>] {
		&self.witnesses
	}
}

impl<H: History> Histories<'_, H> {
	/// Check every accepted history with at most the depth's events, breadth first, and return
	/// a shortest one breaking a rule: one its [step](History::step) names, the
	/// [invariant](History::invariant), or the [quiet rule](History::quiet) for a terminal
	/// history, which no event extends. At an [`up_to`](Histories::up_to) depth nothing is
	/// extended, so no quiet rule is checked there and a pass proves the rules only up to it. At a
	/// [`max_depth`](Histories::max_depth), a history any event extends is [`Exceeded`] unless a
	/// rule is broken. A pass also requires every [`cover`](Histories::cover) goal, over which a
	/// broken rule or an exceeded depth takes precedence.
	///
	/// Of the shortest, a broken step rule or invariant comes before a broken quiet rule, then
	/// the first in the order histories are offered. [`Stats::distinct`] counts the histories checked, the
	/// empty one included, [`Stats::quiet`] the terminal ones whose quiet rule was checked, and
	/// [`Stats::queue`] the widest level kept to extend.
	///
	/// # Panics
	///
	/// If initialization fails to establish the empty history, if a terminal history breaks a rule while
	/// settling, or if a refused step breaks a rule
	/// broke a rule, or past 2^32 histories kept to extend.
	///
	/// If the model panics, such as by a production `debug_assert!`, again with a `String` naming
	/// the history it was evaluating before the original message. A payload that is not a string
	/// is resumed after printing it. Histories are evaluated breadth first, so it is a shortest
	/// one panicking in [`init`](History::init), [`step`](History::step), [`events`](History::events), or the
	/// [invariant](History::invariant).
	pub fn check(mut self) -> Result<Report<H::Event>, Error<Vec<H::Event>>> {
		let evaluator = Evaluator {
			model: &self.model,
			audit: self.audit,
			mode: Check,
			settles: true,
			goals: &self.goals.0,
		};
		match search(&evaluator, self.depth.0, self.histories, &mut self.progress, |_| {
			Vec::new()
		}) {
			Outcome::Complete(stats, hits) => {
				let depths = hits.iter().map(|hit| hit.as_ref().map(Vec::len));
				self.goals.require(stats, depths)?;
				let names = self.goals.0.into_iter().map(|(name, _)| name);
				let witnesses = (names.zip(hits.into_iter().flatten()))
					.map(|(name, path)| Witness { name, path })
					.collect();
				Ok(Report { stats, witnesses })
			}
			Outcome::Hit(breach, stats, events) => Err(broken(breach, stats, events)),
			Outcome::Exceeded(exceeded) => Err(Error::Exceeded(exceeded)),
		}
	}

	/// A shortest accepted history with at most the depth's events whose observation `goal`
	/// holds of, the first offered of those, `None` once every one is checked without it, or
	/// [`Exceeded`] if a history also reaches past [`max_depth`](Histories::max_depth). `goal` is
	/// asked once of each history, and the search returns as soon as it holds. It also receives
	/// the model, so it can ask about any rule, broken or not: rules are not checked, so the
	/// search goes on past a broken step rule, invariant, or quiet rule.
	///
	/// # Panics
	///
	/// As [`check`](Histories::check), or if [`cover`](Histories::cover) or
	/// [`cover_quiet`](Histories::cover_quiet) registered a goal, which this would not check.
	pub fn find(self, goal: impl Fn(&H, &H::State) -> bool) -> Found<H::Event> {
		self.seek(false, any(goal))
	}

	/// As [`find`](Histories::find), for a terminal history, as
	/// [`cover_quiet`](Histories::cover_quiet) defines it. It shows only that the history is
	/// reachable, not that its [quiet rule](History::quiet) passes.
	pub fn find_quiet(self, goal: impl Fn(&H, &H::State) -> bool) -> Found<H::Event> {
		self.seek(true, quiet(goal))
	}

	fn seek(mut self, settles: bool, goal: impl Fn(&H, &H::State, bool) -> bool) -> Found<H::Event> {
		assert!(
			self.goals.is_empty(),
			"`.find*()` does not check registered `.cover*()` goals: run it on a search without \
			 them, or end this one with `.check()`"
		);
		let evaluator = Evaluator {
			model: &self.model,
			audit: self.audit,
			mode: Find,
			settles,
			goals: &[(Cow::Borrowed("find"), goal)],
		};
		match search(&evaluator, self.depth.0, self.histories, &mut self.progress, |_| {
			Vec::new()
		}) {
			Outcome::Complete(..) => Ok(None),
			Outcome::Hit((), _, events) => Ok(Some(events)),
			Outcome::Exceeded(exceeded) => Err(exceeded),
		}
	}
}

/// The error of a check that covered `stats` and whose shortest failure is `events`.
fn broken<E>(breach: Breach, stats: Stats, events: Vec<E>) -> Error<Vec<E>> {
	Error::Violation(Box::new(breach.violation(events, Some(stats))))
}

/// The rule and history prefix that led to the failure.
impl<E: fmt::Debug> fmt::Display for Violation<Vec<E>> {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		let events = self.trace();
		write!(f, "{} broken after {} events: {events:?}", self.rule, events.len())?;
		if let Counterexample::Lasso { cycle, .. } = &self.path {
			write!(f, " then {cycle:?} forever")?;
		}
		Ok(())
	}
}

impl<E: fmt::Debug> fmt::Display for Exceeded<Vec<E>> {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		self.summary(f, "histories")?;
		write!(f, ", reaching: {:?}", self.trace)
	}
}

/// How a search ended.
enum Outcome<E, H> {
	/// Every history up to the depth checked, with each goal's first shortest witness.
	Complete(Stats, Vec<Option<Vec<E>>>),
	/// A rule broken or a goal met, as the [`Mode`] says, by this history, with what the search
	/// covered until then.
	Hit(H, Stats, Vec<E>),
	/// A history reaches past a bound, or the caller stopped the search, without a verdict.
	Exceeded(Box<Exceeded<Vec<E>>>),
}

/// An accepted history kept to extend: its parent's index, where the empty history is 0 and
/// the `i`th node is history `i + 1`, and the event extending it.
struct Node<E> {
	parent: u32,
	event: E,
}

/// Result of evaluating one history, after its observation is dropped.
#[derive(Debug, PartialEq, Eq)]
enum Verdict<H> {
	/// `step` refused it.
	Disabled,
	/// It broke a step rule or an invariant.
	Broken(H),
	/// It was accepted and passed the rules, and these goals hold of it.
	Accepted(Vec<usize>),
}

/// The events two evaluations of one history offered, the second only when auditing, kept to
/// reuse their buffers.
struct Scratch<E>([Vec<E>; 2]);

impl<E> Default for Scratch<E> {
	fn default() -> Self {
		Self([Vec::new(), Vec::new()])
	}
}

/// Evaluates one history at a time, on whichever thread calls it.
struct Evaluator<'a, H, D, G> {
	model: &'a H,
	/// Whether to evaluate everything twice, panicking where the two differ.
	audit: bool,
	/// Whether to check the rules.
	mode: D,
	/// Whether to settle a terminal history for its quiet rule or quiet goals.
	settles: bool,
	goals: &'a [(Cow<'static, str>, G)],
}

impl<H: History, D: Mode, G: Fn(&H, &H::State, bool) -> bool> Evaluator<'_, H, D, G> {
	/// Initialize a native history and evaluate its rules and offers without replaying a path.
	fn init_native(
		&self,
		path: &[H::Event],
		want_events: bool,
		hits: &[Option<Vec<H::Event>>],
		offered: &mut Vec<H::Event>,
	) -> Result<(Verdict<D::Hit>, H::State), GoalPanic> {
		let mut rules = Rules::new();
		let state = blame(|| self.model.init(&mut rules), || context("`init`", &path, None));
		if let Some(rule) = rules.broken()
			&& let Some(hit) = self.mode.rule(ViolationKind::StepRule, || Err(rule))
		{
			return Ok((Verdict::Broken(hit), state));
		}
		self.evaluate_state(path, state, want_events, hits, offered)
	}

	/// Evaluate an already-owned native state, returning it so a caller can extend it once more.
	fn evaluate_state(
		&self,
		path: &[H::Event],
		state: H::State,
		want_events: bool,
		hits: &[Option<Vec<H::Event>>],
		offered: &mut Vec<H::Event>,
	) -> Result<(Verdict<D::Hit>, H::State), GoalPanic> {
		offered.clear();
		let invariant = || blame(|| self.model.invariant(&state), || context("`invariant`", &path, None));
		if let Some(hit) = self.mode.rule(ViolationKind::Invariant, invariant) {
			return Ok((Verdict::Broken(hit), state));
		}
		if want_events {
			blame(
				|| self.model.events(path, &state, offered),
				|| context("`events`", &path, None),
			);
		}
		let holding = self.holding(path, &state, false, hits)?;
		Ok((Verdict::Accepted(holding), state))
	}

	/// Apply one event to an owned native state without reconstructing its prefix.
	#[allow(
		clippy::too_many_arguments,
		reason = "the evaluator keeps the hot step path allocation-free"
	)]
	fn step_native(
		&self,
		path: &[H::Event],
		state: H::State,
		event: &H::Event,
		check: bool,
		want_events: bool,
		hits: &[Option<Vec<H::Event>>],
		offered: &mut Vec<H::Event>,
	) -> NativeStepResult<D::Hit, H::State> {
		let mut output = None;
		let mut broken = None;
		let cx = HistoryStep::new(&mut output, &mut broken);
		let _ = blame(
			|| self.model.step(state, event, cx),
			|| context("`step`", &path, Some(event)),
		);
		let Some(state) = output else {
			return Ok((Verdict::Disabled, None));
		};
		offered.clear();
		if check
			&& let Some(rule) = broken
			&& let Some(hit) = self.mode.rule(ViolationKind::StepRule, || Err(rule))
		{
			return Ok((Verdict::Broken(hit), Some(state)));
		}
		if !check {
			return Ok((Verdict::Accepted(Vec::new()), Some(state)));
		}
		let invariant = || {
			blame(
				|| self.model.invariant(&state),
				|| context("`invariant`", &path, Some(event)),
			)
		};
		if let Some(hit) = self.mode.rule(ViolationKind::Invariant, invariant) {
			return Ok((Verdict::Broken(hit), Some(state)));
		}
		if want_events {
			blame(
				|| self.model.events(path, &state, offered),
				|| context("`events`", &path, None),
			);
		}
		let holding = self.holding(path, &state, false, hits)?;
		Ok((Verdict::Accepted(holding), Some(state)))
	}

	fn replay_native_clean(&self, path: &[H::Event]) -> H::State {
		let mut _rules = Rules::new();
		let mut state = self.model.init(&mut _rules);
		for event in path {
			let mut output = None;
			let mut _broken = None;
			let cx = HistoryStep::new(&mut output, &mut _broken);
			let _ = blame(
				|| self.model.step(state, event, cx),
				|| context("`step`", &path, Some(event)),
			);
			state = output.expect("accepted history refused while rebuilding");
		}
		state
	}

	fn settle_native(
		&self,
		path: &[H::Event],
		state: &H::State,
		hits: &[Option<Vec<H::Event>>],
	) -> Result<Settled<D::Hit>, GoalPanic> {
		let quiet = || blame(|| self.model.quiet(state), || context("`quiet`", &path, None));
		let verdict = self.mode.rule(ViolationKind::Quiet, quiet).map_or(Ok(()), Err);
		Ok((verdict, self.holding(path, state, true, hits)?))
	}
	/// The goals holding of `observation`, told whether it is known to be terminal. Witnessed goals are skipped
	/// unless auditing, so an audit compares every goal on every replay.
	fn holding(
		&self,
		path: &[H::Event],
		observation: &H::State,
		terminal: bool,
		hits: &[Option<Vec<H::Event>>],
	) -> Result<Vec<usize>, GoalPanic> {
		let mut holding = Vec::new();
		for (index, ((name, goal), hit)) in self.goals.iter().zip(hits).enumerate() {
			if self.audit || hit.is_none() {
				let result = std::panic::catch_unwind(AssertUnwindSafe(|| {
					blame(
						|| goal(self.model, observation, terminal),
						|| context(format_args!("goal {name:?}"), &path, None),
					)
				}));
				match result {
					Ok(true) => holding.push(index),
					Ok(false) => {}
					Err(payload) => return Err((index, payload)),
				}
			}
		}
		Ok(holding)
	}

	/// The names of goals two evaluations disagree on.
	fn differ(&self, a: &[usize], b: &[usize]) -> Vec<&str> {
		(self.goals.iter().enumerate())
			.filter(|(index, _)| a.contains(index) != b.contains(index))
			.map(|(_, (name, _))| name.as_ref())
			.collect()
	}

	/// Every replay and the rule it broke, if the [`Mode`] checks rules, naming its history if it panics.
	fn replay(&self, path: &[H::Event]) -> (Result<H::State, Disabled>, Option<D::Hit>) {
		let mut init_rules = Rules::new();
		let mut state = blame(|| self.model.init(&mut init_rules), || context("`init`", &path, None));
		if let Some(rule) = init_rules.broken()
			&& let Some(hit) = self.mode.rule(ViolationKind::StepRule, || Err(rule))
		{
			return (Ok(state), Some(hit));
		}
		for event in path {
			let mut output = None;
			let mut broken = None;
			let cx = HistoryStep::new(&mut output, &mut broken);
			let _ = blame(
				|| self.model.step(state, event, cx),
				|| context("`step`", &path, Some(event)),
			);
			if let Some(rule) = broken
				&& let Some(hit) = self.mode.rule(ViolationKind::StepRule, || Err(rule))
			{
				return (
					Ok(output.expect("a rule-breaking step must accept its state")),
					Some(hit),
				);
			}
			state = match output {
				Some(next) => next,
				None => return (Err(Disabled), None),
			};
		}
		(Ok(state), None)
	}

	/// Replay `path` and check it, leaving the events it offers, if wanted, in `offered`. The
	/// observation is dropped before another replay, as it can own the production object itself
	/// and need not support equality or formatting.
	fn evaluate_once(
		&self,
		path: &[H::Event],
		want_events: bool,
		hits: &[Option<Vec<H::Event>>],
		offered: &mut Vec<H::Event>,
	) -> Result<Verdict<D::Hit>, GoalPanic> {
		offered.clear();
		let (Ok(observation), broken) = self.replay(path) else {
			return Ok(Verdict::Disabled);
		};
		if let Some(hit) = broken {
			return Ok(Verdict::Broken(hit));
		}
		let invariant = || {
			blame(
				|| self.model.invariant(&observation),
				|| context("`invariant`", &path, None),
			)
		};
		if let Some(hit) = self.mode.rule(ViolationKind::Invariant, invariant) {
			return Ok(Verdict::Broken(hit));
		}
		if want_events {
			blame(
				|| self.model.events(path, &observation, offered),
				|| context("`events`", &path, None),
			);
		}
		Ok(Verdict::Accepted(self.holding(path, &observation, false, hits)?))
	}

	/// Evaluate `path`, appending the events it offers, if wanted and accepted, to `offers`.
	fn evaluate(
		&self,
		path: &[H::Event],
		want_events: bool,
		hits: &[Option<Vec<H::Event>>],
		scratch: &mut Scratch<H::Event>,
		offers: &mut Vec<H::Event>,
	) -> Result<Verdict<D::Hit>, GoalPanic> {
		let Scratch([offered, repeated]) = scratch;
		let verdict = self.evaluate_once(path, want_events, hits, offered)?;
		if self.audit {
			// The first observation is dropped before the second replay runs. Require identical
			// acceptance, verdicts, goal answers, and offered events.
			let second = self.evaluate_once(path, want_events, hits, repeated)?;
			match (&verdict, &second) {
				(Verdict::Disabled, Verdict::Disabled) => {}
				(Verdict::Disabled, _) | (_, Verdict::Disabled) => {
					assert_eq!(verdict, second, "replay after {path:?}");
				}
				(Verdict::Broken(_), _) | (_, Verdict::Broken(_)) => {
					assert_eq!(verdict, second, "replay/invariant after {path:?}");
				}
				(Verdict::Accepted(a), Verdict::Accepted(b)) => {
					let differs = self.differ(a, b);
					assert!(differs.is_empty(), "replay/goal {differs:?} after {path:?}");
					assert_eq!(offered, repeated, "events after {path:?}");
				}
			}
		}
		if matches!(verdict, Verdict::Accepted(_)) {
			offers.append(offered);
		}
		Ok(verdict)
	}

	/// Replay a terminal history again for its quiet rule, where checked, and quiet goals.
	fn settle_quiet(&self, path: &[H::Event], hits: &[Option<Vec<H::Event>>]) -> Result<Settled<D::Hit>, GoalPanic> {
		let once = || -> Result<_, GoalPanic> {
			let (result, broken) = self.replay(path);
			let Some(observation) = result.ok() else {
				return Ok(None);
			};
			if let Some(rule) = broken {
				panic!(
					"an accepted history broke rule {rule:?} on another replay after {path:?}: replay must be deterministic"
				);
			}
			let quiet = || blame(|| self.model.quiet(&observation), || context("`quiet`", &path, None));
			let verdict = self.mode.rule(ViolationKind::Quiet, quiet).map_or(Ok(()), Err);
			Ok(Some((verdict, self.holding(path, &observation, true, hits)?)))
		};
		let settled = once()?;
		if self.audit {
			let second = once()?;
			assert_eq!(settled.is_some(), second.is_some(), "replay/quiet after {path:?}");
			if let (Some((a, x)), Some((b, y))) = (&settled, &second) {
				assert_eq!(a, b, "replay/quiet after {path:?}");
				let differs = self.differ(x, y);
				assert!(differs.is_empty(), "replay/goal {differs:?} after {path:?}");
			}
		}
		Ok(settled.unwrap_or_else(|| {
			panic!("an accepted history no longer replays after {path:?}: replay must be deterministic")
		}))
	}

	/// Whether `path` replays, checking nothing else of it.
	fn accepts(&self, path: &[H::Event]) -> bool {
		// Only acceptance matters here: a rule this history breaks is not a shortest one.
		let once = || {
			let (result, broken) = self.replay(path);
			(result.is_ok(), broken)
		};
		let first = once();
		if self.audit {
			assert_eq!(first, once(), "replay after {path:?}");
		}
		first.0
	}
}

/// Record `path` as the witness of each goal in `holding` without one, returning whether any
/// holds. Histories are evaluated, and terminal ones confirmed, shortest first in the order
/// they are offered, so a goal's first witness is the one to keep.
fn witness<E: Clone>(hits: &mut [Option<Vec<E>>], holding: &[usize], path: &[E]) -> bool {
	for &goal in holding {
		hits[goal].get_or_insert_with(|| path.to_vec());
	}
	!holding.is_empty()
}

/// Each event of `offers` at its first position.
fn distinct<E: Eq + fmt::Debug>(offers: &[E]) -> Vec<&E> {
	offers
		.iter()
		.enumerate()
		.filter(|&(position, event)| !offers[..position].contains(event))
		.map(|(_, event)| event)
		.collect()
}

/// Write the events of `history`, an index as in [`Node`], over `path`.
fn write_path<E: Clone>(nodes: &[Node<E>], history: usize, path: &mut Vec<E>) {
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
fn offered<'a, E>(offers: &'a [E], ends: &[usize], slot: usize) -> &'a [E] {
	let start = if slot == 0 { 0 } else { ends[slot - 1] };
	&offers[start..ends[slot]]
}

/// The outcome of a search its caller stopped, about to extend `events`.
fn stopped<E, H>(stats: Stats, levels: Vec<usize>, events: Vec<E>) -> Outcome<E, H> {
	Outcome::Exceeded(Box::new(Exceeded {
		bound: Bound::Stopped,
		stats,
		levels,
		trace: events,
	}))
}

/// How many histories a search replays between two calls of
/// [`on_progress`](Histories::on_progress) within a level, a power of two. Tests poll at every one,
/// to stop at each.
const POLL: usize = if cfg!(test) { 1 } else { 256 };

/// The parents a search is about to extend.
struct Level<'a, E> {
	nodes: &'a [Node<E>],
	/// Their indices, as in [`Node`].
	parents: Range<usize>,
	/// Slot of the first parent to extend, and replays left before the next poll.
	slot: usize,
	budget: usize,
	offers: &'a [E],
	/// Where each parent's offers end.
	ends: &'a [usize],
	/// Whether their children are extended in turn, so what those offer is wanted.
	keep: bool,
	/// Whether their children are past a bound, so one accepted is all each parent needs.
	past: bool,
	/// How many children the search may still admit.
	room: usize,
	/// Goals that were unreached before this level started.
	hits: &'a [Option<Vec<E>>],
}

/// What extending one parent ahead of the search found, as far as one thread would extend it.
struct Extended<E, H> {
	/// Each distinct offer's verdict in order, with the events an accepted one offers in turn.
	children: Vec<(Verdict<H>, Vec<E>)>,
	/// The parent's quiet rule, where every offer was refused.
	quiet: Option<Settled<H>>,
	/// What panicked: the child after `children`, or the quiet rule where every offer was refused.
	panic: Option<Payload>,
	/// Goal predicate panics in the order they occurred.
	goal_panics: Vec<GoalPanic>,
}

/// A native history state kept by the serial incremental search. States never cross a worker
/// boundary. A parent owns its state until the last offer consumes it, which makes single-offer
/// chains advance without rebuilding their prefix.
struct IncrementalEntry<E, S> {
	path: Vec<E>,
	state: Option<S>,
	offers: Vec<E>,
}

impl<E, H> Default for Extended<E, H> {
	fn default() -> Self {
		Self {
			children: Vec::new(),
			quiet: None,
			panic: None,
			goal_panics: Vec::new(),
		}
	}
}

/// Search every history of the model up to `limit`'s depth breadth first, recording each goal's
/// first shortest witness, and stopping at what the evaluator's [`Mode`] says, once more than
/// `histories` are accepted, or when `progress` says.
///
/// Whether a history is terminal is known only once its children are replayed, after its
/// observation is dropped, so a terminal one is replayed again to ask what needs that.
///
/// `ahead` may extend a level's first parents before the search reaches them, such as on several
/// threads. The search takes what it found in the order one thread would find it, and evaluates
/// each history it left out only once reached, so it decides nothing but who replays.
fn search<H: History, D: Mode, G: Fn(&H, &H::State, bool) -> bool>(
	evaluator: &Evaluator<'_, H, D, G>,
	limit: Limit,
	histories: Option<usize>,
	progress: &mut Hook<'_>,
	ahead: impl Fn(&Level<'_, H::Event>) -> Vec<Extended<H::Event, D::Hit>>,
) -> Outcome<H::Event, D::Hit> {
	if !evaluator.audit
		&& ahead(&Level {
			nodes: &[],
			parents: 0..0,
			slot: 0,
			budget: 0,
			offers: &[],
			ends: &[],
			keep: false,
			past: false,
			room: 0,
			hits: &[],
		})
		.is_empty()
	{
		return search_incremental(evaluator, limit, histories, progress);
	}
	// The longest histories checked, and the longest replayed: under `max_depth`, one event more,
	// each only to settle whether the history it extends is terminal.
	let (depth, last) = match limit {
		Limit::MaxDepth(depth) => (depth, depth.saturating_add(1)),
		Limit::UpTo(depth) => (depth, depth),
	};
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
	let mode = evaluator.mode;
	let mut scratch = Scratch::default();
	let mut hits = vec![None; evaluator.goals.len()];
	let mut path = Vec::new();
	let mut current_offers: Vec<H::Event> = Vec::new();
	let mut current_ends: Vec<usize> = Vec::new();
	let mut stats = Stats {
		queue: usize::from(last > 0),
		..Stats::START
	};
	let root = if evaluator.audit {
		evaluator
			.evaluate(&path, last > 0, &hits, &mut scratch, &mut current_offers)
			.map(|verdict| (verdict, None))
	} else {
		evaluator
			.init_native(&path, last > 0, &hits, &mut current_offers)
			.map(|(verdict, state)| (verdict, Some(state)))
	};
	let (root_verdict, mut root_state) = root.unwrap_or_else(|(_, payload)| resume_unwind(payload));
	match root_verdict {
		Verdict::Disabled => panic!("the empty history is disabled: a history model must accept it"),
		Verdict::Broken(hit) => return Outcome::Hit(hit, stats, path),
		Verdict::Accepted(holding) => {
			if witness(&mut hits, &holding, &path)
				&& let Some(hit) = mode.found()
			{
				return Outcome::Hit(hit, stats, path);
			}
			if last > 0 {
				current_ends.push(current_offers.len());
			}
		}
	}

	let mut nodes: Vec<Node<H::Event>> = Vec::new();
	// The indices of the histories one event shorter than those being built.
	let mut level = 0..1;
	let mut next_offers: Vec<H::Event> = Vec::new();
	let mut next_ends: Vec<usize> = Vec::new();
	let mut carried_state = None;
	// The histories accepted of each length.
	let mut levels = vec![1];
	// The first bound passed, and the first history past it, reported once every admitted history is
	// checked without a verdict.
	let mut exceeded: Option<(Bound, Vec<H::Event>)> = None;
	for length in 1..=last {
		// The last level is never extended, so it is not kept.
		let keep = length < last;
		// Past a bound, a history only shows that the one it extends is not terminal.
		let past = length > depth || exceeded.is_some();
		let before = stats.distinct;
		// A child's broken rule, reported once the level's shorter histories are settled.
		let mut pending = None;
		next_offers.clear();
		next_ends.clear();
		let mut extended = Vec::new().into_iter();
		let single_parent_level = level.len() == 1;
		let mut next_state = None;
		// Extending a parent replays each child, and settling a terminal one replays it, which may be
		// all a level does.
		let count = |stats: &Stats| stats.generated + stats.refused + stats.quiet;
		// The count to call `progress` at next, past every one if there is none. The first parent is
		// extended after calling it.
		let mut due = progress.now(count(&stats));
		for parent in level.clone() {
			write_path(&nodes, parent, &mut path);
			let slot = parent - level.start;
			let parent_events = offered(&current_offers, &current_ends, slot);
			let event_count = distinct(parent_events).len();
			let mut parent_state = if !evaluator.audit {
				if length == 1 && parent == 0 {
					root_state.take()
				} else if single_parent_level {
					carried_state.take()
				} else {
					None
				}
			} else {
				None
			};
			// Poll before dispatch, then drain the whole batch in order. The budget covers
			// all its offers and possible quiet replays, so no poll skips a completed rule.
			if extended.len() == 0 && (slot == 0 || progress.is_set() && pending.is_none()) {
				let replayed = count(&stats);
				if replayed == due {
					let extending = Stats {
						depth: length - 1,
						..stats
					};
					if progress.explore(extending, &levels) {
						return stopped(extending, levels, path);
					}
					due = progress.due(replayed, POLL);
				}
				extended = ahead(&Level {
					nodes: &nodes,
					parents: level.clone(),
					slot,
					budget: due - replayed,
					offers: &current_offers,
					ends: &current_ends,
					keep,
					past,
					room: histories.map_or(usize::MAX, |n| n - stats.distinct),
					hits: &hits,
				})
				.into_iter();
				// Completed worker batches are drained in parent order before polling again.
				if extended.len() != 0 {
					due = usize::MAX;
				}
			}
			let last_in_batch = extended.len() == 1;
			let Extended {
				children,
				quiet: settled,
				mut panic,
				goal_panics,
			} = extended.next().unwrap_or_default();
			let mut children = children.into_iter();
			let mut goal_panics = goal_panics.into_iter();
			let mut enabled = false;
			let mut events = distinct(parent_events).into_iter();
			let mut event_index = 0;
			let mut child_offers = Vec::new();
			loop {
				// Before each child, and before a parent with none.
				let replayed = count(&stats);
				if replayed == due {
					// A rule already broken is reported once the level is done, as if never told to stop.
					// The level being extended is the last in `levels`, though its first child is counted.
					let extending = Stats {
						depth: length - 1,
						..stats
					};
					if progress.explore(extending, &levels) && pending.is_none() {
						return stopped(extending, levels, path);
					}
					due = progress.due(replayed, POLL);
				}
				let Some(event) = events.next() else {
					break;
				};
				event_index += 1;
				path.push(event.clone());
				// A child past a bound, whose rules are not checked.
				let beyond = past || histories.is_some_and(|n| stats.distinct >= n);
				// Such children, or any once one's broken rule is pending, only matter to settle whether
				// each parent is terminal, which one accepted child does.
				let probe = beyond || pending.is_some();
				let want_events = keep && !probe;
				let verdict = match children.next() {
					Some((verdict, mut offers)) => {
						if want_events {
							next_offers.append(&mut offers);
						}
						verdict
					}
					None => {
						if let Some((goal, payload)) = goal_panics.next()
							&& (past || !probe)
							&& (evaluator.audit || hits[goal].is_none())
						{
							resume_unwind(payload);
						}
						// Probing, one thread would only replay this child, not reach a panic in its rules
						// or offers, so a panic ahead is not its own. In a level wholly past a bound, a
						// thread only replayed it too.
						if (past || !probe)
							&& let Some(payload) = panic.take()
						{
							resume_unwind(payload);
						}
						if !probe {
							if !evaluator.audit {
								let state = if event_index == event_count {
									parent_state
										.take()
										.unwrap_or_else(|| evaluator.replay_native_clean(&path[..path.len() - 1]))
								} else {
									evaluator.replay_native_clean(&path[..path.len() - 1])
								};
								let (verdict, child_state) = evaluator
									.step_native(&path, state, event, true, want_events, &hits, &mut child_offers)
									.unwrap_or_else(|(_, payload)| resume_unwind(payload));
								if single_parent_level
									&& event_count == 1
									&& want_events
									&& matches!(verdict, Verdict::Accepted(_))
								{
									next_state = child_state;
								}
								if want_events && matches!(verdict, Verdict::Accepted(_)) {
									next_offers.append(&mut child_offers);
								}
								verdict
							} else {
								evaluator
									.evaluate(&path, want_events, &hits, &mut scratch, &mut next_offers)
									.unwrap_or_else(|(_, payload)| resume_unwind(payload))
							}
						} else if !evaluator.audit {
							let state = if event_index == event_count {
								parent_state
									.take()
									.unwrap_or_else(|| evaluator.replay_native_clean(&path[..path.len() - 1]))
							} else {
								evaluator.replay_native_clean(&path[..path.len() - 1])
							};
							evaluator
								.step_native(&path, state, event, false, false, &hits, &mut child_offers)
								.unwrap_or_else(|(_, payload)| resume_unwind(payload))
								.0
						} else if evaluator.accepts(&path) {
							Verdict::Accepted(Vec::new())
						} else {
							Verdict::Disabled
						}
					}
				};
				if verdict == Verdict::Disabled {
					stats.refused += 1;
				} else {
					enabled = true;
					stats.generated += 1;
					if beyond {
						exceeded.get_or_insert_with(|| {
							let bound = match histories {
								Some(n) if stats.distinct >= n => Bound::Histories(n),
								_ => Bound::Depth(depth),
							};
							(bound, path.clone())
						});
					} else {
						stats.distinct += 1;
						stats.depth = length;
					}
				}
				match verdict {
					Verdict::Disabled => {}
					// Only a child extended ahead was checked.
					Verdict::Broken(_) if beyond => {}
					Verdict::Broken(hit) => {
						// Probing, a child extended ahead may break a rule after the first that did.
						pending.get_or_insert_with(|| (hit, path.clone()));
					}
					Verdict::Accepted(holding) => {
						if !beyond
							&& witness(&mut hits, &holding, &path)
							&& let Some(hit) = mode.found()
						{
							return Outcome::Hit(hit, stats, path);
						}
						if want_events {
							let Ok(parent) = u32::try_from(parent) else {
								panic!("more than 2^32 histories kept to extend");
							};
							next_ends.push(next_offers.len());
							nodes.push(Node {
								parent,
								event: event.clone(),
							});
						}
					}
				}
				path.pop();
				if enabled && (exceeded.is_some() || pending.is_some()) {
					break;
				}
			}
			// The parent's children settled whether it is terminal, which alone costs a second
			// replay, so nothing else is stored.
			if !enabled {
				stats.quiet += 1;
				if evaluator.settles {
					if let Some((goal, payload)) = goal_panics.next()
						&& (evaluator.audit || hits[goal].is_none())
					{
						resume_unwind(payload);
					}
					let (verdict, holding) = match (settled, panic) {
						(Some((verdict, holding)), _) => (verdict, holding),
						(None, Some(payload)) => resume_unwind(payload),
						(None, None) if !evaluator.audit => {
							let state = parent_state
								.take()
								.unwrap_or_else(|| evaluator.replay_native_clean(&path));
							evaluator
								.settle_native(&path, &state, &hits)
								.unwrap_or_else(|(_, payload)| resume_unwind(payload))
						}
						(None, None) => evaluator
							.settle_quiet(&path, &hits)
							.unwrap_or_else(|(_, payload)| resume_unwind(payload)),
					};
					if let Err(hit) = verdict {
						return Outcome::Hit(hit, stats, path);
					}
					if witness(&mut hits, &holding, &path)
						&& let Some(hit) = mode.found()
					{
						return Outcome::Hit(hit, stats, path);
					}
				}
			}
			if last_in_batch {
				due = progress.now(count(&stats));
			}
		}
		if let Some((hit, events)) = pending {
			return Outcome::Hit(hit, stats, events);
		}
		if stats.distinct > before {
			levels.push(stats.distinct - before);
		}
		let next_level = level.end..nodes.len() + 1;
		carried_state = (next_level.len() == 1).then_some(next_state).flatten();
		level = next_level;
		std::mem::swap(&mut current_offers, &mut next_offers);
		std::mem::swap(&mut current_ends, &mut next_ends);
		if level.is_empty() {
			break;
		}
		stats.queue = stats.queue.max(level.len());
	}
	match exceeded {
		Some((bound, trace)) => Outcome::Exceeded(Box::new(Exceeded {
			bound,
			stats,
			levels,
			trace,
		})),
		None => Outcome::Complete(stats, hits),
	}
}

fn search_incremental<H: History, D: Mode, G: Fn(&H, &H::State, bool) -> bool>(
	evaluator: &Evaluator<'_, H, D, G>,
	limit: Limit,
	histories: Option<usize>,
	progress: &mut Hook<'_>,
) -> Outcome<H::Event, D::Hit> {
	let (depth, last) = match limit {
		Limit::MaxDepth(depth) => (depth, depth.saturating_add(1)),
		Limit::UpTo(depth) => (depth, depth),
	};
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
	let mut hits = vec![None; evaluator.goals.len()];
	let mut stats = Stats {
		queue: usize::from(last > 0),
		..Stats::START
	};
	let mut root_offers = Vec::new();
	let (root_verdict, root_state) = evaluator
		.init_native(&[], last > 0, &hits, &mut root_offers)
		.unwrap_or_else(|(_, payload)| resume_unwind(payload));
	if let Verdict::Broken(hit) = root_verdict {
		return Outcome::Hit(hit, stats, Vec::new());
	}
	if let Verdict::Accepted(holding) = &root_verdict
		&& witness(&mut hits, holding, &[])
		&& let Some(hit) = evaluator.mode.found()
	{
		return Outcome::Hit(hit, stats, Vec::new());
	}
	let mut current = vec![IncrementalEntry {
		path: Vec::new(),
		state: Some(root_state),
		offers: root_offers,
	}];
	let mut levels = vec![1];
	let mut exceeded: Option<(Bound, Vec<H::Event>)> = None;
	let count = |stats: &Stats| stats.generated + stats.refused + stats.quiet;
	let mut due;
	for length in 1..=last {
		let keep = length < last;
		let past = length > depth || exceeded.is_some();
		let before = stats.distinct;
		let extending = Stats {
			depth: length - 1,
			..stats
		};
		if progress.explore(extending, &levels) {
			return stopped(
				extending,
				levels,
				current.first().map_or_else(Vec::new, |entry| entry.path.clone()),
			);
		}
		due = progress.due(count(&stats), POLL);
		let mut next = Vec::new();
		let mut pending = None;
		for mut parent in current {
			if count(&stats) == due {
				let extending = Stats {
					depth: length - 1,
					..stats
				};
				if progress.explore(extending, &levels) && pending.is_none() {
					return stopped(extending, levels, parent.path.clone());
				}
				due = progress.due(count(&stats), POLL);
			}
			let distinct_offers: Vec<_> = distinct(&parent.offers).into_iter().cloned().collect();
			if distinct_offers.is_empty() {
				stats.quiet += 1;
				if evaluator.settles {
					let clean = parent
						.state
						.take()
						.unwrap_or_else(|| evaluator.replay_native_clean(&parent.path));
					let settled = evaluator
						.settle_native(&parent.path, &clean, &hits)
						.unwrap_or_else(|(_, payload)| resume_unwind(payload));
					if let Err(hit) = settled.0 {
						return Outcome::Hit(hit, stats, parent.path);
					}
					if witness(&mut hits, &settled.1, &parent.path)
						&& let Some(hit) = evaluator.mode.found()
					{
						return Outcome::Hit(hit, stats, parent.path);
					}
				}
				continue;
			}
			let mut enabled = false;
			let offer_count = distinct_offers.len();
			for (index, event) in distinct_offers.into_iter().enumerate() {
				if count(&stats) == due {
					let extending = Stats {
						depth: length - 1,
						..stats
					};
					if progress.explore(extending, &levels) && pending.is_none() {
						return stopped(extending, levels, parent.path.clone());
					}
					due = progress.due(count(&stats), POLL);
				}
				let mut child_path = parent.path.clone();
				child_path.push(event.clone());
				let beyond = past || histories.is_some_and(|n| stats.distinct >= n);
				let probe = beyond || pending.is_some();
				let want_events = keep && !probe;
				let state = if index + 1 == offer_count {
					parent
						.state
						.take()
						.unwrap_or_else(|| evaluator.replay_native_clean(&parent.path))
				} else {
					evaluator.replay_native_clean(&parent.path)
				};
				let mut child_offers = Vec::new();
				let (mut verdict, child_state) = evaluator
					.step_native(
						&child_path,
						state,
						&event,
						!probe,
						want_events,
						&hits,
						&mut child_offers,
					)
					.unwrap_or_else(|(_, payload)| resume_unwind(payload));
				if beyond && !matches!(verdict, Verdict::Disabled) {
					verdict = Verdict::Accepted(Vec::new());
				}
				match verdict {
					Verdict::Disabled => stats.refused += 1,
					Verdict::Broken(hit) => {
						stats.generated += 1;
						if !beyond {
							stats.distinct += 1;
							stats.depth = length;
						}
						pending.get_or_insert((hit, child_path.clone()));
						enabled = true;
					}
					Verdict::Accepted(holding) => {
						enabled = true;
						stats.generated += 1;
						if beyond {
							exceeded.get_or_insert_with(|| {
								let bound = match histories {
									Some(n) if stats.distinct >= n => Bound::Histories(n),
									_ => Bound::Depth(depth),
								};
								(bound, child_path.clone())
							});
						} else {
							stats.distinct += 1;
							stats.depth = length;
							if witness(&mut hits, &holding, &child_path)
								&& let Some(hit) = evaluator.mode.found()
							{
								return Outcome::Hit(hit, stats, child_path);
							}
							if want_events {
								let child_state = child_state.expect("accepted native step state");
								next.push(IncrementalEntry {
									path: child_path,
									state: (offer_count == 1).then_some(child_state),
									offers: child_offers,
								});
							}
						}
					}
				}
				if enabled && (pending.is_some() || exceeded.is_some()) {
					break;
				}
			}
			if !enabled {
				if count(&stats) == due {
					let extending = Stats {
						depth: length - 1,
						..stats
					};
					if progress.explore(extending, &levels) && pending.is_none() {
						return stopped(extending, levels, parent.path.clone());
					}
					due = progress.due(count(&stats), POLL);
				}
				stats.quiet += 1;
				if evaluator.settles {
					let clean = evaluator.replay_native_clean(&parent.path);
					let settled = evaluator
						.settle_native(&parent.path, &clean, &hits)
						.unwrap_or_else(|(_, payload)| resume_unwind(payload));
					if let Err(hit) = settled.0 {
						return Outcome::Hit(hit, stats, parent.path);
					}
					if witness(&mut hits, &settled.1, &parent.path)
						&& let Some(hit) = evaluator.mode.found()
					{
						return Outcome::Hit(hit, stats, parent.path);
					}
				}
			}
		}
		if let Some((hit, path)) = pending {
			return Outcome::Hit(hit, stats, path);
		}
		if stats.distinct > before {
			levels.push(stats.distinct - before);
		}
		if next.is_empty() {
			break;
		}
		stats.queue = stats.queue.max(next.len());
		current = next;
	}
	match exceeded {
		Some((bound, trace)) => Outcome::Exceeded(Box::new(Exceeded {
			bound,
			stats,
			levels,
			trace,
		})),
		None => Outcome::Complete(stats, hits),
	}
}

mod threads;

#[cfg(test)]
mod test;
