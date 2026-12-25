//! Exact bounded history search: every accepted event sequence up to a depth, each replayed
//! by default once from scratch (a terminal one twice), in a breadth-first tree with no
//! state matching.

use std::fmt;
use std::ops::Range;
use std::panic::resume_unwind;

use crate::panic::{Payload, blame, context};
use crate::{Bound, Coverage, Disabled, Goals, Stats, Uncovered};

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
/// replays a terminal history again to check its [quiet rule](History::quiet) and ask goals
/// about it as quiet, panicking if that replay is refused or breaks a rule. Past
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
	/// Account.replay(&err.broken().unwrap().events, &mut cx)?;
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
	/// [`Explore::quiet`](crate::Explore::quiet), it defaults to `"Deadlock"`.
	/// [`max_depth`](Histories::max_depth) proves every branch ends in one, while
	/// [`up_to`](Histories::up_to) never asks about a history it cuts off at the depth. Without
	/// [audit](Histories::audit), only these terminal histories are replayed a second time, to check this rule (in a check) and ask goals about
	/// them as quiet.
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
	/// let Err(klaw::history::Error::Broken(broken)) = klaw::history(Latch { may_stop_open: false }).max_depth(1).check() else {
	///     panic!("expected a broken quiet rule");
	/// };
	/// assert_eq!(broken.rule, "StuckOpen");
	/// assert_eq!(broken.events, [()]);
	/// klaw::history(Latch { may_stop_open: true }).max_depth(1).check().unwrap();
	/// ```
	fn quiet(&self, _observation: &Self::Observation) -> Result<(), &'static str> {
		Err("Deadlock")
	}
}

/// What one [`replay`](History::replay) reports beside its observation: the first rule it broke.
///
/// [`Histories::find`] ignores rules, so its replays record none. A
/// [default](ReplayCx::default) one records them, to replay a history by hand.
#[derive(Debug, Default)]
pub struct ReplayCx {
	ignore_rules: bool,
	broken: Option<&'static str>,
}

impl ReplayCx {
	/// Break the rule `result` names, unless an earlier one is already broken.
	pub fn rule(&mut self, result: Result<(), &'static str>) {
		if let Err(rule) = result
			&& !self.ignore_rules
		{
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
/// let stats = klaw::history(Stack { cap: 2 }).up_to(2).check()?;
/// assert_eq!(stats.distinct, 4);
/// // Pushes never stop, so no history is quiet and the quiet rule never ran.
/// assert_eq!(stats.quiet, 0);
///
/// // A shortest history filling the stack, read against the model's own cap.
/// let full = klaw::history(Stack { cap: 2 }).up_to(2).find(|stack, len, _| *len == stack.cap)?;
/// assert_eq!(full, Some(vec![Op::Push, Op::Push]));
///
/// // Require a witness while checking the rules.
/// let covered = klaw::history(Stack { cap: 2 }).up_to(2)
///     .cover("full", |stack, len, _| *len == stack.cap)
///     .check()?;
/// assert_eq!(covered.witness("full").unwrap(), &[Op::Push, Op::Push]);
///
/// // Three operations overfill it.
/// let Err(klaw::history::Error::Broken(broken)) = klaw::history(Stack { cap: 2 }).up_to(3).check() else { panic!() };
/// assert_eq!(broken.rule, "WithinCap");
/// assert_eq!(broken.events, [Op::Push, Op::Push, Op::Push]);
///
/// // Two operations never reach three items.
/// let missing = klaw::history(Stack { cap: 2 }).up_to(2).find(|_, len, _| *len == 3);
/// assert_eq!(missing?, None);
///
/// // Claiming that no history is longer fails.
/// let Err(klaw::history::Error::Exceeded(exceeded)) = klaw::history(Stack { cap: 2 }).max_depth(2).check() else { panic!() };
/// assert_eq!(exceeded.events, [Op::Push, Op::Push, Op::Push]);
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
pub fn history<H: History>(model: H) -> Histories<H, Unset> {
	Histories {
		model,
		audit: false,
		depth: Unset,
		goals: (),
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

/// A bounded history search, configured by [`history`].
#[must_use = "a history search runs only when checked"]
pub struct Histories<H, D = DepthPolicy, G = ()> {
	goals: G,
	model: H,
	audit: bool,
	depth: D,
}

impl<H, G> Histories<H, Unset, G> {
	/// Require every history to end within `d` events, so a pass covers the whole model and
	/// checked the [quiet rule](History::quiet) at the end of every branch. If any history of `d`
	/// events can be extended, the search ends with [`Exceeded`] once every history up to `d` is
	/// checked without a verdict.
	pub fn max_depth(self, d: usize) -> Histories<H, DepthPolicy, G> {
		self.limit(Limit::MaxDepth(d))
	}

	/// Search only the histories of at most `d` events, leaving out longer ones. One of `d`
	/// events is never extended, so it is never quiet, whether or not an event could extend it.
	/// A pass proves the rules only up to `d`.
	pub fn up_to(self, d: usize) -> Histories<H, DepthPolicy, G> {
		self.limit(Limit::UpTo(d))
	}

	fn limit(self, limit: Limit) -> Histories<H, DepthPolicy, G> {
		Histories {
			goals: self.goals,
			model: self.model,
			audit: self.audit,
			depth: DepthPolicy(limit),
		}
	}
}

/// Use as the goal type in a helper returning [`Histories`] configured with [`Histories::cover`].
pub type HistoryGoals<'a, H> = Goals<dyn Fn(&H, &<H as History>::Observation, bool) -> bool + 'a>;

impl<H: History, D, G> Histories<H, D, G> {
	/// Repeat replays and offers, comparing acceptance, rules broken, offered events, and observable rule or goal
	/// results. Differences invisible to those callbacks cannot be detected.
	///
	/// # Panics
	///
	/// If the repeated evaluations disagree.
	pub fn audit(self) -> Self {
		Self { audit: true, ..self }
	}

	/// Require a shortest accepted history whose observation satisfies the predicate, also told
	/// whether the history is quiet: found to have no accepted extension, so its
	/// [quiet rule](History::quiet) is checked. A history at an [`up_to`](Histories::up_to) depth
	/// is never quiet, so a goal requiring quiet is never met by cutting a history off there.
	///
	/// The predicate is first called with `quiet = false` as each history is replayed, before its
	/// children settle whether it is quiet. That answer is discarded if the history turns out to
	/// be terminal, and the predicate is then called with `quiet = true` on a second replay, so it
	/// is told `quiet = true` only of terminal histories.
	///
	/// # Panics
	///
	/// Registering the same name twice panics.
	pub fn cover<'a>(
		self,
		name: &'static str,
		pred: impl Fn(&H, &H::Observation, bool) -> bool + 'a,
	) -> Histories<H, D, HistoryGoals<'a, H>>
	where
		G: Into<HistoryGoals<'a, H>>,
	{
		Histories {
			model: self.model,
			audit: self.audit,
			depth: self.depth,
			goals: self.goals.into().add(name, Box::new(pred)),
		}
	}
}

impl<H: History, G> Histories<H, DepthPolicy, G> {
	fn run(&self, goals: &HistoryGoals<'_, H>) -> Result<Coverage<Vec<H::Event>>, Error<H::Event>> {
		let named: Vec<_> = goals.named().collect();
		let evaluator = Evaluator {
			model: &self.model,
			audit: self.audit,
			rules: true,
			goals: &named,
		};
		match search(&evaluator, self.depth.0, |_| Vec::new()) {
			Outcome::Complete(stats, hits) => goals.finish(stats, hits).map_err(Error::Uncovered),
			Outcome::Broken(rule, events) => Err(Error::Broken(Broken { rule, events })),
			Outcome::Exceeded(exceeded) => Err(Error::Exceeded(exceeded)),
			Outcome::Found(_) => unreachable!("rules are checked"),
		}
	}
}

impl<H: History> Histories<H, DepthPolicy, HistoryGoals<'_, H>> {
	/// As for plain [`check`](Histories::check), capturing each goal's first shortest path in offer order.
	/// Only a terminal history can witness a goal requiring `quiet`. A broken rule, including
	/// [quiet](History::quiet), or an [exceeded](Exceeded) depth takes precedence over any missing
	/// goals.
	///
	/// # Panics
	///
	/// As for plain [`check`](Histories::check).
	pub fn check(self) -> Result<Coverage<Vec<H::Event>>, Error<H::Event>> {
		self.run(&self.goals)
	}
}

/// Why a bounded history check failed.
#[non_exhaustive]
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error<E> {
	/// An accepted history broke a rule.
	Broken(Broken<E>),
	/// A history reaches past [`max_depth`](Histories::max_depth), without a verdict.
	Exceeded(Exceeded<E>),
	/// The complete search missed named goals.
	Uncovered(Uncovered<Vec<E>>),
}

impl<E> Error<E> {
	/// The broken rule and its history, or `None` if the search missed goals or exceeded its depth.
	pub fn broken(&self) -> Option<&Broken<E>> {
		match self {
			Self::Broken(broken) => Some(broken),
			Self::Exceeded(_) | Self::Uncovered(_) => None,
		}
	}

	/// Consume the error into its broken rule and history, or `None` if the search missed goals or exceeded its depth.
	pub fn into_broken(self) -> Option<Broken<E>> {
		match self {
			Self::Broken(broken) => Some(broken),
			Self::Exceeded(_) | Self::Uncovered(_) => None,
		}
	}

	/// The broken rule's name, or `None` if the search missed goals or exceeded its depth.
	pub fn rule(&self) -> Option<&'static str> {
		self.broken().map(|broken| broken.rule)
	}
}

impl<E: fmt::Debug> fmt::Display for Error<E> {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		match self {
			Self::Broken(e) => e.fmt(f),
			Self::Exceeded(e) => e.fmt(f),
			Self::Uncovered(e) => e.fmt(f),
		}
	}
}
impl<E: fmt::Debug> std::error::Error for Error<E> {}

impl<H: History> Histories<H> {
	/// Check every accepted history with at most the depth's events, breadth first, and return
	/// a shortest one breaking a rule: one its [replay](History::replay) names, the
	/// [invariant](History::invariant), or the [quiet rule](History::quiet) for a terminal
	/// history, which no event extends. At an [`up_to`](Histories::up_to) depth nothing is
	/// extended, so no quiet rule is checked there and a pass proves the rules only up to it. At a
	/// [`max_depth`](Histories::max_depth), a history any event extends is [`Exceeded`] unless a
	/// rule is broken.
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
	/// [invariant](History::invariant). [`find`](Histories::find) names the history it was
	/// evaluating, which may be a child it probed to confirm a witness.
	pub fn check(self) -> Result<Stats, Error<H::Event>> {
		self.run(&().into()).map(|covered| covered.stats)
	}

	/// A shortest accepted history with at most the depth's events whose observation `goal`
	/// holds of, the first offered of those, `None` once every one is checked without it, or
	/// [`Exceeded`] if a history also reaches past [`max_depth`](Histories::max_depth). `goal` is
	/// told whether the history is quiet, as for [`cover`](Histories::cover), including being
	/// asked as not quiet before that is settled.
	/// Once its witness is settled, the histories still before it are settled by replaying one
	/// accepted extension each, and the rest are never replayed. It also receives the model, so
	/// it can ask about any rule, broken or not: rules are not checked, so the search goes on past
	/// a broken replay rule, invariant, or quiet rule, and a quiet witness shows only that a
	/// terminal history is reachable, not that its quiet rule passes.
	///
	/// # Panics
	///
	/// As [`check`](Histories::check).
	pub fn find(
		self,
		goal: impl Fn(&H, &H::Observation, bool) -> bool,
	) -> Result<Option<Vec<H::Event>>, Exceeded<H::Event>> {
		let evaluator = Evaluator {
			model: &self.model,
			audit: self.audit,
			rules: false,
			goals: &[("find", goal)],
		};
		match search(&evaluator, self.depth.0, |_| Vec::new()) {
			Outcome::Complete(..) => Ok(None),
			Outcome::Found(events) => Ok(Some(events)),
			Outcome::Exceeded(exceeded) => Err(exceeded),
			Outcome::Broken(..) => unreachable!("rules are not checked"),
		}
	}
}

/// A rule an accepted history breaks, and a shortest such history.
#[non_exhaustive]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Broken<E> {
	/// The rule's name: a replay's, the invariant's, or the quiet rule's.
	pub rule: &'static str,
	/// The history, which [`History::replay`] reproduces.
	pub events: Vec<E>,
}

impl<E: fmt::Debug> fmt::Display for Broken<E> {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		write!(
			f,
			"{} broken after {} events: {:?}",
			self.rule,
			self.events.len(),
			self.events
		)
	}
}

impl<E: fmt::Debug> std::error::Error for Broken<E> {}

/// A search with a history reaching past its [`max_depth`](Histories::max_depth), without a
/// verdict: every history up to the depth was checked, and none longer was.
#[non_exhaustive]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Exceeded<E> {
	/// The bound passed.
	pub bound: Bound,
	/// What the search covered, the histories past the bound excluded except from
	/// [`Stats::generated`], which counts one for each history they extend.
	pub stats: Stats,
	/// The histories accepted of each length, from the empty one's through the bound's.
	pub levels: Vec<usize>,
	/// A shortest history past the bound, the first offered.
	pub events: Vec<E>,
}

impl<E: fmt::Debug> fmt::Display for Exceeded<E> {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		crate::fmt_exceeded(f, "histories", self.bound, &self.stats, &self.levels)?;
		write!(f, ", reaching: {:?}", self.events)
	}
}

impl<E: fmt::Debug> std::error::Error for Exceeded<E> {}

/// How a search ended.
enum Outcome<E> {
	/// Every history up to the depth checked, with each goal's first shortest witness.
	Complete(Stats, Vec<Option<Vec<E>>>),
	Broken(&'static str, Vec<E>),
	Exceeded(Exceeded<E>),
	Found(Vec<E>),
}

/// An accepted history kept to extend: its parent's index, where the empty history is 0 and
/// the `i`th node is history `i + 1`, and the event extending it.
struct Node<E> {
	parent: u32,
	event: E,
}

/// Each goal's first shortest witness, recorded in the order histories are offered once their
/// quietness is settled.
struct Witnesses<E> {
	hits: Vec<Option<Vec<E>>>,
	/// Goals holding of the histories being extended while not quiet, as each history's index
	/// (as in [`Node`]) and the goal, settled in order from `cursor`.
	settling: Vec<(usize, usize)>,
	cursor: usize,
	/// The same for the histories being built.
	waiting: Vec<(usize, usize)>,
	/// Per goal, the first history at the depth it holds of, recorded once every shorter
	/// history is settled.
	deepest: Vec<Option<Vec<E>>>,
}

impl<E: Clone> Witnesses<E> {
	fn new(goals: usize) -> Self {
		Self {
			hits: (0..goals).map(|_| None).collect(),
			settling: Vec::new(),
			cursor: 0,
			waiting: Vec::new(),
			deepest: (0..goals).map(|_| None).collect(),
		}
	}

	/// Note the goals holding of the accepted history `path` if it is not quiet, at index
	/// `history` if kept, else at an `up_to` depth, where it is never quiet.
	fn busy(&mut self, goals: Vec<usize>, history: Option<usize>, path: &[E]) {
		for goal in goals {
			if self.hits[goal].is_some() {
				continue;
			}
			match history {
				Some(history) => self.waiting.push((history, goal)),
				None => {
					self.deepest[goal].get_or_insert_with(|| path.to_vec());
				}
			}
		}
	}

	/// Start the next level, whose parents are the histories just built.
	fn next_level(&mut self) {
		std::mem::swap(&mut self.settling, &mut self.waiting);
		self.waiting.clear();
		self.cursor = 0;
	}

	/// Settle `history`, the next parent in order, at `path`: where `quiet` holds the goals
	/// holding of it as quiet, else as noted while it was observed. Whether a goal was hit.
	fn settle(&mut self, history: usize, quiet: Option<Vec<usize>>, path: &[E]) -> bool {
		let start = self.cursor;
		while self.settling.get(self.cursor).is_some_and(|&(at, _)| at == history) {
			self.cursor += 1;
		}
		let busy = self.settling[start..self.cursor].iter().map(|&(_, goal)| goal);
		let holding = quiet.unwrap_or_else(|| busy.collect());
		let mut hit = false;
		for goal in holding {
			if self.hits[goal].is_none() {
				self.hits[goal] = Some(path.to_vec());
				hit = true;
			}
		}
		hit
	}

	/// Each goal's witness, a history at the depth where no shorter one held.
	fn finish(self) -> Vec<Option<Vec<E>>> {
		(self.hits.into_iter().zip(self.deepest))
			.map(|(hit, deepest)| hit.or(deepest))
			.collect()
	}
}

/// Result of evaluating one history, after its observation is dropped.
#[derive(Debug, PartialEq, Eq)]
enum Verdict {
	/// `replay` refused it.
	Disabled,
	/// It broke a replay rule or an invariant.
	Broken(&'static str),
	/// It was accepted and passed the rules, and these goals hold of it if it is not quiet.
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
struct Evaluator<'a, H, G> {
	model: &'a H,
	/// Whether to evaluate everything twice, panicking where the two differ.
	audit: bool,
	/// Whether to check the invariant and quiet rule.
	rules: bool,
	goals: &'a [(&'static str, G)],
}

impl<H: History, G: Fn(&H, &H::Observation, bool) -> bool> Evaluator<'_, H, G> {
	/// The goals holding of `observation`, told whether it is quiet. Witnessed goals are skipped
	/// unless auditing, so an audit compares every goal on every replay.
	fn holding(
		&self,
		path: &[H::Event],
		observation: &H::Observation,
		quiet: bool,
		hits: &[Option<Vec<H::Event>>],
	) -> Vec<usize> {
		(self.goals.iter().zip(hits).enumerate())
			.filter(|(_, ((name, goal), hit))| {
				(self.audit || hit.is_none())
					&& blame(
						|| goal(self.model, observation, quiet),
						|| context(&format!("goal {name:?}"), &path, None),
					)
			})
			.map(|(index, _)| index)
			.collect()
	}

	/// The names of goals two evaluations disagree on.
	fn differ(&self, a: &[usize], b: &[usize]) -> Vec<&'static str> {
		(self.goals.iter().enumerate())
			.filter(|(index, _)| a.contains(index) != b.contains(index))
			.map(|(_, (name, _))| *name)
			.collect()
	}

	/// Every replay and the rule it broke, naming its history if it panics.
	fn replay(&self, path: &[H::Event]) -> (Result<H::Observation, Disabled>, Option<&'static str>) {
		let mut cx = ReplayCx {
			ignore_rules: !self.rules,
			broken: None,
		};
		let result = blame(|| self.model.replay(path, &mut cx), || context("`replay`", &path, None));
		if result.is_err()
			&& let Some(rule) = cx.broken
		{
			panic!("`replay` refused {path:?} but broke rule {rule:?}");
		}
		(result, cx.broken)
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
	) -> Verdict {
		offered.clear();
		let (Ok(observation), broken) = self.replay(path) else {
			return Verdict::Disabled;
		};
		if let Some(rule) = broken {
			return Verdict::Broken(rule);
		}
		if self.rules
			&& let Err(rule) = blame(
				|| self.model.invariant(&observation),
				|| context("`invariant`", &path, None),
			) {
			return Verdict::Broken(rule);
		}
		if want_events {
			blame(
				|| self.model.events(path, &observation, offered),
				|| context("`events`", &path, None),
			);
		}
		Verdict::Accepted(self.holding(path, &observation, false, hits))
	}

	/// Evaluate `path`, appending the events it offers, if wanted and accepted, to `offers`.
	fn evaluate(
		&self,
		path: &[H::Event],
		want_events: bool,
		hits: &[Option<Vec<H::Event>>],
		scratch: &mut Scratch<H::Event>,
		offers: &mut Vec<H::Event>,
	) -> Verdict {
		let Scratch([offered, repeated]) = scratch;
		let verdict = self.evaluate_once(path, want_events, hits, offered);
		if self.audit {
			// The first observation is dropped before the second replay runs. Require identical
			// acceptance, verdicts, goal answers, and offered events.
			let second = self.evaluate_once(path, want_events, hits, repeated);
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
		verdict
	}

	/// Replay a terminal history again for its quiet rule, where checked, and the goals holding
	/// of it as quiet.
	fn settle_quiet(
		&self,
		path: &[H::Event],
		hits: &[Option<Vec<H::Event>>],
	) -> (Result<(), &'static str>, Vec<usize>) {
		let once = || {
			let (result, broken) = self.replay(path);
			let observation = result.ok()?;
			if let Some(rule) = broken {
				panic!(
					"an accepted history broke rule {rule:?} on another replay after {path:?}: replay must be deterministic"
				);
			}
			let verdict = if self.rules {
				blame(|| self.model.quiet(&observation), || context("`quiet`", &path, None))
			} else {
				Ok(())
			};
			Some((verdict, self.holding(path, &observation, true, hits)))
		};
		let settled = once();
		if self.audit {
			let second = once();
			assert_eq!(settled.is_some(), second.is_some(), "replay/quiet after {path:?}");
			if let (Some((a, x)), Some((b, y))) = (&settled, &second) {
				assert_eq!(a, b, "replay/quiet after {path:?}");
				let differs = self.differ(x, y);
				assert!(differs.is_empty(), "replay/goal {differs:?} after {path:?}");
			}
		}
		settled.unwrap_or_else(|| {
			panic!("an accepted history no longer replays after {path:?}: replay must be deterministic")
		})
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

	/// For `find`, settle whether `path`, kept to extend with `offers` and meeting the goal unless
	/// it is quiet, is a witness once every history before it is settled: it is unless it is
	/// terminal and the goal fails as quiet, where this is the count of its refused children.
	/// Settled now, it lets the search probe rather than fully evaluate the histories still to
	/// settle before it.
	fn confirm(&self, path: &[H::Event], offers: &[H::Event], hits: &[Option<Vec<H::Event>>]) -> Result<(), usize> {
		let mut child = path.to_vec();
		let mut refused = 0;
		for event in distinct(offers) {
			child.push(event.clone());
			if self.accepts(&child) {
				return Ok(());
			}
			refused += 1;
			child.pop();
		}
		if self.settle_quiet(path, hits).1.is_empty() {
			Err(refused)
		} else {
			Ok(())
		}
	}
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

/// The parents a search is about to extend.
struct Level<'a, E> {
	nodes: &'a [Node<E>],
	/// Their indices, as in [`Node`].
	parents: Range<usize>,
	offers: &'a [E],
	/// Where each parent's offers end.
	ends: &'a [usize],
	/// Whether their children are extended in turn, so what those offer is wanted.
	keep: bool,
	/// Whether their children are past `max_depth`, so one accepted is all each parent needs.
	past: bool,
}

/// What extending one parent ahead of the search found, as far as one thread would extend it.
struct Extended<E> {
	/// Each distinct offer's verdict in order, with the events an accepted one offers in turn.
	children: Vec<(Verdict, Vec<E>)>,
	/// The parent's quiet rule, where every offer was refused.
	quiet: Option<Result<(), &'static str>>,
	/// What panicked: the child after `children`, or the quiet rule where every offer was refused.
	panic: Option<Payload>,
}

impl<E> Default for Extended<E> {
	fn default() -> Self {
		Self {
			children: Vec::new(),
			quiet: None,
			panic: None,
		}
	}
}

/// Search every history of the model up to `limit`'s depth breadth first, checking the rules if
/// the evaluator does and recording each goal's first shortest witness, or else stopping at the
/// first witness of a goal.
///
/// Whether a history is quiet is settled only once its children are replayed, so a goal is
/// asked of each history as not quiet while it is observed, and as quiet only on a terminal
/// history's second replay, then recorded in the order histories are offered as each is
/// settled. A goal is never told a history is quiet that is not.
///
/// `find` settles a history meeting its goal unless quiet as soon as it is observed, by probing
/// for one accepted child or else asking the goal as quiet. Once it has a witness, it settles the
/// histories still before it by probing each for one accepted child, and returns.
///
/// `ahead` may extend a level's first parents before the search reaches them, such as on several
/// threads. The search takes what it found in the order one thread would find it, and evaluates
/// each history it left out only once reached, so it decides nothing but who replays.
fn search<H: History, G: Fn(&H, &H::Observation, bool) -> bool>(
	evaluator: &Evaluator<'_, H, G>,
	limit: Limit,
	ahead: impl Fn(&Level<'_, H::Event>) -> Vec<Extended<H::Event>>,
) -> Outcome<H::Event> {
	// The longest histories checked, and the longest replayed: under `max_depth`, one event more,
	// each only to settle whether the history it extends is terminal.
	let (depth, last) = match limit {
		Limit::MaxDepth(depth) => (depth, depth.saturating_add(1)),
		Limit::UpTo(depth) => (depth, depth),
	};
	let rules = evaluator.rules;
	let mut scratch = Scratch::default();
	let mut witnesses = Witnesses::new(evaluator.goals.len());
	let mut path = Vec::new();
	let mut current_offers: Vec<H::Event> = Vec::new();
	let mut current_ends: Vec<usize> = Vec::new();
	let mut stats = Stats {
		distinct: 1,
		generated: 0,
		depth: 0,
		queue: usize::from(last > 0),
		refused: 0,
		quiet: 0,
	};
	// For `find`, its confirmed witness's index (as in [`Node`]), returned once the histories
	// before it are settled.
	let mut found = None;
	match evaluator.evaluate(&path, last > 0, &witnesses.hits, &mut scratch, &mut current_offers) {
		Verdict::Disabled => panic!("the empty history is disabled: a history model must accept it"),
		Verdict::Broken(rule) => return Outcome::Broken(rule, path),
		Verdict::Accepted(busy) => {
			if last > 0 {
				current_ends.push(current_offers.len());
			}
			if !rules && last > 0 && !busy.is_empty() {
				match evaluator.confirm(&path, &current_offers, &witnesses.hits) {
					Ok(()) => found = Some(0),
					// The empty history is terminal and was the only one left to check.
					Err(refused) => {
						stats.refused = refused;
						stats.quiet = 1;
						return Outcome::Complete(stats, vec![None]);
					}
				}
			} else {
				witnesses.busy(busy, (last > 0).then_some(0), &path);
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
	for length in 1..=last {
		// The last level is never extended, so it is not kept.
		let keep = length < last;
		// Past `max_depth`, a history only shows that the one it extends is not terminal.
		let past = length > depth;
		let mut exceeded = None;
		let before = stats.distinct;
		// A child's broken rule, or for `find` a child at the depth meeting the goal, reported once
		// the level's shorter histories are settled.
		let mut pending = None;
		witnesses.next_level();
		next_offers.clear();
		next_ends.clear();
		let mut extended = ahead(&Level {
			nodes: &nodes,
			parents: level.clone(),
			offers: &current_offers,
			ends: &current_ends,
			keep,
			past,
		})
		.into_iter();
		for parent in level.clone() {
			write_path(&nodes, parent, &mut path);
			if found == Some(parent) {
				return Outcome::Found(path);
			}
			let parent_events = offered(&current_offers, &current_ends, parent - level.start);
			let Extended {
				children,
				quiet: settled,
				mut panic,
			} = extended.next().unwrap_or_default();
			let mut children = children.into_iter();
			// Once a child's outcome is pending or `find` has its witness, the remaining parents'
			// children only matter to settle whether each is terminal, which one accepted child does.
			let probe = past || pending.is_some() || found.is_some();
			let mut enabled = false;
			for event in distinct(parent_events) {
				path.push(event.clone());
				let want_events = keep && !probe;
				let verdict = match children.next() {
					Some((verdict, mut offers)) => {
						if want_events {
							next_offers.append(&mut offers);
						}
						verdict
					}
					None => {
						// Probing for a shorter failure, one thread would only replay this child, not
						// reach a panic in its rules or offers, so a panic ahead is not its own. Past
						// `max_depth`, a thread only replayed it too.
						if (past || !probe)
							&& let Some(payload) = panic.take()
						{
							resume_unwind(payload);
						}
						if !probe {
							evaluator.evaluate(&path, want_events, &witnesses.hits, &mut scratch, &mut next_offers)
						} else if evaluator.accepts(&path) {
							Verdict::Accepted(Vec::new())
						} else {
							Verdict::Disabled
						}
					}
				};
				match verdict {
					Verdict::Disabled => stats.refused += 1,
					Verdict::Broken(rule) => {
						enabled = true;
						stats.distinct += 1;
						stats.generated += 1;
						stats.depth = length;
						// Probing, a child extended ahead may break a rule after the first that did.
						pending.get_or_insert_with(|| Outcome::Broken(rule, path.clone()));
					}
					Verdict::Accepted(_) if past => {
						enabled = true;
						stats.generated += 1;
						exceeded.get_or_insert_with(|| path.clone());
					}
					Verdict::Accepted(busy) => {
						enabled = true;
						stats.distinct += 1;
						stats.generated += 1;
						stats.depth = length;
						let mut kept = None;
						if want_events {
							let Ok(parent) = u32::try_from(parent) else {
								panic!("more than 2^32 histories kept to extend");
							};
							next_ends.push(next_offers.len());
							nodes.push(Node {
								parent,
								event: event.clone(),
							});
							kept = Some(nodes.len());
						}
						match kept {
							_ if rules || busy.is_empty() => witnesses.busy(busy, kept, &path),
							// At the depth a history is never quiet, so this is the first witness
							// at the depth, unless a later parent settles as a shorter one.
							None => pending = Some(Outcome::Found(path.clone())),
							Some(kept) => {
								let start = next_ends.len().checked_sub(2).map_or(0, |at| next_ends[at]);
								match evaluator.confirm(&path, &next_offers[start..], &witnesses.hits) {
									Ok(()) => found = Some(kept),
									// Settled as terminal and not a witness, so it is not kept.
									Err(refused) => {
										stats.refused += refused;
										stats.quiet += 1;
										nodes.pop();
										next_ends.pop();
										next_offers.truncate(start);
									}
								}
							}
						}
					}
				}
				path.pop();
				if enabled && (probe || pending.is_some() || found.is_some()) {
					break;
				}
			}
			// The parent's children settled whether it is quiet. Only terminal histories pay a
			// second replay, so nothing else is stored.
			let mut quiet = None;
			if !enabled {
				stats.quiet += 1;
				let (verdict, holding) = match (settled, panic) {
					(Some(verdict), _) => (verdict, Vec::new()),
					(None, Some(payload)) => resume_unwind(payload),
					(None, None) => evaluator.settle_quiet(&path, &witnesses.hits),
				};
				if let Err(rule) = verdict {
					return Outcome::Broken(rule, path);
				}
				quiet = Some(holding);
			}
			if witnesses.settle(parent, quiet, &path) && !rules {
				return Outcome::Found(path);
			}
		}
		if let Some(outcome) = pending {
			return outcome;
		}
		if let Some(events) = exceeded {
			return Outcome::Exceeded(Exceeded {
				bound: Bound::Depth(depth),
				stats,
				levels,
				events,
			});
		}
		levels.push(stats.distinct - before);
		level = level.end..nodes.len() + 1;
		std::mem::swap(&mut current_offers, &mut next_offers);
		std::mem::swap(&mut current_ends, &mut next_ends);
		if level.is_empty() {
			break;
		}
		stats.queue = stats.queue.max(level.len());
	}
	let mut hits = witnesses.finish();
	if !rules && let Some(found) = hits.first_mut().and_then(Option::take) {
		return Outcome::Found(found);
	}
	Outcome::Complete(stats, hits)
}

mod threads;

pub use threads::Threaded;

#[cfg(test)]
mod test;
