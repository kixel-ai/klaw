//! Exact bounded history search: every accepted event sequence up to a depth, each replayed
//! by default once from scratch (a terminal one twice where that is asked about), in a
//! breadth-first tree with no state matching.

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

/// A model whose state is the events it accepted, checked by replaying each candidate history
/// from scratch, such as production code that cannot be cloned, compared, or hashed.
///
/// Unlike a [`Machine`](crate::Machine), nothing is matched: two histories that observe the same
/// are still two histories, each extended on its own, so the model never needs its own
/// identity. The depth, set by [`max_depth`](Histories::max_depth) or
/// [`up_to`](Histories::up_to), bounds the whole model, so a search either covers every history
/// up to it or stops at a shortest broken rule or witness. Use a `Machine` instead
/// where states recur, by shared states or cycles, or for transition rules and liveness.
///
/// The search assumes [`events`](History::events) and [`replay`](History::replay) are
/// deterministic. Without [audit](Histories::audit), it replays each history once, and only
/// replays a terminal history again to check its [quiet rule](History::quiet) and ask
/// [quiet goals](Histories::cover_quiet) about it, panicking if that replay is refused or breaks a rule. Past
/// [`max_depth`](Histories::max_depth), it replays only enough to find whether each history ends.
pub trait History {
	/// What the environment offers. The search compares a history's offers to evaluate equal
	/// ones once, and clones them to build histories, so equal events must replay alike.
	type Event: Clone + Eq + fmt::Debug;
	/// What a replay observed, read by [`events`](History::events), the
	/// [invariant](History::invariant), the [quiet rule](History::quiet), or a goal, then dropped.
	/// It need not be `Clone`, `Eq`, or `Hash`.
	type Observation;

	/// Push every event that may extend `history`, given what its replay observed, in order;
	/// [`replay`](History::replay) refuses the rest. An event offered twice is evaluated once,
	/// at its first position.
	fn events(&self, history: &[Self::Event], observation: &Self::Observation, out: &mut Vec<Self::Event>);

	/// Replay `history` from scratch, returning what it observed, or [`Disabled`] where its last
	/// event cannot happen. The empty history must replay.
	///
	/// Name a rule broken partway through with [`cx.require`](ReplayCx::require) or
	/// [`cx.rule`](ReplayCx::rule), which a check reports before asking the
	/// [invariant](History::invariant). A refused history must break none, or the check panics.
	///
	/// ```
	/// use klaw::{Disabled, History, ReplayCx};
	///
	/// /// A balance whose withdrawals never check it, though a deposit can hide the overdraft.
	/// struct Account;
	///
	/// impl History for Account {
	///     type Event = i32;
	///     type Observation = i32;
	///
	///     fn events(&self, _: &[i32], _: &i32, out: &mut Vec<i32>) {
	///         out.extend([2, -1]);
	///     }
	///
	///     fn replay(&self, history: &[i32], cx: &mut ReplayCx) -> Result<i32, Disabled> {
	///         let mut balance = 0;
	///         for amount in history {
	///             balance += amount;
	///             cx.require(balance >= 0, "Overdrawn");
	///         }
	///         Ok(balance)
	///     }
	/// }
	///
	/// let err = klaw::history(Account).up_to(3).check().unwrap_err();
	/// assert_eq!(err.rule(), Some("Overdrawn"));
	///
	/// // Replaying the counterexample breaks the same rule.
	/// let mut cx = ReplayCx::default();
	/// Account.replay(err.violation().unwrap().trace(), &mut cx)?;
	/// assert_eq!(cx.broken(), Some("Overdrawn"));
	/// # Ok::<(), Disabled>(())
	/// ```
	fn replay(&self, history: &[Self::Event], cx: &mut ReplayCx) -> Result<Self::Observation, Disabled>;

	/// Check the rules every accepted history keeps, naming the first one broken.
	fn invariant(&self, _observation: &Self::Observation) -> Result<(), &'static str> {
		Ok(())
	}

	/// Check a terminal history, which no event extends, naming the rule it breaks, or `Ok(())`
	/// where it may legitimately end there. Like
	/// [`Machine::quiet`](crate::Machine::quiet), it defaults to `"Deadlock"`.
	/// [`max_depth`](Histories::max_depth) proves every branch ends in one, while
	/// [`up_to`](Histories::up_to) never asks about a history it cuts off at the depth. Without
	/// [audit](Histories::audit), only these terminal histories are replayed a second time, to
	/// check this rule (in a check) and ask [quiet goals](Histories::cover_quiet) about them.
	///
	/// ```
	/// use klaw::{Disabled, History, ReplayCx};
	///
	/// /// A latch that opens once, after which nothing else can happen.
	/// struct Latch {
	///     may_stop_open: bool,
	/// }
	///
	/// impl History for Latch {
	///     type Event = ();
	///     type Observation = bool;
	///
	///     fn events(&self, history: &[()], _open: &bool, out: &mut Vec<()>) {
	///         if history.is_empty() {
	///             out.push(());
	///         }
	///     }
	///
	///     fn replay(&self, history: &[()], _: &mut ReplayCx) -> Result<bool, Disabled> {
	///         Ok(!history.is_empty())
	///     }
	///
	///     fn quiet(&self, open: &bool) -> Result<(), &'static str> {
	///         if self.may_stop_open || !open { Ok(()) } else { Err("StuckOpen") }
	///     }
	/// }
	///
	/// // The default would report a "Deadlock" for [()], which nothing extends.
	/// let Err(klaw::Error::Violation(violation)) = klaw::history(Latch { may_stop_open: false }).max_depth(1).check() else {
	///     panic!("expected a broken quiet rule");
	/// };
	/// assert_eq!(violation.rule, "StuckOpen");
	/// assert_eq!(violation.trace(), &[()]);
	/// klaw::history(Latch { may_stop_open: true }).max_depth(1).check().unwrap();
	/// ```
	fn quiet(&self, _observation: &Self::Observation) -> Result<(), &'static str> {
		Err("Deadlock")
	}
}

/// What one [`replay`](History::replay) reports beside its observation: the first rule it broke.
///
/// Make a [default](ReplayCx::default) one to replay a history by hand.
#[derive(Debug, Default)]
pub struct ReplayCx {
	broken: Option<&'static str>,
}

impl ReplayCx {
	/// Break the rule `result` names, unless an earlier one is already broken.
	pub fn rule(&mut self, result: Result<(), &'static str>) {
		if let Err(rule) = result {
			self.broken.get_or_insert(rule);
		}
	}

	/// Break `rule` unless `holds`.
	pub fn require(&mut self, holds: bool, rule: &'static str) {
		self.rule(if holds { Ok(()) } else { Err(rule) });
	}

	/// The first rule broken.
	pub fn broken(&self) -> Option<&'static str> {
		self.broken
	}
}

/// A search of every history of `model` up to a depth, run by [`check`](Histories::check) or
/// [`find`](Histories::find) once told what a history reaching past it means:
///
/// - [`max_depth`](Histories::max_depth) claims there is none, and fails if there is.
/// - [`up_to`](Histories::up_to) searches only a prefix of a model that goes on.
///
/// ```
/// use klaw::{Disabled, History, ReplayCx};
///
/// /// A stack holding at most `cap` items, whose pushes never check the cap.
/// struct Stack {
///     cap: usize,
/// }
///
/// #[derive(Clone, Debug, PartialEq, Eq)]
/// enum Op {
///     Push,
///     Pop,
/// }
///
/// impl History for Stack {
///     type Event = Op;
///     /// The stack's length; a production model would observe its real object here.
///     type Observation = usize;
///
///     fn events(&self, _: &[Op], _: &usize, out: &mut Vec<Op>) {
///         out.extend([Op::Push, Op::Pop]);
///     }
///
///     fn replay(&self, history: &[Op], _: &mut ReplayCx) -> Result<usize, Disabled> {
///         let mut len = 0;
///         for op in history {
///             match op {
///                 Op::Push => len += 1,
///                 Op::Pop if len == 0 => return Err(Disabled),
///                 Op::Pop => len -= 1,
///             }
///         }
///         Ok(len)
///     }
///
///     fn invariant(&self, len: &usize) -> Result<(), &'static str> {
///         if *len > self.cap { Err("WithinCap") } else { Ok(()) }
///     }
/// }
///
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// // Every history of up to two operations: [], [Push], [Push, Push], and [Push, Pop].
/// let stats = klaw::history(Stack { cap: 2 }).up_to(2).check()?.stats;
/// assert_eq!(stats.distinct, 4);
/// // Pushes never stop, so no history is quiet and the quiet rule never ran.
/// assert_eq!(stats.quiet, 0);
///
/// // A shortest history filling the stack, read against the model's own cap.
/// let full = klaw::history(Stack { cap: 2 }).up_to(2).find(|stack, len| *len == stack.cap)?;
/// assert_eq!(full, Some(vec![Op::Push, Op::Push]));
///
/// // Require a witness while checking the rules.
/// let report = klaw::history(Stack { cap: 2 }).up_to(2)
///     .cover("full", |stack, len| *len == stack.cap)
///     .check()?;
/// assert_eq!(report.witness("full").unwrap(), [Op::Push, Op::Push]);
///
/// // Three operations overfill it.
/// let Err(klaw::Error::Violation(violation)) = klaw::history(Stack { cap: 2 }).up_to(3).check() else { panic!() };
/// assert_eq!(violation.rule, "WithinCap");
/// assert_eq!(violation.trace(), &[Op::Push, Op::Push, Op::Push]);
///
/// // Two operations never reach three items.
/// let missing = klaw::history(Stack { cap: 2 }).up_to(2).find(|_, len| *len == 3);
/// assert_eq!(missing?, None);
///
/// // Claiming that no history is longer fails.
/// let Err(klaw::Error::Exceeded(exceeded)) = klaw::history(Stack { cap: 2 }).max_depth(2).check() else { panic!() };
/// assert_eq!(exceeded.trace, [Op::Push, Op::Push, Op::Push]);
/// # Ok(())
/// # }
/// ```
///
/// Without either, a search does not compile:
///
/// ```compile_fail,E0599
/// use klaw::{Disabled, History, ReplayCx};
///
/// struct Empty;
///
/// impl History for Empty {
///     type Event = ();
///     type Observation = ();
///
///     fn events(&self, _: &[()], _: &(), _: &mut Vec<()>) {}
///
///     fn replay(&self, _: &[()], _: &mut ReplayCx) -> Result<(), Disabled> {
///         Ok(())
///     }
/// }
///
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
type Goal<'a, H> = dyn Fn(&H, &<H as History>::Observation, bool) -> bool + Sync + 'a;

/// What a find returns.
type Found<E> = Result<Option<Vec<E>>, Box<Exceeded<Vec<E>>>>;

/// A goal predicate panicked while a worker was evaluating a history.
type GoalPanic = (usize, Payload);

/// A terminal history's quiet verdict and goals reached there.
type Settled<H> = (Result<(), H>, Vec<usize>);

/// A goal on any accepted history.
fn any<H: History>(pred: impl Fn(&H, &H::Observation) -> bool) -> impl Fn(&H, &H::Observation, bool) -> bool {
	move |model, observation, terminal| !terminal && pred(model, observation)
}

/// A goal on a terminal history.
fn quiet<H: History>(pred: impl Fn(&H, &H::Observation) -> bool) -> impl Fn(&H, &H::Observation, bool) -> bool {
	move |model, observation, terminal| terminal && pred(model, observation)
}

impl<'a, H: History + 'a, D, S> Histories<'a, H, D, S> {
	/// Repeat replays and offers, comparing acceptance, rules broken, offered events, and observable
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
	/// # use klaw::{Disabled, History, ReplayCx};
	/// /// Any sequence of three events.
	/// struct Any;
	///
	/// impl History for Any {
	///     type Event = u8;
	///     type Observation = ();
	///
	///     fn events(&self, _: &[u8], _: &(), out: &mut Vec<u8>) {
	///         out.extend([0, 1, 2]);
	///     }
	///
	///     fn replay(&self, _: &[u8], _: &mut ReplayCx) -> Result<(), Disabled> {
	///         Ok(())
	///     }
	/// }
	///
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

	/// Require an accepted history `pred` holds of, given the model and what the history's
	/// replay observed. It is asked at most once of each history, except a worker may replay a
	/// child after ignoring a goal panic that an earlier history made irrelevant. It must be
	/// `Sync`, though the model need not be.
	///
	/// # Panics
	///
	/// If the name is already registered.
	pub fn cover(
		mut self,
		name: impl Into<Cow<'static, str>>,
		pred: impl Fn(&H, &H::Observation) -> bool + Sync + 'a,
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
		pred: impl Fn(&H, &H::Observation) -> bool + Sync + 'a,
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
	/// a shortest one breaking a rule: one its [replay](History::replay) names, the
	/// [invariant](History::invariant), or the [quiet rule](History::quiet) for a terminal
	/// history, which no event extends. At an [`up_to`](Histories::up_to) depth nothing is
	/// extended, so no quiet rule is checked there and a pass proves the rules only up to it. At a
	/// [`max_depth`](Histories::max_depth), a history any event extends is [`Exceeded`] unless a
	/// rule is broken. A pass also requires every [`cover`](Histories::cover) goal, over which a
	/// broken rule or an exceeded depth takes precedence.
	///
	/// Of the shortest, a broken replay rule or invariant comes before a broken quiet rule, then
	/// the first in the order histories are offered. [`Stats::distinct`] counts the histories checked, the
	/// empty one included, [`Stats::quiet`] the terminal ones whose quiet rule was checked, and
	/// [`Stats::queue`] the widest level kept to extend.
	///
	/// # Panics
	///
	/// If the empty history does not replay, since that model has no history to check, if a
	/// terminal history refuses its second replay or breaks a rule in it, if a refused replay
	/// broke a rule, or past 2^32 histories kept to extend.
	///
	/// If the model panics, such as by a production `debug_assert!`, again with a `String` naming
	/// the history it was evaluating before the original message. A payload that is not a string
	/// is resumed after printing it. Histories are evaluated breadth first, so it is a shortest
	/// one panicking in [`replay`](History::replay), [`events`](History::events), or the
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
	/// search goes on past a broken replay rule, invariant, or quiet rule.
	///
	/// # Panics
	///
	/// As [`check`](Histories::check), or if [`cover`](Histories::cover) or
	/// [`cover_quiet`](Histories::cover_quiet) registered a goal, which this would not check.
	pub fn find(self, goal: impl Fn(&H, &H::Observation) -> bool) -> Found<H::Event> {
		self.seek(false, any(goal))
	}

	/// As [`find`](Histories::find), for a terminal history, as
	/// [`cover_quiet`](Histories::cover_quiet) defines it. It shows only that the history is
	/// reachable, not that its [quiet rule](History::quiet) passes.
	pub fn find_quiet(self, goal: impl Fn(&H, &H::Observation) -> bool) -> Found<H::Event> {
		self.seek(true, quiet(goal))
	}

	fn seek(mut self, settles: bool, goal: impl Fn(&H, &H::Observation, bool) -> bool) -> Found<H::Event> {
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

/// The rule and the history, which [`History::replay`] reproduces.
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
	/// `replay` refused it.
	Disabled,
	/// It broke a replay rule or an invariant.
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
	/// Whether to replay a terminal history again, for its quiet rule or for quiet goals.
	settles: bool,
	goals: &'a [(Cow<'static, str>, G)],
}

impl<H: History, D: Mode, G: Fn(&H, &H::Observation, bool) -> bool> Evaluator<'_, H, D, G> {
	/// The goals holding of `observation`, told whether it is known to be terminal. Witnessed goals are skipped
	/// unless auditing, so an audit compares every goal on every replay.
	fn holding(
		&self,
		path: &[H::Event],
		observation: &H::Observation,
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
	fn replay(&self, path: &[H::Event]) -> (Result<H::Observation, Disabled>, Option<D::Hit>) {
		let mut cx = ReplayCx::default();
		let result = blame(|| self.model.replay(path, &mut cx), || context("`replay`", &path, None));
		if result.is_err()
			&& let Some(rule) = cx.broken
		{
			panic!("`replay` refused {path:?} but broke rule {rule:?}");
		}
		(
			result,
			cx.broken
				.and_then(|rule| self.mode.rule(ViolationKind::StepRule, || Err(rule))),
		)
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
fn distinct<E: Eq>(offers: &[E]) -> impl Iterator<Item = &E> {
	(offers.iter().enumerate())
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
fn search<H: History, D: Mode, G: Fn(&H, &H::Observation, bool) -> bool>(
	evaluator: &Evaluator<'_, H, D, G>,
	limit: Limit,
	histories: Option<usize>,
	progress: &mut Hook<'_>,
	ahead: impl Fn(&Level<'_, H::Event>) -> Vec<Extended<H::Event, D::Hit>>,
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
	match evaluator
		.evaluate(&path, last > 0, &hits, &mut scratch, &mut current_offers)
		.unwrap_or_else(|(_, payload)| resume_unwind(payload))
	{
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
			let mut events = distinct(parent_events);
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
							evaluator
								.evaluate(&path, want_events, &hits, &mut scratch, &mut next_offers)
								.unwrap_or_else(|(_, payload)| resume_unwind(payload))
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
		level = level.end..nodes.len() + 1;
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

mod threads;

#[cfg(test)]
mod test;
