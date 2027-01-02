//! Exact bounded history search over models whose state need not be cloneable or hashable.

use std::borrow::Cow;
use std::fmt;
use std::hash::Hash;
use std::ops::ControlFlow;
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};

#[cfg(doc)]
use crate::Bound;
use crate::audit::policy::{AuditReady, Audited, CanAudit, Unaudited, Unreduced, WeakenAudit};
use crate::builder::Full;
use crate::coverage::Goals;
use crate::error::Breach;
use crate::panic::{Payload, blame, context};
use crate::progress::Hook;
use crate::search::{Check, Find, Mode};
use crate::{Counterexample, Error, Exceeded, Progress, Report, Stats, Violation, ViolationKind};

mod batch;
mod key;
mod search;
mod threads;

use key::{BehaviorObservation, StepObservation};
use search::{Ahead, Outcome, distinct, search};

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
/// with one distinct offer. Other branches rebuild accepted prefixes by calling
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

/// A history search without a key reduction.
#[derive(Clone, Copy, Debug)]
pub struct Unkeyed;

/// A history search with a key reduction configured.
#[derive(Clone, Copy, Debug)]
pub struct Keyed;

/// The longest histories searched, and what one more event means.
#[derive(Clone, Copy, Debug)]
enum Limit {
	/// No history is longer, or the search is exceeded.
	MaxDepth(usize),
	/// Longer histories are left out.
	UpTo(usize),
}

impl Limit {
	/// Whether histories of different lengths never merge, as how many events remain tells them apart.
	fn per_depth_keys(self) -> bool {
		matches!(self, Self::MaxDepth(_))
	}
}

/// A bounded history search, configured by [`history`], where `D` says whether its depth is set,
/// `S` on how many threads it runs, `G` whether coverage goals are registered, `A` which audit
/// decision it has, and `K` whether a key reduction is configured. `'a` is what the goals
/// registered by [`cover`](Histories::cover) borrow.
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
pub struct Histories<'a, H: History, D = DepthPolicy, S = Full, G = crate::builder::NoGoals, A = Unreduced, K = Unkeyed>
{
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
	_marker: std::marker::PhantomData<(G, A, K)>,
}

impl<'a, H: History, S, G, A, K> Histories<'a, H, Unset, S, G, A, K> {
	/// Require every history to end within `d` events, so a pass covers the whole model and
	/// checked the [quiet rule](History::quiet) at the end of every branch. If any history of `d`
	/// events can be extended, the search ends with [`Exceeded`] once every history up to `d` is
	/// checked without a verdict.
	pub fn max_depth(self, d: usize) -> Histories<'a, H, DepthPolicy, S, G, A, K> {
		self.limit(Limit::MaxDepth(d))
	}

	/// Search only the histories of at most `d` events, leaving out longer ones. One of `d`
	/// events is never extended, so it is never quiet, whether or not an event could extend it.
	/// A pass proves the rules only up to `d`.
	pub fn up_to(self, d: usize) -> Histories<'a, H, DepthPolicy, S, G, A, K> {
		self.limit(Limit::UpTo(d))
	}

	fn limit(self, limit: Limit) -> Histories<'a, H, DepthPolicy, S, G, A, K> {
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

type Evaluated<H, S> = Result<(Verdict<H>, Option<S>, Option<key::Projected>, Option<BufferedQuiet<H>>), GoalPanic>;

/// A terminal history's quiet verdict and goals reached there.
type Settled<H> = (Result<(), H>, Vec<usize>);

/// What settling a history with no offers found while its state was live, used once the search
/// reaches it.
enum BufferedQuiet<H> {
	Settled(Settled<H>),
	/// What was settled before a goal panicked, boxed as each child a worker evaluates has room for it.
	GoalPanic(Box<(Settled<H>, GoalPanic)>),
	Panic(Payload),
}

/// A goal on any accepted history.
fn any<H: History>(pred: impl Fn(&H, &H::State) -> bool) -> impl Fn(&H, &H::State, bool) -> bool {
	move |model, observation, terminal| !terminal && pred(model, observation)
}

/// A goal on a terminal history.
fn quiet<H: History>(pred: impl Fn(&H, &H::State) -> bool) -> impl Fn(&H, &H::State, bool) -> bool {
	move |model, observation, terminal| terminal && pred(model, observation)
}

impl<'a, H: History + 'a, D, S, G, A, K> Histories<'a, H, D, S, G, A, K> {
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
	/// before or after [`threads`](Histories::threads). A capped merge audit also polls before
	/// the first deferred comparison and every 256 comparisons, with unchanged search counts.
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
	) -> Histories<'a, H, D, S, crate::builder::WithGoals, A, K> {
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
	) -> Histories<'a, H, D, S, crate::builder::WithGoals, A, K> {
		self.goals.add(name, Box::new(quiet(pred)));
		self.with_goal_state()
	}

	fn with_goal_state(self) -> Histories<'a, H, D, S, crate::builder::WithGoals, A, K> {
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

	fn with_policy<B, K2>(self) -> Histories<'a, H, D, S, G, B, K2> {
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

impl<'a, H: History + 'a, D, S, G, A: CanAudit, K> Histories<'a, H, D, S, G, A, K> {
	/// Repeat initialization, steps, offers, and rule checks, comparing observable results.
	///
	/// # Panics
	///
	/// Panics when repeated callbacks disagree.
	///
	/// A history can have one audit decision:
	///
	/// ```compile_fail,E0599
	/// # use klaw::{History, HistoryStep, Rules, Transition};
	/// # struct Empty;
	/// # impl History for Empty {
	/// #     type Event = ();
	/// #     type State = ();
	/// #     fn init(&self, _: &mut Rules) {}
	/// #     fn events(&self, _: &[()], _: &(), _: &mut Vec<()>) {}
	/// #     fn step(&self, _: (), _: &(), cx: HistoryStep<'_, ()>) -> Transition { cx.accept(()) }
	/// # }
	/// let _ = klaw::history(Empty).audit().audit();
	/// ```
	pub fn audit(mut self) -> Histories<'a, H, D, S, G, Audited, K> {
		self.audit = HistoryAudit::Full;
		self.with_policy()
	}
}

impl<'a, H: History + 'a, D, S, G, A: WeakenAudit> Histories<'a, H, D, S, G, A, Unkeyed> {
	/// Project each live state to a hashable abstract state and admit only the first history for
	/// each key in a reduced search. Call [`audit`](Histories::audit),
	/// [`audit_merges`](Histories::audit_merges) or [`assume_sound`](Histories::assume_sound)
	/// before running a keyed search.
	///
	/// A key can be chosen only once, regardless of where its audit is placed:
	///
	/// ```compile_fail,E0599
	/// # use klaw::{History, HistoryStep, Rules, Transition};
	/// # struct Empty;
	/// # impl History for Empty {
	/// #     type Event = ();
	/// #     type State = ();
	/// #     fn init(&self, _: &mut Rules) {}
	/// #     fn events(&self, _: &[()], _: &(), _: &mut Vec<()>) {}
	/// #     fn step(&self, _: (), _: &(), cx: HistoryStep<'_, ()>) -> Transition { cx.accept(()) }
	/// # }
	/// let _ = klaw::history(Empty).audit().key(|_: &()| ()).key(|_: &()| ());
	/// ```
	///
	/// ```compile_fail,E0599
	/// # use klaw::{History, HistoryStep, Rules, Transition};
	/// # struct Empty;
	/// # impl History for Empty {
	/// #     type Event = ();
	/// #     type State = ();
	/// #     fn init(&self, _: &mut Rules) {}
	/// #     fn events(&self, _: &[()], _: &(), _: &mut Vec<()>) {}
	/// #     fn step(&self, _: (), _: &(), cx: HistoryStep<'_, ()>) -> Transition { cx.accept(()) }
	/// # }
	/// let _ = klaw::history(Empty).key(|_: &()| ()).audit().key(|_: &()| ());
	/// ```
	pub fn key<Key, F>(self, f: F) -> Histories<'a, H, D, S, G, <A as WeakenAudit>::Next, Keyed>
	where
		Key: Eq + Hash + Send + 'static,
		F: Fn(&H::State) -> Key + Sync + 'a,
	{
		let mut this = self;
		this.key = Some(key::project(f));
		this.with_policy()
	}
}

impl<'a, H: History + 'a, D, S, G> Histories<'a, H, D, S, G, Unaudited, Keyed> {
	/// Skip the key audit after checking the same projection on a smaller instance.
	///
	/// A full audit before the key already made the reduction audited, so it cannot be replaced by
	/// an assumption:
	///
	/// ```compile_fail,E0599
	/// # use klaw::{History, HistoryStep, Rules, Transition};
	/// # struct Empty;
	/// # impl History for Empty {
	/// #     type Event = ();
	/// #     type State = ();
	/// #     fn init(&self, _: &mut Rules) {}
	/// #     fn events(&self, _: &[()], _: &(), _: &mut Vec<()>) {}
	/// #     fn step(&self, _: (), _: &(), cx: HistoryStep<'_, ()>) -> Transition { cx.accept(()) }
	/// # }
	/// let _ = klaw::history(Empty).audit().key(|_: &()| ()).assume_sound();
	/// ```
	pub fn assume_sound(self) -> Histories<'a, H, D, S, G, crate::builder::Assumed, Keyed> {
		let mut this = self;
		this.audit = HistoryAudit::Off;
		this.with_policy()
	}

	/// Compare up to two steps from each merge while keeping the reduced search. Compare
	/// the distinct offers, acceptance, rule results, goals, quietness and projected keys
	/// of the merged history and its representative, then repeat at each matching accepted
	/// child. A later difference can still escape. Also run [`audit`](Histories::audit)
	/// on a smaller instance.
	///
	/// Both paths use the remaining depth of the merged history. At [`up_to`](Histories::up_to)
	/// the leaf has no outgoing checks. At [`max_depth`](Histories::max_depth) the audit still
	/// probes offers for acceptance and step rules to settle terminality, without inspecting
	/// the resulting states. At [`max_histories`](Histories::max_histories) it may project a
	/// child to test membership, but asks invariants and goals and continues only for admitted
	/// keys. Comparisons before the cap can wait for ordered admission to finish. An early
	/// find checks pending merges against the keys admitted so far before returning its
	/// witness. A violation or cancellation can end the audit early.
	/// A report counts only the search. No agreement follows for an unchecked suffix.
	///
	/// # Panics
	///
	/// Panics when the histories disagree on an observation the audit compares.
	///
	/// A full audit before the key already made the reduction audited, so a merge-only audit cannot
	/// replace it:
	///
	/// ```compile_fail,E0599
	/// # use klaw::{History, HistoryStep, Rules, Transition};
	/// # struct Empty;
	/// # impl History for Empty {
	/// #     type Event = ();
	/// #     type State = ();
	/// #     fn init(&self, _: &mut Rules) {}
	/// #     fn events(&self, _: &[()], _: &(), _: &mut Vec<()>) {}
	/// #     fn step(&self, _: (), _: &(), cx: HistoryStep<'_, ()>) -> Transition { cx.accept(()) }
	/// # }
	/// let _ = klaw::history(Empty).audit().key(|_: &()| ()).audit_merges();
	/// ```
	pub fn audit_merges(mut self) -> Histories<'a, H, D, S, G, Audited, Keyed> {
		self.audit = HistoryAudit::Merges;
		self.with_policy()
	}
}

impl<'a, H: History + 'a, G, A: AuditReady, K> Histories<'a, H, DepthPolicy, Full, G, A, K> {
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
	/// if an audit detects a difference, or past 2^32 histories kept to extend, distinct history keys,
	/// or offers in one level.
	///
	/// If the model panics, such as by a production `debug_assert!`, again with a `String` naming
	/// the history it was evaluating before the original message. A payload that is not a string
	/// is resumed after printing it. Histories are evaluated breadth first, so it is a shortest
	/// one panicking in [`init`](History::init), [`step`](History::step), [`events`](History::events), or the
	/// [invariant](History::invariant).
	pub fn check(self) -> CheckResult<H::Event> {
		self.verify()
	}
}

impl<H: History, A: AuditReady, K> Histories<'_, H, DepthPolicy, Full, crate::builder::NoGoals, A, K> {
	/// A shortest accepted history with at most the depth's events whose observation `goal` holds
	/// of, or `None` once every one is checked without it.
	pub fn find(self, goal: impl Fn(&H, &H::State) -> bool) -> Found<H::Event> {
		self.seek(false, any(goal))
	}

	/// As [`find`](Histories::find), for a terminal history.
	pub fn find_quiet(self, goal: impl Fn(&H, &H::State) -> bool) -> Found<H::Event> {
		self.seek(true, quiet(goal))
	}
}

/// What every check and find does, whoever else evaluates histories.
impl<'a, H: History, S, G, A, K> Histories<'a, H, DepthPolicy, S, G, A, K> {
	fn verify(mut self) -> CheckResult<H::Event>
	where
		S: Ahead<H, Check, Box<Goal<'a, H>>>,
	{
		let goals = std::mem::take(&mut self.goals);
		match self.explore(Check, true, &goals.0) {
			Outcome::Complete(stats, hits) => goals.histories(stats, hits),
			Outcome::Hit(breach, stats, events) => Err(broken(breach, stats, events)),
			Outcome::Exceeded(exceeded) => Err(Error::Exceeded(exceeded)),
		}
	}

	/// Find a history `goal` holds of, settling terminal ones if told to.
	fn seek<P: Fn(&H, &H::State, bool) -> bool>(self, settles: bool, goal: P) -> Found<H::Event>
	where
		S: Ahead<H, Find, P>,
	{
		match self.explore(Find, settles, &[(Cow::Borrowed("find"), goal)]) {
			Outcome::Complete(_, mut hits) => Ok(hits.pop().flatten()),
			Outcome::Hit((), _, events) => Ok(Some(events)),
			Outcome::Exceeded(exceeded) => Err(exceeded),
		}
	}

	fn explore<M: Mode, P: Fn(&H, &H::State, bool) -> bool>(
		mut self,
		mode: M,
		settles: bool,
		goals: &[(Cow<'static, str>, P)],
	) -> Outcome<H::Event, M::Hit>
	where
		S: Ahead<H, M, P>,
	{
		let limit = self.depth.0;
		if let Some(store) = self.key.as_mut()
			&& self.audit == HistoryAudit::Off
			&& let Some(cap) = self.histories
			&& self.searches.workers() > 1
		{
			// Only capped probes can access the table concurrently. Partition
			// at most once per CPU and never more ways than there can be keys.
			let cpus = std::thread::available_parallelism().map_or(1, usize::from);
			store.split(self.searches.workers().min(cpus).min(cap));
		}
		let mut evaluator = Evaluator::new(
			&self.model,
			self.key.as_deref(),
			self.audit,
			self.histories,
			mode,
			settles,
			goals,
		)
		.watched_by(&self.progress);
		if S::ALONE {
			evaluator = evaluator.alone(limit);
		}
		search(&evaluator, limit, self.histories, &mut self.progress, &self.searches)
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
	keys: key::Candidates,
	offered: Vec<E>,
	/// What an audit's second evaluation offers.
	repeated: Vec<E>,
}

impl<E> Default for Scratch<E> {
	fn default() -> Self {
		Self {
			keys: key::Candidates::default(),
			offered: Vec::new(),
			repeated: Vec::new(),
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
	/// Admit a key as it is projected, for each depth apart if told so.
	admits: Option<bool>,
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
		// An audit replays every history, a key may merge it away, and `max_histories` can switch to
		// probing at the cap. Where a panic aborts, settling early could end the search before an
		// earlier failure is reported.
		let eager_quiet =
			settles && cfg!(panic = "unwind") && key.is_none() && audit == HistoryAudit::Off && histories.is_none();
		Self {
			model,
			key,
			audit: audit != HistoryAudit::Off,
			audit_merges: audit == HistoryAudit::Merges,
			mode,
			settles,
			defer_find: mode.found().is_some() && key.is_some() && audit == HistoryAudit::Full,
			eager_quiet,
			admits: None,
			goals,
		}
	}

	/// Settle each history only on its turn if a caller watches `progress`, as it may stop the search
	/// between evaluating that history and settling it.
	fn watched_by(mut self, progress: &Hook<'_>) -> Self {
		self.eager_quiet &= !progress.is_set();
		self
	}

	/// Admit each key as it is projected where only the search evaluates histories, each as it
	/// reaches it. An audit first compares two projections.
	fn alone(mut self, limit: Limit) -> Self {
		self.admits = (self.key.is_some() && !self.audit).then_some(limit.per_depth_keys());
		self
	}

	fn found(&self) -> Option<D::Hit> {
		(!self.defer_find).then(|| self.mode.found()).flatten()
	}

	fn state_key(&self, keys: &mut key::Candidates, state: &H::State, path: &[H::Event]) -> Option<key::Token> {
		self.key
			.map(|key| blame(|| key.project(keys, state), || context("`key`", &path, None)))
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
	fn capped_key(
		&self,
		keys: &mut key::Candidates,
		state: &H::State,
		path: &[H::Event],
		per_depth: bool,
	) -> (key::Token, Option<u32>) {
		let key = self.key.expect("reduced cap");
		let token = self.state_key(keys, state, path).expect("reduced cap");
		let seen = blame(
			|| key.seen(keys, &token, path.len(), per_depth, self.audit),
			|| context("history key equality", &path, None),
		);
		(token, seen)
	}

	fn observe_child(
		&self,
		keys: &mut key::Candidates,
		path: &[H::Event],
		state: &H::State,
		visit: Visit,
	) -> StepObservation {
		let projected = if let Visit::Capped { per_depth, .. } = visit {
			let (token, seen) = self.capped_key(keys, state, path, per_depth);
			if seen.is_none() {
				return StepObservation::Accepted {
					key: Some(token),
					within: false,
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
				key: projected.or_else(|| self.state_key(keys, state, path)),
				within: true,
				goals: self.goal_answers(path, state, false),
			}
		}
	}

	fn observe_behavior(
		&self,
		keys: &mut key::Candidates,
		path: &[H::Event],
		visit: Visit,
	) -> BehaviorObservation<H::Event> {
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
							within: false,
							goals: Vec::new(),
						}
					} else {
						let mut child_path = path.to_vec();
						child_path.push(event.clone());
						self.observe_child(keys, &child_path, &next, visit)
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

	fn audit_merge(&self, path: &[H::Event], representative: &[H::Event], visit: Visit, child: Option<Visit>) {
		let mut keys = key::Candidates::default();
		let actual = self.observe_behavior(&mut keys, path, visit);
		let expected = self.observe_behavior(&mut keys, representative, visit);
		assert_eq!(
			actual.offers.len(),
			expected.offers.len(),
			"distinct events differ for histories {representative:?} and {path:?}: {:?} vs {:?}",
			expected.offers,
			actual.offers
		);
		assert!(
			actual.offers.iter().all(|event| expected.offers.contains(event)),
			"events differ for histories {representative:?} and {path:?}: {:?} vs {:?}",
			expected.offers,
			actual.offers
		);
		for (event, actual) in &actual.steps {
			let (other, expected) = expected
				.steps
				.iter()
				.find(|(other, _)| other == event)
				.unwrap_or_else(|| {
					panic!("step event {event:?} missing for histories {representative:?} and {path:?}")
				});
			let extend = |prefix: &[H::Event], by: &H::Event| {
				let mut events = prefix.to_vec();
				events.push(by.clone());
				events
			};
			let child_path = extend(path, event);
			assert!(
				key::step_same(actual, expected, &child_path, self.key, &keys),
				"step behavior differs for histories {:?} and {:?}",
				extend(representative, other),
				child_path,
			);
			if let Some(visit) = child
				&& matches!(actual, StepObservation::Accepted { within: true, .. })
			{
				self.audit_merge(&child_path, &extend(representative, other), visit, None);
			}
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
		keys: &mut key::Candidates,
	) -> Evaluated<D::Hit, H::State> {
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
			let (token, seen) = self.capped_key(keys, &state, path, per_depth);
			let projected = key::Projected::Capped(token, seen);
			if seen.is_none() {
				// Keep the projection for the determinism check even when the state is out of bounds.
				return Ok((Verdict::Accepted(Vec::new()), None, Some(projected), None));
			}
			Some(projected)
		} else {
			None
		};
		let invariant = || blame(|| self.model.invariant(&state), || context("`invariant`", &path, None));
		if let Some(hit) = self.mode.rule(ViolationKind::Invariant, invariant) {
			return Ok((Verdict::Broken(hit), None, projected, None));
		}
		if visit == Visit::Extend || self.audit && matches!(visit, Visit::Capped { keep: true, .. }) {
			blame(
				|| self.model.events(path, &state, offered),
				|| context("`events`", &path, None),
			);
		}
		let mut holding = Vec::new();
		self.ask(path, &state, false, hits, 0, &mut holding)?;
		let key = match (projected, self.key, self.admits) {
			(None, Some(key), Some(per_depth)) => {
				let first = key.project_and_admit(&state, path.len(), per_depth, &path);
				Some(key::Projected::Admitted(first))
			}
			(projected, ..) => projected.or_else(|| self.state_key(keys, &state, path).map(key::Projected::Waiting)),
		};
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
		Scratch {
			offered,
			repeated,
			keys,
		}: &mut Scratch<H::Event>,
	) -> Evaluated<D::Hit, H::State> {
		let once = self.evaluate_once(path, parent, visit, hits, offered, keys);
		let settle = self.eager_quiet && visit == Visit::Extend && offered.is_empty();
		if !self.audit && !settle && visit != Visit::Probe {
			// Nothing below applies, and repacking the result would copy the state.
			return once;
		}
		let (verdict, state, key, _) = once?;
		if self.audit {
			let (second, _, second_key, _) = self.evaluate_once(path, None, visit, hits, repeated, keys)?;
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
						(Some(key::Projected::Waiting(first)), Some(key::Projected::Waiting(second)))
						| (Some(key::Projected::Capped(first, _)), Some(key::Projected::Capped(second, _))) => {
							assert!(
								blame(
									|| self.key.expect("key token").same(keys, first, second),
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
			if let Some(key::Projected::Waiting(token) | key::Projected::Capped(token, _)) = second_key {
				self.key.expect("audited key").discard(keys, token);
			}
		}
		// A step rule past a bound can disagree under audit, but never decides the check.
		if visit == Visit::Probe && matches!(verdict, Verdict::Broken(_)) {
			return Ok((Verdict::Accepted(Vec::new()), None, None, None));
		}
		if settle && matches!(verdict, Verdict::Accepted(_)) {
			let state = state.expect("an eager quiet child keeps its live state");
			let quiet = self.settle_early(path, &state, hits);
			// Its drop may panic, which belongs to this evaluation, as if it settled in turn.
			drop(state);
			return Ok((verdict, None, key, Some(quiet)));
		}
		Ok((verdict, state, key, None))
	}

	/// Settle the terminal history `path`, whose live `state` is used where it is known.
	fn settle(
		&self,
		path: &[H::Event],
		state: Option<&H::State>,
		hits: &[Option<Vec<H::Event>>],
	) -> Result<Settled<D::Hit>, GoalPanic> {
		let once = |state: Option<&H::State>| -> Result<_, GoalPanic> {
			let rebuilt;
			let state = match state {
				Some(state) => state,
				None => {
					rebuilt = rebuild(self.model, path, self.mode);
					&rebuilt
				}
			};
			let verdict = self.quiet(path, state);
			let mut holding = Vec::new();
			self.ask(path, state, true, hits, 0, &mut holding)?;
			Ok((verdict, holding))
		};
		let settled = once(state)?;
		if self.audit {
			let second = once(None)?;
			assert_eq!(settled.0, second.0, "replay/quiet after {path:?}");
			let differs = self.differ(&settled.1, &second.1);
			assert!(differs.is_empty(), "replay/goal {differs:?} after {path:?}");
		}
		Ok(settled)
	}

	/// As [`settle`](Evaluator::settle), before the history's turn, keeping any panic until then.
	fn settle_early(
		&self,
		path: &[H::Event],
		state: &H::State,
		hits: &[Option<Vec<H::Event>>],
	) -> BufferedQuiet<D::Hit> {
		catch_unwind(AssertUnwindSafe(|| {
			let verdict = self.quiet(path, state);
			let mut holding = Vec::new();
			match self.ask(path, state, true, hits, 0, &mut holding) {
				Ok(()) => BufferedQuiet::Settled((verdict, holding)),
				Err(panic) => BufferedQuiet::GoalPanic(Box::new(((verdict, holding), panic))),
			}
		}))
		.unwrap_or_else(BufferedQuiet::Panic)
	}

	/// Ask the goals after `goal`, whose panic while settling early no longer counts, so that none is
	/// asked twice.
	fn settle_after(
		&self,
		goal: usize,
		path: &[H::Event],
		(verdict, mut holding): Settled<D::Hit>,
		hits: &[Option<Vec<H::Event>>],
	) -> Result<Settled<D::Hit>, GoalPanic> {
		if hits[goal + 1..].iter().any(Option::is_none) {
			let state = rebuild(self.model, path, self.mode);
			self.ask(path, &state, true, hits, goal + 1, &mut holding)?;
		}
		Ok((verdict, holding))
	}

	/// The quiet rule's verdict on a terminal history.
	fn quiet(&self, path: &[H::Event], state: &H::State) -> Result<(), D::Hit> {
		let quiet = || blame(|| self.model.quiet(state), || context("`quiet`", &path, None));
		self.mode.rule(ViolationKind::Quiet, quiet).map_or(Ok(()), Err)
	}

	/// Add the goals from the `from`th on that hold of `observation`, told whether it is known to be
	/// terminal. Witnessed goals are skipped unless auditing, so an audit compares every goal on every
	/// replay.
	fn ask(
		&self,
		path: &[H::Event],
		observation: &H::State,
		terminal: bool,
		hits: &[Option<Vec<H::Event>>],
		from: usize,
		holding: &mut Vec<usize>,
	) -> Result<(), GoalPanic> {
		for (index, ((name, goal), hit)) in self.goals.iter().zip(hits).enumerate().skip(from) {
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
		Ok(())
	}

	/// The names of goals two evaluations disagree on.
	fn differ(&self, a: &[usize], b: &[usize]) -> Vec<&str> {
		(self.goals.iter().enumerate())
			.filter(|(index, _)| a.contains(index) != b.contains(index))
			.map(|(_, (name, _))| name.as_ref())
			.collect()
	}
}

#[cfg(test)]
mod test;
