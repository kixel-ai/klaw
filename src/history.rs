//! Exact bounded history search over models whose state need not be cloneable or hashable.

use std::borrow::Cow;
use std::fmt;
use std::hash::Hash;
use std::ops::{ControlFlow, Range};
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};

use crate::audit::policy::{AuditReady, Audited, Exact, Unaudited};
use crate::builder::{Full, Parallel};
use crate::coverage::Goals;
use crate::error::Breach;
use crate::panic::{Payload, blame, context};
use crate::progress::Hook;
use crate::search::{Check, Find, Mode};
use crate::{Bound, Counterexample, Error, Exceeded, Progress, Report, Stats, Violation, ViolationKind};

mod key;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HistoryAudit {
	Off,
	Full,
	Merges,
}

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
	commit: HistoryCommit<'a>,
}

impl<'a, S> HistoryStep<'a, S> {
	/// Refuse the event. The state passed to `History::step` is dropped.
	pub fn refuse(self) -> crate::Transition {
		crate::Transition::new()
	}

	/// Accept the event without recording a step rule.
	pub fn accept(self, state: S) -> crate::Transition {
		*self.output = Some(state);
		self.commit.done()
	}

	/// Store `state` and borrow it while checking rules that depend on the resulting state.
	/// Finish with [`HistoryCommit::done`] to accept the event.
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
		*self.output = Some(state);
		(self.output.as_ref().expect("committed history state"), self.commit)
	}
}

/// The rule-checking half of a committed [`HistoryStep`].
#[must_use = "finish the accepted step with .done()"]
pub struct HistoryCommit<'a> {
	rules: &'a mut Rules,
	accepted: &'a mut bool,
}

impl HistoryCommit<'_> {
	/// Record the first failed step rule.
	pub fn rule(&mut self, result: Result<(), &'static str>) {
		self.rules.rule(result);
	}

	/// Break `rule` unless `holds`.
	pub fn require(&mut self, holds: bool, rule: &'static str) {
		self.rules.require(holds, rule);
	}

	/// Finish the accepted step.
	pub fn done(self) -> crate::Transition {
		*self.accepted = true;
		crate::Transition::new()
	}
}

/// A model advanced one event at a time without requiring its state to implement `Clone`, `Eq`,
/// or `Hash`. An unaudited search can keep a state when a level has just one history
/// with one distinct offer, and can otherwise move an accepted state into its first offer before
/// the search reaches that longer history. Other branches rebuild accepted prefixes by calling
/// [`init`](History::init) and [`step`](History::step) again. The same history must
/// always give the same results.
pub trait History {
	/// What the environment offers.
	type Event: Clone + Eq + fmt::Debug;
	/// The live state. It is moved into each step and never matched by the search.
	type State;

	/// Create the empty-history state, recording rules that apply before any event.
	fn init(&self, _cx: &mut Rules) -> Self::State;

	/// Push every event that may extend `history`, given the current state. Equal offers are
	/// evaluated once at their first position. Each offer is compared linearly against its prefix.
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

/// A state and the first rule broken while producing it.
struct Reached<S> {
	state: S,
	broken: Option<&'static str>,
}

fn init<H: History>(model: &H) -> Reached<H::State> {
	let mut rules = Rules::new();
	let state = blame(|| model.init(&mut rules), || context("`init`", &[(); 0], None));
	Reached {
		state,
		broken: rules.broken(),
	}
}

/// Only `accept` or `done` authorizes reading the staged state.
fn advance<H: History>(model: &H, state: H::State, prefix: &[H::Event], event: &H::Event) -> Option<Reached<H::State>> {
	let mut output = None;
	let mut rules = Rules::new();
	let mut accepted = false;
	let cx = HistoryStep {
		output: &mut output,
		commit: HistoryCommit {
			rules: &mut rules,
			accepted: &mut accepted,
		},
	};
	let _ = blame(
		|| model.step(state, event, cx),
		|| context("`step`", &prefix, Some(event)),
	);
	accepted.then(|| Reached {
		state: output.expect("accepted step stored its state"),
		broken: rules.broken(),
	})
}

/// Only replay a prefix already accepted by this search. A find ignores rules throughout.
fn rebuild<H: History>(model: &H, prefix: &[H::Event], mode: impl Mode) -> H::State {
	let clean = |reached: Reached<H::State>, path: &[H::Event]| {
		if let Some(rule) = reached.broken
			&& mode.rule(ViolationKind::StepRule, || Err(rule)).is_some()
		{
			panic!("replay/invariant after {path:?}: previously accepted prefix now breaks rule {rule:?}");
		}
		reached.state
	};
	let mut state = clean(init(model), &[]);
	for (i, event) in prefix.iter().enumerate() {
		let path = &prefix[..=i];
		let next = advance(model, state, &prefix[..i], event).unwrap_or_else(|| {
			panic!("accepted history refused while rebuilding {path:?}: replay must be deterministic")
		});
		state = clean(next, path);
	}
	state
}

/// A cursor that takes chosen history events while checking offers, step rules, invariants, and
/// quiet states. A failed event leaves the cursor at its last accepted prefix.
pub fn walk_history<H: History>(model: H) -> HistoryWalk<H> {
	let Reached { state, broken } = init(&model);
	HistoryWalk {
		model,
		state: Some(state),
		events: Vec::new(),
		init_rule: broken,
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
#[derive(Clone, PartialEq, Eq)]
pub enum HistoryWalkError<E> {
	/// The event was not offered, or [`History::step`] refused it.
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

const INVALID_WALK: &str = "cannot use a history walk after its model failed to rebuild the accepted prefix";

impl<H: History> HistoryWalk<H> {
	/// Take one offered event, preserving the prefix when it is refused or breaks a rule.
	///
	/// If the step or invariant panics, the cursor tries to rebuild its prefix and resumes
	/// the original panic even if rebuilding also panics. Discard the cursor if rebuilding fails.
	pub fn step(&mut self, event: H::Event) -> Result<&H::State, HistoryWalkError<H::Event>> {
		self.check_init()?;
		let offered = self.offers();
		if !offered.contains(&event) {
			return Err(HistoryWalkError::Disabled(Box::new(crate::Refusal {
				step: self.taken() + 1,
				event,
				offered: Some(offered),
			})));
		}
		let state = self.state.take().expect(INVALID_WALK);
		let restore = || rebuild(&self.model, &self.events, Check);
		let next = match catch_unwind(AssertUnwindSafe(|| self.apply(state, &event))) {
			Ok(Ok(next)) => next,
			Ok(Err(error)) => {
				self.state = Some(restore());
				return Err(error);
			}
			Err(payload) => {
				// A poisoned model may panic again. Keep the original callback and payload.
				self.state = catch_unwind(AssertUnwindSafe(restore)).ok();
				resume_unwind(payload);
			}
		};
		self.events.push(event);
		self.state = Some(next);
		Ok(self.state())
	}

	/// Take events in order up to the first refusal or broken rule.
	pub fn run(&mut self, events: impl IntoIterator<Item = H::Event>) -> Result<&H::State, HistoryWalkError<H::Event>> {
		self.check_init()?;
		for event in events {
			self.step(event)?;
		}
		Ok(self.state())
	}

	/// Check that no offered event is accepted and that [`History::quiet`] permits stopping.
	pub fn check_quiet(&mut self) -> Result<(), HistoryWalkError<H::Event>> {
		self.check_init()?;
		for event in distinct(&self.offers()) {
			let state = rebuild(&self.model, &self.events, Check);
			// Acceptance prevents quiet even when a post-step rule would fail.
			if advance(&self.model, state, &self.events, event).is_some() {
				return Err(HistoryWalkError::NotQuiet(Box::new(crate::NotQuiet {
					taken: self.taken(),
					event: event.clone(),
				})));
			}
		}
		let quiet = blame(
			|| self.model.quiet(self.state()),
			|| context("`quiet`", &self.events, None),
		);
		quiet.map_err(|rule| self.violation(rule, ViolationKind::Quiet, None))
	}

	/// The accepted state at the cursor.
	pub fn state(&self) -> &H::State {
		self.state.as_ref().expect(INVALID_WALK)
	}

	/// Consume the cursor into its accepted state.
	pub fn into_state(self) -> H::State {
		self.state.expect(INVALID_WALK)
	}

	/// The accepted event prefix.
	pub fn events(&self) -> &[H::Event] {
		&self.events
	}

	/// The number of accepted events.
	pub fn taken(&self) -> usize {
		self.events.len()
	}

	fn offers(&self) -> Vec<H::Event> {
		let mut offered = Vec::new();
		blame(
			|| self.model.events(&self.events, self.state(), &mut offered),
			|| context("`events`", &self.events, None),
		);
		offered
	}

	fn check_init(&mut self) -> Result<(), HistoryWalkError<H::Event>> {
		if let Some(rule) = self.init_rule {
			return Err(self.violation(rule, ViolationKind::StepRule, None));
		}
		if !self.checked {
			let result = blame(
				|| self.model.invariant(self.state()),
				|| context("`invariant`", &self.events, None),
			);
			if let Err(rule) = result {
				return Err(self.violation(rule, ViolationKind::Invariant, None));
			}
			self.checked = true;
		}
		Ok(())
	}

	fn apply(&self, state: H::State, event: &H::Event) -> Result<H::State, HistoryWalkError<H::Event>> {
		let Some(next) = advance(&self.model, state, &self.events, event) else {
			return Err(HistoryWalkError::Disabled(Box::new(crate::Refusal {
				step: self.taken() + 1,
				event: event.clone(),
				offered: None,
			})));
		};
		if let Some(rule) = next.broken {
			return Err(self.violation(rule, ViolationKind::StepRule, Some(event)));
		}
		let invariant = blame(
			|| self.model.invariant(&next.state),
			|| context("`invariant`", &self.path(Some(event)), None),
		);
		if let Err(rule) = invariant {
			return Err(self.violation(rule, ViolationKind::Invariant, Some(event)));
		}
		Ok(next.state)
	}

	fn path(&self, last: Option<&H::Event>) -> Vec<H::Event> {
		let mut events = self.events.clone();
		events.extend(last.cloned());
		events
	}

	fn violation(
		&self,
		rule: &'static str,
		kind: ViolationKind,
		last: Option<&H::Event>,
	) -> HistoryWalkError<H::Event> {
		HistoryWalkError::Violation(Box::new(Breach { rule, kind }.violation(self.path(last), None)))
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
/// assert_eq!(report.witness("full").unwrap(), &[Op::Push, Op::Push]);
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
		audit: HistoryAudit::Off,
		key: None,
		histories: None,
		progress: Hook::default(),
		depth: Unset,
		searches: Full,
		goals: Goals::default(),
		_marker: std::marker::PhantomData,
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

/// A bounded history search, configured by [`history`], where `D` says whether its depth is set,
/// `S` on how many threads it runs, and `G` whether coverage goals are registered. `'a` is what the
/// goals registered by [`cover`](Histories::cover) borrow.
///
/// ```compile_fail,E0599
/// # use klaw::{History, HistoryStep, Transition};
/// # struct Model;
/// # impl History for Model {
/// #     type Event = ();
/// #     type State = ();
/// #     fn init(&self, _: &mut klaw::Rules) {}
/// #     fn events(&self, _: &[()], _: &(), _: &mut Vec<()>) {}
/// #     fn step(&self, _: (), _: &(), cx: HistoryStep<'_, ()>) -> Transition { cx.accept(()) }
/// # }
/// klaw::history(Model).up_to(1).cover("one", |_, _| true).find(|_, _| true);
/// ```
#[must_use = "a history search runs only when checked"]
pub struct Histories<'a, H: History, D = DepthPolicy, S = Full, G = crate::builder::NoGoals, A = Exact> {
	goals: Goals<Goal<'a, H>>,
	model: H,
	audit: HistoryAudit,
	key: Option<Box<dyn key::Store<H::State> + 'a>>,
	/// The most histories admitted.
	histories: Option<usize>,
	/// Called on the thread running the search.
	progress: Hook<'a>,
	depth: D,
	searches: S,
	_marker: std::marker::PhantomData<(G, A)>,
}

impl<'a, H: History, S, G, A> Histories<'a, H, Unset, S, G, A> {
	/// Require every history to end within `d` events, so a pass covers the whole model and
	/// checked the [quiet rule](History::quiet) at the end of every branch. If any history of `d`
	/// events can be extended, the search ends with [`Exceeded`] once every history up to `d` is
	/// checked without a verdict.
	pub fn max_depth(self, d: usize) -> Histories<'a, H, DepthPolicy, S, G, A> {
		self.limit(Limit::MaxDepth(d))
	}

	/// Search only the histories of at most `d` events, leaving out longer ones. One of `d`
	/// events is never extended, so it is never quiet, whether or not an event could extend it.
	/// A pass proves the rules only up to `d`.
	pub fn up_to(self, d: usize) -> Histories<'a, H, DepthPolicy, S, G, A> {
		self.limit(Limit::UpTo(d))
	}

	fn limit(self, limit: Limit) -> Histories<'a, H, DepthPolicy, S, G, A> {
		Histories {
			goals: self.goals,
			model: self.model,
			audit: self.audit,
			key: self.key,
			histories: self.histories,
			progress: self.progress,
			depth: DepthPolicy(limit),
			searches: self.searches,
			_marker: std::marker::PhantomData,
		}
	}
}

/// A goal, asked of each accepted history as not known to be terminal, then of each terminal
/// one as that, so it calls its predicate for one of the two.
type Goal<'a, H> = dyn Fn(&H, &<H as History>::State, bool) -> bool + Sync + 'a;

/// What a find returns.
type Found<E> = Result<Option<Vec<E>>, Box<Exceeded<Vec<E>>>>;
type CheckResult<E> = Result<Report<Vec<E>>, Error<Vec<E>>>;

/// A goal predicate panicked while a worker was evaluating a history.
type GoalPanic = (usize, Payload);

type Evaluated<'a, H, S> = Result<(Verdict<H>, Option<S>, Option<key::Token<'a>>, Option<BufferedQuiet<H>>), GoalPanic>;

/// A terminal history's quiet verdict and goals reached there.
type Settled<H> = (Result<(), H>, Vec<usize>);

/// What settling a history with no offers found while its state was live, used once the search
/// reaches it.
enum BufferedQuiet<H> {
	Settled(Settled<H>),
	GoalPanic(GoalPanic),
	Panic(Payload),
}

/// What evaluating a kept history's first offer found while its state was live, used once the
/// search reaches that offer.
enum Peeked<H> {
	Evaluated(Verdict<H>),
	GoalPanic(GoalPanic),
	Panic(Payload),
}

impl<H> Peeked<H> {
	fn tag(&self) -> Tag {
		match self {
			Self::Evaluated(Verdict::Disabled) => Tag::Disabled,
			Self::Evaluated(Verdict::Accepted(holding)) if holding.is_empty() => Tag::Accepted,
			Self::Evaluated(Verdict::Accepted(_)) => Tag::Goals,
			Self::GoalPanic(_) => Tag::GoalPanic,
			Self::Evaluated(Verdict::Broken(_)) | Self::Panic(_) => Tag::Stop,
		}
	}
}

/// What was found ahead for a history, which offers nothing or has a first offer, never both. Each
/// one a worker extends holds this, so it takes the room of one.
enum Ahead<E, H> {
	Quiet(BufferedQuiet<H>),
	/// What its first offer's evaluation found, and what that offers in turn.
	Peeked(Peeked<H>, Vec<E>),
}

/// What was found ahead for a history to extend. A history offering nothing is settled, and any
/// other has its first offer evaluated. Most results fit in the tag, so only the others are kept
/// beside it.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Tag {
	/// Nothing.
	Unknown,
	/// It is quiet and reaches no goal.
	Passed,
	/// It has a [`BufferedQuiet`].
	Settled,
	/// Its first offer is refused.
	Disabled,
	/// Its first offer is accepted, reaching no goal.
	Accepted,
	/// Its first offer is accepted and reaches goals, in a [`Peeked`].
	Goals,
	/// A goal panics on its first offer, in a [`Peeked`]. An earlier history may reach that goal before
	/// the search gets here, so this ends nothing.
	GoalPanic,
	/// Its first offer breaks a rule or panics anywhere else, in a [`Peeked`].
	Stop,
}

impl Tag {
	/// Whether the search likely ends at this history, leaving later ones in its level unneeded.
	fn ends(self, stop_on_goal: bool) -> bool {
		self == Self::Stop || self == Self::Goals && stop_on_goal
	}
}

/// A goal on any accepted history.
fn any<H: History>(pred: impl Fn(&H, &H::State) -> bool) -> impl Fn(&H, &H::State, bool) -> bool {
	move |model, observation, terminal| !terminal && pred(model, observation)
}

/// A goal on a terminal history.
fn quiet<H: History>(pred: impl Fn(&H, &H::State) -> bool) -> impl Fn(&H, &H::State, bool) -> bool {
	move |model, observation, terminal| terminal && pred(model, observation)
}

impl<'a, H: History + 'a, D, S, G, A> Histories<'a, H, D, S, G, A> {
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
	/// A keyed full-audit [`find`](Histories::find) returns a witness it already holds when stopped,
	/// and that audit remains incomplete.
	///
	/// The later of two callbacks wins.
	pub fn on_progress(self, f: impl FnMut(&Progress<'_>) -> ControlFlow<()> + 'a) -> Self {
		Self {
			progress: Hook::new(f),
			..self
		}
	}

	/// Require an accepted history `pred` holds of, given the model and its live state. It is asked at most once of each history, except a search may replay a
	/// child, on any number of threads, after ignoring a goal panic that an earlier history made
	/// irrelevant. It must be `Sync`, though the model need not be.
	///
	/// # Panics
	///
	/// If the name is already registered.
	pub fn cover(
		mut self,
		name: impl Into<Cow<'static, str>>,
		pred: impl Fn(&H, &H::State) -> bool + Sync + 'a,
	) -> Histories<'a, H, D, S, crate::builder::WithGoals, A> {
		self.goals.add(name, Box::new(any(pred)));
		self.with_goal_state()
	}

	/// As [`cover`](Histories::cover), for a terminal history: one with no accepted extension, so
	/// its [quiet rule](History::quiet) is checked. A history at an [`up_to`](Histories::up_to)
	/// depth is never terminal, so cutting one off there does not meet the goal.
	pub fn cover_quiet(
		mut self,
		name: impl Into<Cow<'static, str>>,
		pred: impl Fn(&H, &H::State) -> bool + Sync + 'a,
	) -> Histories<'a, H, D, S, crate::builder::WithGoals, A> {
		self.goals.add(name, Box::new(quiet(pred)));
		self.with_goal_state()
	}

	fn with_goal_state(self) -> Histories<'a, H, D, S, crate::builder::WithGoals, A> {
		Histories {
			goals: self.goals,
			model: self.model,
			audit: self.audit,
			key: self.key,
			histories: self.histories,
			progress: self.progress,
			depth: self.depth,
			searches: self.searches,
			_marker: std::marker::PhantomData,
		}
	}
}

impl<'a, H: History + 'a, D, S, G> Histories<'a, H, D, S, G, Exact> {
	/// Repeat initialization, steps, offers, and rule checks, comparing observable results.
	///
	/// # Panics
	///
	/// Panics when repeated callbacks disagree.
	pub fn audit(mut self) -> Self {
		self.audit = HistoryAudit::Full;
		self
	}

	/// Project each live state to a hashable abstract state and admit only the first history for
	/// each key. Call [`audit`](Histories::audit) or [`assume_sound`](Histories::assume_sound)
	/// before running a keyed search.
	pub fn key<Key, F>(self, f: F) -> Histories<'a, H, D, S, G, Unaudited>
	where
		Key: Clone + Eq + Hash + Send + 'static,
		F: Fn(&H::State) -> Key + Sync + 'a,
	{
		Histories {
			goals: self.goals,
			model: self.model,
			audit: self.audit,
			key: Some(key::project(f)),
			histories: self.histories,
			progress: self.progress,
			depth: self.depth,
			searches: self.searches,
			_marker: std::marker::PhantomData,
		}
	}
}

impl<'a, H: History + 'a, D, S, G> Histories<'a, H, D, S, G, Unaudited> {
	/// Repeat model callbacks while checking the keyed reduction against the unreduced tree.
	///
	/// # Panics
	///
	/// Panics when repeated callbacks or the behavior of two histories with the same key disagree.
	pub fn audit(self) -> Histories<'a, H, D, S, G, Audited> {
		let Histories {
			goals,
			model,
			key,
			histories,
			progress,
			depth,
			searches,
			..
		} = self;
		Histories {
			goals,
			model,
			audit: HistoryAudit::Full,
			key,
			histories,
			progress,
			depth,
			searches,
			_marker: std::marker::PhantomData,
		}
	}

	/// Skip the key audit after checking the same projection on a smaller instance.
	///
	/// # Panics
	///
	/// Panics if an earlier `audit()` requested full checking before `key()`.
	pub fn assume_sound(self) -> Histories<'a, H, D, S, G, crate::builder::Assumed> {
		assert!(
			self.audit == HistoryAudit::Off,
			".audit() before .key() would be discarded by .assume_sound(): remove .audit(), or call .audit() after .key() instead"
		);
		let Histories {
			goals,
			model,
			key,
			histories,
			progress,
			depth,
			searches,
			..
		} = self;
		Histories {
			goals,
			model,
			audit: HistoryAudit::Off,
			key,
			histories,
			progress,
			depth,
			searches,
			_marker: std::marker::PhantomData,
		}
	}

	/// Audit immediate behavior at one-step merges while retaining the reduced search. This misses
	/// differences that become visible only after continuing from a merged history. Pair it with a
	/// smaller full [`audit`](Histories::audit) when behavior can differ after more than one step.
	///
	/// # Panics
	///
	/// Panics when immediate behavior, rule results, goals, quietness, or projected child keys
	/// disagree at a merge, or if an earlier `audit()` requested full checking before `key()`.
	pub fn audit_merges(self) -> Histories<'a, H, D, S, G, Audited> {
		assert!(
			self.audit == HistoryAudit::Off,
			".audit() before .key() would be discarded by .audit_merges(): remove .audit(), or call .audit() after .key() instead"
		);
		let Histories {
			goals,
			model,
			key,
			histories,
			progress,
			depth,
			searches,
			..
		} = self;
		Histories {
			goals,
			model,
			audit: HistoryAudit::Merges,
			key,
			histories,
			progress,
			depth,
			searches,
			_marker: std::marker::PhantomData,
		}
	}
}

impl<'a, H: History + 'a, G, A: AuditReady> Histories<'a, H, DepthPolicy, Full, G, A> {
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
	/// If an accepted prefix changes acceptance or breaks a step rule while being rebuilt,
	/// if an audit detects a difference, or past 2^32 histories kept to extend or offers in one level.
	///
	/// If the model panics, such as by a production `debug_assert!`, again with a `String` naming
	/// the history it was evaluating before the original message. A payload that is not a string
	/// is resumed after printing it. Histories are evaluated breadth first, so it is a shortest
	/// one panicking in [`init`](History::init), [`step`](History::step), [`events`](History::events), or the
	/// [invariant](History::invariant).
	///
	/// # Callbacks past the reported history
	///
	/// Without a key, an audit, [`max_histories`](Histories::max_histories), or
	/// [`on_progress`](Histories::on_progress), an accepted history's state may be moved into its first
	/// offer as soon as it is checked, before the shorter histories still to come. So a check that
	/// fails may already have called the model and its goals on histories up to two events longer than
	/// the one it reports, and a model that shares state through `&self` must allow for that. Whatever
	/// those calls break or panic with is ignored, though the panic hook still prints the message.
	/// Builds where panics abort evaluate nothing early.
	pub fn check(mut self) -> CheckResult<H::Event> {
		let evaluator = Evaluator::new(
			&self.model,
			self.key.as_deref(),
			self.audit,
			self.histories,
			Check,
			true,
			&self.goals.0,
		)
		.watched_by(&self.progress);
		let alone = Parallel { threads: 1, spread: 1 };
		match search(
			&evaluator,
			self.depth.0,
			self.histories,
			&mut self.progress,
			alone,
			|_| Vec::new(),
		) {
			Outcome::Complete(stats, hits) => self.goals.histories(stats, hits),
			Outcome::Hit(breach, stats, events) => Err(broken(breach, stats, events)),
			Outcome::Exceeded(exceeded) => Err(Error::Exceeded(exceeded)),
		}
	}
}

impl<H: History, A: AuditReady> Histories<'_, H, DepthPolicy, Full, crate::builder::NoGoals, A> {
	/// A shortest accepted history with at most the depth's events whose observation `goal` holds
	/// of, or `None` once every one is checked without it.
	///
	/// As in [`check`](Histories::check), callbacks, `goal` included, may already have run on longer
	/// histories than the one returned, and a panic ignored there is still printed.
	pub fn find(self, goal: impl Fn(&H, &H::State) -> bool) -> Found<H::Event> {
		self.seek(false, any(goal))
	}

	/// As [`find`](Histories::find), for a terminal history, early callbacks included.
	pub fn find_quiet(self, goal: impl Fn(&H, &H::State) -> bool) -> Found<H::Event> {
		self.seek(true, quiet(goal))
	}

	fn seek(mut self, settles: bool, goal: impl Fn(&H, &H::State, bool) -> bool) -> Found<H::Event> {
		let goals = [(Cow::Borrowed("find"), goal)];
		let evaluator = Evaluator::new(
			&self.model,
			self.key.as_deref(),
			self.audit,
			self.histories,
			Find,
			settles,
			&goals,
		)
		.watched_by(&self.progress);
		let alone = Parallel { threads: 1, spread: 1 };
		match search(
			&evaluator,
			self.depth.0,
			self.histories,
			&mut self.progress,
			alone,
			|_| Vec::new(),
		) {
			Outcome::Complete(_, mut hits) => Ok(hits.pop().flatten()),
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

use key::{BehaviorObservation, StepObservation};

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

/// Reuse the offer buffers across evaluations.
struct Scratch<E> {
	offered: Vec<E>,
	/// What an audit's second evaluation offers.
	repeated: Vec<E>,
	/// What the history [`Evaluator::peek`] evaluated offers.
	peeked: Vec<E>,
}

impl<E> Default for Scratch<E> {
	fn default() -> Self {
		Self {
			offered: Vec::new(),
			repeated: Vec::new(),
			peeked: Vec::new(),
		}
	}
}

/// Evaluates one history at a time, on whichever thread calls it.
struct Evaluator<'a, H: History, D, G> {
	model: &'a H,
	/// Whether to evaluate everything twice, panicking where the two differ.
	audit: bool,
	/// Whether to compare behavior only when a keyed state merges into a representative.
	audit_merges: bool,
	/// The optional state projection.
	key: Option<&'a dyn key::Store<H::State>>,
	/// Whether to check the rules.
	mode: D,
	/// Whether to settle a terminal history for its quiet rule or quiet goals.
	settles: bool,
	/// Keep searching after a full-audit find hit, returning its shortest witness at completion.
	defer_find: bool,
	/// Compute quiet results for accepted children with no offers while their state is live.
	eager_quiet: bool,
	/// Evaluate the first offer of other accepted children while their state is live.
	lookahead: bool,
	goals: &'a [(Cow<'static, str>, G)],
}

/// How much of one history matters to the search.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Visit {
	/// Only decide whether a parent is terminal.
	Probe,
	/// At the history cap, check only duplicates of admitted keys.
	Capped { per_depth: bool, keep: bool },
	/// Check the history without extending it.
	Check,
	/// Also ask what the history offers.
	Extend,
}

impl Visit {
	fn new(probe: bool, keep: bool) -> Self {
		if probe {
			Self::Probe
		} else if keep {
			Self::Extend
		} else {
			Self::Check
		}
	}
}

impl<'a, H: History, D: Mode, G: Fn(&H, &H::State, bool) -> bool> Evaluator<'a, H, D, G> {
	fn new(
		model: &'a H,
		key: Option<&'a dyn key::Store<H::State>>,
		audit: HistoryAudit,
		histories: Option<usize>,
		mode: D,
		settles: bool,
		goals: &'a [(Cow<'static, str>, G)],
	) -> Self {
		// Whether live states may be used before the search reaches what they show. An audit replays
		// every history, a key may merge it away, and `max_histories` can switch to probing at the
		// cap. Where a panic aborts, one met early could end the search before an earlier failure is
		// reported.
		let speculates = cfg!(panic = "unwind") && key.is_none() && audit == HistoryAudit::Off && histories.is_none();
		#[cfg(test)]
		let lookahead = speculates && !test::LOOKAHEAD_OFF.get();
		#[cfg(not(test))]
		let lookahead = speculates;
		Self {
			model,
			key,
			audit: audit != HistoryAudit::Off,
			audit_merges: audit == HistoryAudit::Merges,
			mode,
			settles,
			defer_find: mode.found().is_some() && key.is_some() && audit == HistoryAudit::Full,
			eager_quiet: settles && speculates,
			lookahead,
			goals,
		}
	}

	/// Look no further ahead than the history at hand if a caller watches `progress`, as it may stop
	/// the search between that and what was found ahead.
	fn watched_by(mut self, progress: &Hook<'_>) -> Self {
		self.lookahead &= !progress.is_set();
		self
	}

	fn found(&self) -> Option<D::Hit> {
		(!self.defer_find).then(|| self.mode.found()).flatten()
	}

	fn state_key(&self, state: &H::State, path: &[H::Event]) -> Option<key::Token<'a>> {
		self.key
			.map(|key| blame(|| key.project(state), || context("`key`", &path, None)))
	}

	fn audit_leaf_goals(&self, path: &[H::Event], representative: &[H::Event]) {
		let actual = rebuild(self.model, path, self.mode);
		let expected = rebuild(self.model, representative, self.mode);
		assert_eq!(
			self.goal_answers(path, &actual, false),
			self.goal_answers(representative, &expected, false),
			"goals differ for histories {representative:?} and {path:?}"
		);
	}

	fn goal_answers(&self, path: &[H::Event], state: &H::State, terminal: bool) -> Vec<bool> {
		self.goals
			.iter()
			.map(|(name, goal)| {
				blame(
					|| goal(self.model, state, terminal),
					|| context(format_args!("goal {name:?}"), &path, None),
				)
			})
			.collect()
	}

	/// Check membership without admitting a projected key, including during merge lookahead.
	fn capped_key(&self, state: &H::State, path: &[H::Event], per_depth: bool) -> (key::Token<'a>, bool) {
		let key = self.key.expect("reduced cap");
		let token = self.state_key(state, path).expect("reduced cap");
		let seen = blame(
			|| key.seen(&token, path.len(), per_depth, self.audit),
			|| context("history key equality", &path, None),
		);
		(token, seen.is_some())
	}

	fn observe_child(&self, path: &[H::Event], state: &H::State, visit: Visit) -> StepObservation<'a> {
		let projected = if let Visit::Capped { per_depth, .. } = visit {
			let (token, seen) = self.capped_key(state, path, per_depth);
			if !seen {
				return StepObservation::Accepted {
					key: Some(token),
					goals: Vec::new(),
				};
			}
			Some(token)
		} else {
			None
		};
		let mut invariant_rule = None;
		let _ = self.mode.rule(ViolationKind::Invariant, || {
			let result = blame(|| self.model.invariant(state), || context("`invariant`", &path, None));
			if let Err(rule) = result {
				invariant_rule = Some(rule);
			}
			result
		});
		if let Some(rule) = invariant_rule {
			StepObservation::Broken(ViolationKind::Invariant, rule)
		} else {
			StepObservation::Accepted {
				key: projected.or_else(|| self.state_key(state, path)),
				goals: self.goal_answers(path, state, false),
			}
		}
	}

	fn observe_behavior(&self, path: &[H::Event], visit: Visit) -> BehaviorObservation<'a, H::Event> {
		let state = rebuild(self.model, path, self.mode);
		let mut offers = Vec::new();
		blame(
			|| self.model.events(path, &state, &mut offers),
			|| context("`events`", &path, None),
		);
		let mut steps = Vec::new();
		let mut enabled = false;
		for event in distinct(&offers) {
			let next = advance(self.model, rebuild(self.model, path, self.mode), path, event);
			let observation = match next {
				None => StepObservation::Disabled,
				Some(Reached { state: next, broken }) => {
					enabled = true;
					let step_broken =
						broken.is_some_and(|rule| self.mode.rule(ViolationKind::StepRule, || Err(rule)).is_some());
					if step_broken {
						StepObservation::Broken(ViolationKind::StepRule, broken.expect("checked step rule"))
					} else if visit == Visit::Probe {
						// The step still decides terminality, but its state is outside the check.
						StepObservation::Accepted {
							key: None,
							goals: Vec::new(),
						}
					} else {
						let mut child_path = path.to_vec();
						child_path.push(event.clone());
						self.observe_child(&child_path, &next, visit)
					}
				}
			};
			steps.push(((*event).clone(), observation));
		}
		let offers = distinct(&offers).cloned().collect::<Vec<_>>();
		let (quiet, terminal_goals) = if self.settles && !enabled {
			let mut quiet_rule = None;
			let _ = self.mode.rule(ViolationKind::Quiet, || {
				let result = blame(|| self.model.quiet(&state), || context("`quiet`", &path, None));
				if let Err(rule) = result {
					quiet_rule = Some(rule);
				}
				result
			});
			(
				Some(quiet_rule.map_or(Ok(()), Err)),
				self.goal_answers(path, &state, true),
			)
		} else {
			(None, Vec::new())
		};
		BehaviorObservation {
			offers,
			steps,
			quiet,
			goals: self.goal_answers(path, &state, false),
			terminal_goals,
		}
	}

	fn audit_merge(&self, path: &[H::Event], representative: &[H::Event], visit: Visit) {
		let actual = self.observe_behavior(path, visit);
		let expected = self.observe_behavior(representative, visit);
		assert_eq!(
			actual.offers.len(),
			expected.offers.len(),
			"distinct events differ for histories {representative:?} and {path:?}"
		);
		assert!(
			actual.offers.iter().all(|event| expected.offers.contains(event)),
			"events differ for histories {representative:?} and {path:?}"
		);
		for (event, actual) in &actual.steps {
			let (_, expected) = expected
				.steps
				.iter()
				.find(|(other, _)| other == event)
				.unwrap_or_else(|| {
					panic!("step event {event:?} missing for histories {representative:?} and {path:?}")
				});
			assert!(
				key::step_same(actual, expected, path, self.key),
				"step behavior differs for histories {representative:?} and {path:?}"
			);
		}
		assert_eq!(
			actual.quiet, expected.quiet,
			"quiet rule differs for histories {representative:?} and {path:?}"
		);
		assert_eq!(
			actual.goals, expected.goals,
			"goals differ for histories {representative:?} and {path:?}"
		);
		assert_eq!(
			actual.terminal_goals, expected.terminal_goals,
			"terminal goals differ for histories {representative:?} and {path:?}"
		);
	}

	/// Consume an available parent, or rebuild its accepted prefix just in time for this offer.
	fn evaluate_once(
		&self,
		path: &[H::Event],
		parent: Option<H::State>,
		visit: Visit,
		hits: &[Option<Vec<H::Event>>],
		offered: &mut Vec<H::Event>,
	) -> Evaluated<'a, D::Hit, H::State> {
		offered.clear();
		let Reached { state, broken } = match path.split_last() {
			None => init(self.model),
			Some((event, prefix)) => {
				let state = parent.unwrap_or_else(|| rebuild(self.model, prefix, self.mode));
				let Some(next) = advance(self.model, state, prefix, event) else {
					return Ok((Verdict::Disabled, None, None, None));
				};
				next
			}
		};
		if let Some(rule) = broken
			&& let Some(hit) = self.mode.rule(ViolationKind::StepRule, || Err(rule))
		{
			return Ok((Verdict::Broken(hit), None, None, None));
		}
		if visit == Visit::Probe {
			return Ok((Verdict::Accepted(Vec::new()), None, None, None));
		}
		let projected = if let Visit::Capped { per_depth, .. } = visit {
			let (token, seen) = self.capped_key(&state, path, per_depth);
			if !seen {
				// Keep the projection for the determinism check even when the state is out of bounds.
				return Ok((Verdict::Accepted(Vec::new()), None, Some(token), None));
			}
			Some(token)
		} else {
			None
		};
		let invariant = || blame(|| self.model.invariant(&state), || context("`invariant`", &path, None));
		if let Some(hit) = self.mode.rule(ViolationKind::Invariant, invariant) {
			return Ok((Verdict::Broken(hit), None, None, None));
		}
		if matches!(visit, Visit::Extend | Visit::Capped { keep: true, .. }) {
			blame(
				|| self.model.events(path, &state, offered),
				|| context("`events`", &path, None),
			);
		}
		let holding = self.holding(path, &state, false, hits)?;
		let key = projected.or_else(|| self.state_key(&state, path));
		Ok((
			Verdict::Accepted(holding),
			(!self.audit && visit == Visit::Extend).then_some(state),
			key,
			None,
		))
	}

	/// Audits always start both evaluations from scratch and drop one state before the next.
	fn evaluate(
		&self,
		path: &[H::Event],
		parent: Option<H::State>,
		visit: Visit,
		hits: &[Option<Vec<H::Event>>],
		Scratch { offered, repeated, .. }: &mut Scratch<H::Event>,
	) -> Evaluated<'a, D::Hit, H::State> {
		let (verdict, state, key, _) = self.evaluate_once(path, parent, visit, hits, offered)?;
		if self.audit {
			let (second, _, second_key, _) = self.evaluate_once(path, None, visit, hits, repeated)?;
			match (&verdict, &second) {
				(Verdict::Disabled, Verdict::Disabled) => {}
				_ if visit == Visit::Probe => assert_eq!(verdict, second, "replay after {path:?}"),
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
					match (&key, &second_key) {
						(Some(first), Some(second)) => {
							assert!(
								blame(
									|| self.key.expect("key token").same(first, second),
									|| context("history key equality", &path, None),
								),
								"history key is nondeterministic after {path:?}"
							);
						}
						(None, None) => {}
						_ => panic!("history key presence differs after {path:?}"),
					}
				}
			}
		}
		// A step rule past a bound can disagree under audit, but never decides the check.
		if visit == Visit::Probe && matches!(verdict, Verdict::Broken(_)) {
			return Ok((Verdict::Accepted(Vec::new()), None, None, None));
		}
		if self.eager_quiet && visit == Visit::Extend && offered.is_empty() && matches!(verdict, Verdict::Accepted(_)) {
			let state = state.expect("an eager quiet child keeps its live state");
			let quiet = match catch_unwind(AssertUnwindSafe(|| self.settle(path, Some(state), hits))) {
				Ok(Ok(settled)) => BufferedQuiet::Settled(settled),
				Ok(Err(panic)) => BufferedQuiet::GoalPanic(panic),
				Err(payload) => BufferedQuiet::Panic(payload),
			};
			return Ok((verdict, None, key, Some(quiet)));
		}
		Ok((verdict, state, key, None))
	}

	/// Move the live `state` of the history `path` into its first offer, in `offered`, leaving what
	/// that offers in turn in `peeked`. This goes exactly one step: the child is neither settled nor
	/// extended.
	fn peek(
		&self,
		path: &mut Vec<H::Event>,
		state: H::State,
		visit: Visit,
		hits: &[Option<Vec<H::Event>>],
		Scratch { offered, peeked, .. }: &mut Scratch<H::Event>,
	) -> Peeked<D::Hit> {
		let length = path.len();
		// After a panic, `path` is cut back to what it was and `peeked` is unread. The child's state
		// is dropped inside too, as its panic would belong to the child.
		let result = catch_unwind(AssertUnwindSafe(|| {
			path.push(offered[0].clone());
			self.evaluate_once(path, Some(state), visit, hits, peeked)
				.map(|(verdict, ..)| verdict)
		}));
		path.truncate(length);
		match result {
			// As in `evaluate`, a step rule past a bound decides nothing.
			Ok(Ok(Verdict::Broken(_))) if visit == Visit::Probe => Peeked::Evaluated(Verdict::Accepted(Vec::new())),
			Ok(Ok(verdict)) => Peeked::Evaluated(verdict),
			Ok(Err(panic)) => Peeked::GoalPanic(panic),
			Err(payload) => Peeked::Panic(payload),
		}
	}

	fn settle(
		&self,
		path: &[H::Event],
		parent: Option<H::State>,
		hits: &[Option<Vec<H::Event>>],
	) -> Result<Settled<D::Hit>, GoalPanic> {
		let once = |parent: Option<H::State>| -> Result<_, GoalPanic> {
			let state = parent.unwrap_or_else(|| rebuild(self.model, path, self.mode));
			let quiet = || blame(|| self.model.quiet(&state), || context("`quiet`", &path, None));
			let verdict = self.mode.rule(ViolationKind::Quiet, quiet).map_or(Ok(()), Err);
			Ok((verdict, self.holding(path, &state, true, hits)?))
		};
		let settled = once(parent)?;
		if self.audit {
			let second = once(None)?;
			assert_eq!(settled.0, second.0, "replay/quiet after {path:?}");
			let differs = self.differ(&settled.1, &second.1);
			assert!(differs.is_empty(), "replay/goal {differs:?} after {path:?}");
		}
		Ok(settled)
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
				let result = catch_unwind(AssertUnwindSafe(|| {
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

/// Keep first occurrences in order. `Event` only requires `Eq`, so each offer scans its
/// prefix linearly and a parent with all distinct offers takes quadratic time.
fn distinct<E: Eq>(offers: &[E]) -> impl Iterator<Item = &E> {
	offers
		.iter()
		.enumerate()
		.filter(|&(position, event)| !offers[..position].contains(event))
		.map(|(_, event)| event)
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
fn offered<'a, E>(offers: &'a [E], ends: &[u32], slot: usize) -> &'a [E] {
	let start = if slot == 0 { 0 } else { ends[slot - 1] as usize };
	&offers[start..ends[slot] as usize]
}

/// Where a parent's offers end, once `offers` of its level are listed.
fn offers_end(offers: usize) -> u32 {
	u32::try_from(offers).unwrap_or_else(|_| panic!("more than 2^32 offers in one level"))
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

fn stopped_with_hits<H: History, D: Mode, G: Fn(&H, &H::State, bool) -> bool>(
	evaluator: &Evaluator<'_, H, D, G>,
	stats: Stats,
	levels: Vec<usize>,
	hits: &[Option<Vec<H::Event>>],
	events: &[H::Event],
) -> Outcome<H::Event, D::Hit> {
	if evaluator.defer_find
		&& let Some(events) = hits.iter().flatten().next()
	{
		return Outcome::Hit(
			evaluator.mode.found().expect("deferred find has a hit"),
			stats,
			events.clone(),
		);
	}
	stopped(stats, levels, events.to_vec())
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
	ends: &'a [u32],
	/// What to evaluate for the children at the start of this batch.
	visit: Visit,
	/// How many children the search may still admit.
	room: usize,
	/// Goals that were unreached before this level started.
	hits: &'a [Option<Vec<E>>],
	/// What was found ahead for each parent, up to the last for which anything was.
	tags: &'a [Tag],
	/// How much of their grandchildren matters, where the children are extended.
	peek: Visit,
}

/// What extending one parent ahead of the search found, as far as one thread would extend it.
struct Extended<'a, E, H> {
	/// Each distinct offer's verdict in order, with the events an accepted one offers in turn.
	/// Leaves out a first offer already evaluated, as the parent's [`Tag`] says.
	children: Vec<Child<'a, E, H>>,
	/// The parent's quiet rule, where every offer was refused.
	quiet: Option<Settled<H>>,
	/// What panicked: the child after `children`, or the quiet rule where every offer was refused.
	panic: Option<Payload>,
	/// A worker stops at the first goal panic. An earlier parent may have reached that goal.
	goal_panic: Option<GoalPanic>,
}

/// One child evaluated ahead of the search.
struct Child<'a, E, H> {
	verdict: Verdict<H>,
	offers: Vec<E>,
	key: Option<key::Token<'a>>,
	ahead: Option<Ahead<E, H>>,
}

impl<E, H> Default for Extended<'_, E, H> {
	fn default() -> Self {
		Self {
			children: Vec::new(),
			quiet: None,
			panic: None,
			goal_panic: None,
		}
	}
}

/// Search every history of the model up to `limit`'s depth breadth first, recording each goal's
/// first shortest witness, and stopping at what the evaluator's [`Mode`] says, once more than
/// `histories` are accepted, or when `progress` says.
///
/// Levels retain parent links and flat offer buffers. A single-parent, single-offer chain
/// can move one live state forward. Elsewhere, an accepted child's state is moved into its first
/// offer at once, and the result waits for its turn, so only the current evaluation needs a state.
///
/// `ahead` may extend a level's first parents before the search reaches them, such as on several
/// threads. The search takes what it found in the order one thread would find it, and evaluates
/// each history it left out only once reached, so it decides nothing but who replays. `searches` is
/// how many threads it may use, which decides what is worth looking ahead for here.
fn search<'a, H: History, D: Mode, G: Fn(&H, &H::State, bool) -> bool>(
	evaluator: &Evaluator<'a, H, D, G>,
	limit: Limit,
	histories: Option<usize>,
	progress: &mut Hook<'_>,
	searches: Parallel,
	ahead: impl Fn(&Level<'_, H::Event>) -> Vec<Extended<'a, H::Event, D::Hit>>,
) -> Outcome<H::Event, D::Hit> {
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
	let mut scratch = Scratch::default();
	let mut hits = vec![None; evaluator.goals.len()];
	let mut path = Vec::new();
	let per_depth_keys = matches!(limit, Limit::MaxDepth(_));
	let mut stats = Stats {
		queue: usize::from(last > 0),
		..Stats::START
	};
	let visit = Visit::new(false, last > 0);
	let (root, mut carried, root_key, mut root_quiet) = evaluator
		.evaluate(&path, None, visit, &hits, &mut scratch)
		.unwrap_or_else(|(_, payload)| resume_unwind(payload));
	let mut key_paths = evaluator
		.audit
		.then(|| evaluator.key.map(|_| key::Paths::default()))
		.flatten();
	let mut key_nodes = evaluator.audit.then(|| evaluator.key.map(|_| Vec::new())).flatten();
	let reduced = evaluator.key.is_some() && (!evaluator.audit || evaluator.audit_merges);
	if let Verdict::Broken(hit) = root {
		return Outcome::Hit(hit, stats, path);
	}
	if let Verdict::Accepted(ref holding) = root
		&& witness(&mut hits, holding, &path)
		&& let Some(hit) = evaluator.found()
	{
		return Outcome::Hit(hit, stats, path);
	}
	if let (Some(key), Some(token)) = (evaluator.key, root_key)
		&& matches!(root, Verdict::Accepted(_))
	{
		let admission = blame(
			|| key.admit(token, 0, per_depth_keys, evaluator.audit, evaluator.audit_merges),
			|| context("history key equality", &path, None),
		);
		if let Some(entry) = admission.entry {
			key.set_path(entry, 0);
		}
	}
	let mut current_offers = std::mem::take(&mut scratch.offered);
	let mut current_ends = vec![offers_end(current_offers.len())];
	let mut nodes: Vec<Node<H::Event>> = Vec::new();
	// The indices of the histories one event shorter than those being built.
	let mut level = 0..1;
	let mut next_offers: Vec<H::Event> = Vec::new();
	let mut next_ends: Vec<u32> = Vec::new();
	// Each kept history's tag, or none until one is known, and the results the tags leave out.
	let mut current_tags: Vec<Tag> = Vec::new();
	let mut next_tags: Vec<Tag> = Vec::new();
	let mut next_quiet_values = Vec::new();
	let mut next_peeked_values = Vec::new();
	// How many events each accepted first offer offers in turn, and those events, if it is to be
	// extended.
	let mut current_peeked_counts: Vec<u32> = Vec::new();
	let mut next_peeked_counts: Vec<u32> = Vec::new();
	let mut current_peeked_offers: Vec<H::Event> = Vec::new();
	let mut next_peeked_offers: Vec<H::Event> = Vec::new();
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
		// How much of the histories one event longer matters, where these are extended.
		let peek = Visit::new(length >= depth, keep && length + 1 < last);
		let before = stats.distinct;
		// A child's broken rule, reported once the level's shorter histories are settled.
		let mut pending = None;
		next_offers.clear();
		next_ends.clear();
		next_tags.clear();
		let mut quiet_values = std::mem::take(&mut next_quiet_values).into_iter();
		let mut peeked_values = std::mem::take(&mut next_peeked_values).into_iter();
		let mut peeked_counts = current_peeked_counts.drain(..);
		let mut peeked_offers = current_peeked_offers.drain(..);
		let mut extended = Vec::new().into_iter();
		// Extending a parent replays each child, and settling a terminal one replays it, which may be
		// all a level does.
		let count = |stats: &Stats| stats.generated + stats.refused + stats.quiet;
		// The count to call `progress` at next, past every one if there is none. The first parent is
		// extended after calling it.
		let mut due = progress.now(count(&stats));
		for parent in level.clone() {
			if carried.is_some() && parent != 0 {
				// The sole parent extended the previous sole path by one event.
				path.push(nodes[parent - 1].event.clone());
			} else {
				write_path(&nodes, parent, &mut path);
			}
			debug_assert_eq!(path.len(), length - 1);
			let slot = parent - level.start;
			let parent_events = offered(&current_offers, &current_ends, slot);
			let mut parent_state = carried.take();
			let mut buffered_quiet = root_quiet.take();
			let mut peeked = None;
			let tag = current_tags.get(slot).copied().unwrap_or(Tag::Unknown);
			match tag {
				Tag::Unknown => {}
				Tag::Passed => buffered_quiet = Some(BufferedQuiet::Settled((Ok(()), Vec::new()))),
				Tag::Settled => buffered_quiet = Some(quiet_values.next().expect("buffered quiet value")),
				Tag::Disabled => peeked = Some(Peeked::Evaluated(Verdict::Disabled)),
				Tag::Accepted => peeked = Some(Peeked::Evaluated(Verdict::Accepted(Vec::new()))),
				Tag::Goals | Tag::GoalPanic | Tag::Stop => {
					peeked = Some(peeked_values.next().expect("buffered first offer"))
				}
			}
			if matches!(tag, Tag::Accepted | Tag::Goals) && keep {
				// The first offer is the next evaluated, so its offers wait where any other's would.
				let count = peeked_counts.next().expect("buffered offer count") as usize;
				scratch.offered.clear();
				scratch.offered.extend(peeked_offers.by_ref().take(count));
			}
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
						return stopped_with_hits(evaluator, extending, levels, &hits, &path);
					}
					due = progress.due(replayed, POLL);
				}
				let room = histories.map_or(usize::MAX, |n| n - stats.distinct);
				extended = ahead(&Level {
					nodes: &nodes,
					parents: level.clone(),
					slot,
					budget: due - replayed,
					offers: &current_offers,
					ends: &current_ends,
					visit: if reduced && room == 0 && !past && exceeded.is_none() {
						Visit::Capped {
							per_depth: per_depth_keys,
							keep,
						}
					} else {
						Visit::new(past || room == 0, keep)
					},
					room,
					hits: &hits,
					tags: &current_tags,
					peek,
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
				mut goal_panic,
			} = extended.next().unwrap_or_default();
			let mut children = children.into_iter();
			let mut enabled = false;
			let mut events = distinct(parent_events).peekable();
			let mut first = true;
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
						return stopped_with_hits(evaluator, extending, levels, &hits, &path);
					}
					due = progress.due(replayed, POLL);
				}
				let Some(event) = events.next() else {
					break;
				};
				path.push(event.clone());
				// A child past a bound, whose rules are not checked.
				let cap = histories.is_some_and(|n| stats.distinct >= n);
				let reduced_cap = cap && reduced && !past && exceeded.is_none() && pending.is_none();
				let mut beyond = past || (cap && !reduced_cap);
				// Such children, or any once one's broken rule is pending, only matter to settle whether
				// each parent is terminal, which one accepted child does.
				let probe = beyond || pending.is_some();
				let want_events = keep && !probe;
				let evaluated = match peeked.take() {
					Some(Peeked::Evaluated(verdict)) => Some(verdict),
					Some(Peeked::GoalPanic((goal, payload))) if !probe && hits[goal].is_none() => {
						resume_unwind(payload)
					}
					Some(Peeked::Panic(payload)) if past || !probe => resume_unwind(payload),
					// An earlier history reached the goal or broke a rule, so one thread without the
					// result would ask less of this child. Evaluate it again.
					_ => None,
				};
				let child = if evaluated.is_some() { None } else { children.next() };
				let mut live = None;
				let (verdict, child_key, mut worker_offers, mut ahead) = match (evaluated, child) {
					(Some(verdict), _) => (verdict, None, None, None),
					(None, Some(child)) => (child.verdict, child.key, Some(child.offers), child.ahead),
					(None, None) => {
						if let Some((goal, payload)) = goal_panic.take()
							&& (past || !probe)
							&& (evaluator.audit || hits[goal].is_none())
						{
							resume_unwind(payload);
						}
						// Probing, one thread would only replay this child, not reach a panic in its rules
						// or offers, so a panic ahead is not its own. In a level wholly past a bound, a
						// thread only replayed it too.
						if let Some(payload) = panic.take()
							&& (past || !probe)
						{
							resume_unwind(payload);
						}
						let visit = if reduced_cap {
							Visit::Capped {
								per_depth: per_depth_keys,
								keep,
							}
						} else {
							Visit::new(probe, keep)
						};
						let last_offer = events.peek().is_none();
						let chain = level.len() == 1 && first && last_offer;
						let state = if last_offer { parent_state.take() } else { None };
						let (verdict, child, child_key, child_quiet) = evaluator
							.evaluate(&path, state, visit, &hits, &mut scratch)
							.unwrap_or_else(|(_, payload)| resume_unwind(payload));
						if chain {
							carried = child;
						} else if evaluator.lookahead {
							live = child;
						}
						(verdict, child_key, None, child_quiet.map(Ahead::Quiet))
					}
				};
				first = false;
				let mut admitted = true;
				let mut child_key_path = None;
				if !probe {
					if let (Some(key), Some(token)) = (evaluator.key, child_key) {
						let admission = blame(
							|| {
								if reduced_cap {
									let seen = key.seen(&token, length, per_depth_keys, evaluator.audit);
									key::Admission {
										first: seen.is_none(),
										audit_representative: seen,
										entry: None,
									}
								} else {
									key.admit(token, length, per_depth_keys, evaluator.audit, evaluator.audit_merges)
								}
							},
							|| context("history key equality", &path, None),
						);
						if evaluator.audit
							&& let Some(representative) = admission.audit_representative
						{
							let mut representative_path = Vec::new();
							key_paths
								.as_ref()
								.expect("key paths")
								.write(key.path(representative), &mut representative_path);
							if keep {
								// A full audit counts this history too. A reduced merge
								// consumes no slot and can still reach an admitted key.
								let visit = if length == depth || !reduced && histories == Some(stats.distinct + 1) {
									Visit::Probe
								} else if reduced_cap {
									Visit::Capped {
										per_depth: per_depth_keys,
										keep: false,
									}
								} else {
									Visit::Check
								};
								evaluator.audit_merge(&path, &representative_path, visit);
							} else {
								evaluator.audit_leaf_goals(&path, &representative_path);
							}
						}
						beyond = reduced_cap && admission.first;
						admitted = !beyond && (admission.first || !reduced);
						if evaluator.audit && admitted {
							let parent_key_path = if parent == 0 {
								0
							} else {
								key_nodes.as_ref().expect("key nodes")[parent - 1]
							};
							let path_id = key_paths
								.as_mut()
								.expect("key paths")
								.push(parent_key_path, event.clone());
							if let Some(entry) = admission.entry {
								key.set_path(entry, path_id);
							}
							child_key_path = Some(path_id);
						}
					} else if reduced_cap {
						beyond = true;
					}
				}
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
					} else if admitted {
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
							&& let Some(hit) = evaluator.found()
						{
							// Once `path` is in the return value, a panic in a state's drop would leak it.
							drop((live, parent_state, carried));
							return Outcome::Hit(hit, stats, path);
						}
						if want_events && admitted && !beyond {
							if let Some(state) = live.take()
								&& !scratch.offered.is_empty()
							{
								// The next level's threads can replay this first offer in `length + 1` steps, sharing
								// those of the whole level, where trying it here is one step that they all wait for.
								if threads::workers(next_ends.len() + 1, searches) > length + 1 {
									// One thread moves this state into that offer, so it never sees its drop panic.
									let _ = catch_unwind(AssertUnwindSafe(|| drop(state)));
								} else {
									let peeked = evaluator.peek(&mut path, state, peek, &hits, &mut scratch);
									ahead = Some(Ahead::Peeked(peeked, std::mem::take(&mut scratch.peeked)));
								}
							}
							next_offers.append(worker_offers.as_mut().unwrap_or(&mut scratch.offered));
							let Ok(parent) = u32::try_from(parent) else {
								panic!("more than 2^32 histories kept to extend");
							};
							next_ends.push(offers_end(next_offers.len()));
							nodes.push(Node {
								parent,
								event: event.clone(),
							});
							if evaluator.audit && evaluator.key.is_some() {
								key_nodes
									.as_mut()
									.expect("key nodes")
									.push(child_key_path.expect("admitted keyed history path"));
							}
							let tag = match ahead {
								None => Tag::Unknown,
								Some(Ahead::Quiet(BufferedQuiet::Settled((Ok(()), holding)))) if holding.is_empty() => {
									Tag::Passed
								}
								Some(Ahead::Quiet(quiet)) => {
									next_quiet_values.push(quiet);
									Tag::Settled
								}
								Some(Ahead::Peeked(peeked, mut offers)) => {
									let tag = peeked.tag();
									if matches!(tag, Tag::Accepted | Tag::Goals) && peek == Visit::Extend {
										next_peeked_counts.push(offers_end(offers.len()));
										next_peeked_offers.append(&mut offers);
									}
									if matches!(tag, Tag::Goals | Tag::GoalPanic | Tag::Stop) {
										next_peeked_values.push(peeked);
									}
									// Keep the buffer for the next one evaluated here.
									scratch.peeked = offers;
									tag
								}
							};
							if tag != Tag::Unknown || !next_tags.is_empty() {
								next_tags.resize(next_ends.len() - 1, Tag::Unknown);
								next_tags.push(tag);
							}
						}
					}
				}
				path.pop();
				if enabled && (exceeded.is_some() || pending.is_some()) {
					break;
				}
			}
			// Settle a terminal parent only when the search checks quiet rules or goals.
			if !enabled {
				stats.quiet += 1;
				if evaluator.settles {
					if let Some((goal, payload)) = goal_panic.take()
						&& (evaluator.audit || hits[goal].is_none())
					{
						resume_unwind(payload);
					}
					let (verdict, holding) = match buffered_quiet {
						Some(BufferedQuiet::Settled(value)) => value,
						Some(BufferedQuiet::GoalPanic((goal, payload))) if evaluator.audit || hits[goal].is_none() => {
							resume_unwind(payload)
						}
						Some(BufferedQuiet::Panic(payload)) => resume_unwind(payload),
						_ => match (settled, panic) {
							(Some((verdict, holding)), _) => (verdict, holding),
							(None, Some(payload)) => resume_unwind(payload),
							(None, None) => evaluator
								.settle(&path, parent_state, &hits)
								.unwrap_or_else(|(_, payload)| resume_unwind(payload)),
						},
					};
					if let Err(hit) = verdict {
						return Outcome::Hit(hit, stats, path);
					}
					if witness(&mut hits, &holding, &path)
						&& let Some(hit) = evaluator.found()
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
		level = level.end..nodes.len() + 1;
		std::mem::swap(&mut current_offers, &mut next_offers);
		std::mem::swap(&mut current_ends, &mut next_ends);
		std::mem::swap(&mut current_tags, &mut next_tags);
		drop((peeked_counts, peeked_offers));
		std::mem::swap(&mut current_peeked_counts, &mut next_peeked_counts);
		std::mem::swap(&mut current_peeked_offers, &mut next_peeked_offers);
		if level.is_empty() {
			break;
		}
		stats.queue = stats.queue.max(level.len());
	}
	match exceeded {
		Some((bound, trace)) if evaluator.defer_find => {
			if let Some(events) = hits.into_iter().flatten().next() {
				Outcome::Hit(evaluator.mode.found().expect("deferred find has a hit"), stats, events)
			} else {
				Outcome::Exceeded(Box::new(Exceeded {
					bound,
					stats,
					levels,
					trace,
				}))
			}
		}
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
