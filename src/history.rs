//! Exact bounded history search: every accepted event sequence up to a depth, each replayed
//! by default once from scratch (a terminal one twice), in a breadth-first tree with no
//! state matching.

use std::fmt;

use crate::panic::{blame, context};
use crate::{Coverage, Disabled, Goals, Stats, Uncovered};

/// A model whose state is the events it accepted, checked by replaying each candidate history
/// from scratch, such as production code that cannot be cloned, compared, or hashed.
///
/// Unlike a [`Machine`](crate::Machine), nothing is matched: two histories that observe the same
/// are still two histories, each extended on its own, so the model never needs its own
/// identity. The [depth](history) bounds the whole model, so a search either covers every
/// history up to it or stops at a shortest broken rule or witness. Use a `Machine` instead
/// where states recur, by shared states or cycles, or for transition rules and liveness.
///
/// The search assumes [`events`](History::events) and [`replay`](History::replay) are
/// deterministic. Without [audit](Histories::audit), it replays each history once, and only
/// replays a terminal history again to check its [quiet rule](History::quiet) and ask goals
/// about it as quiet, panicking if that replay is refused.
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
	fn replay(&self, history: &[Self::Event]) -> Result<Self::Observation, Disabled>;

	/// Check the rules every accepted history keeps, naming the first one broken.
	fn invariant(&self, _observation: &Self::Observation) -> Result<(), &'static str> {
		Ok(())
	}

	/// Check a history shorter than the depth that no event extends, naming the rule it breaks,
	/// or `Ok(())` where it may legitimately end there. Like
	/// [`Explore::quiet`](crate::Explore::quiet), it defaults to `"Deadlock"`. Without [audit](Histories::audit), only these terminal
	/// histories are replayed a second time, to check this rule (in a check) and ask goals about
	/// them as quiet.
	///
	/// ```
	/// use klaw::{Disabled, History};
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
	///     fn replay(&self, history: &[()]) -> Result<bool, Disabled> {
	///         Ok(!history.is_empty())
	///     }
	///
	///     fn quiet(&self, open: &bool) -> Result<(), &'static str> {
	///         if self.may_stop_open || !open { Ok(()) } else { Err("StuckOpen") }
	///     }
	/// }
	///
	/// // The default would report a "Deadlock" for [()], which is shorter than the depth.
	/// let Err(klaw::history::Error::Broken(broken)) = klaw::history(Latch { may_stop_open: false }, 3).check() else {
	///     panic!("expected a broken quiet rule");
	/// };
	/// assert_eq!(broken.rule, "StuckOpen");
	/// assert_eq!(broken.events, [()]);
	/// klaw::history(Latch { may_stop_open: true }, 3).check().unwrap();
	/// ```
	fn quiet(&self, _observation: &Self::Observation) -> Result<(), &'static str> {
		Err("Deadlock")
	}
}

/// A search of every history of `model` with at most `depth` events, run by
/// [`check`](Histories::check) or [`find`](Histories::find).
///
/// ```
/// use klaw::{Disabled, History};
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
///     fn replay(&self, history: &[Op]) -> Result<usize, Disabled> {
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
/// let stats = klaw::history(Stack { cap: 2 }, 2).check()?;
/// assert_eq!(stats.distinct, 4);
/// // Pushes never stop, so no history is quiet and the quiet rule never ran.
/// assert_eq!(stats.quiet, 0);
///
/// // A shortest history filling the stack, read against the model's own cap.
/// let full = klaw::history(Stack { cap: 2 }, 2).find(|stack, len, _| *len == stack.cap)?;
/// assert_eq!(full, [Op::Push, Op::Push]);
///
/// // Require a witness while checking the rules.
/// let covered = klaw::history(Stack { cap: 2 }, 2)
///     .cover("full", |stack, len, _| *len == stack.cap)
///     .check()?;
/// assert_eq!(covered.witness("full").unwrap(), &[Op::Push, Op::Push]);
///
/// // Three operations overfill it.
/// let Err(klaw::history::Error::Broken(broken)) = klaw::history(Stack { cap: 2 }, 3).check() else { panic!() };
/// assert_eq!(broken.rule, "WithinCap");
/// assert_eq!(broken.events, [Op::Push, Op::Push, Op::Push]);
///
/// // Two operations never reach three items.
/// let missing = klaw::history(Stack { cap: 2 }, 2).find(|_, len, _| *len == 3);
/// assert_eq!(missing.unwrap_err().stats.distinct, 4);
/// # Ok(())
/// # }
/// ```
pub fn history<H: History>(model: H, depth: usize) -> Histories<H> {
	Histories {
		model,
		audit: false,
		depth,
		goals: (),
	}
}

/// A bounded history search, configured by [`history`].
#[must_use = "a history search runs only when checked"]
pub struct Histories<H, G = ()> {
	goals: G,
	model: H,
	audit: bool,
	depth: usize,
}

/// Use as the goal type in a helper returning [`Histories`] configured with [`Histories::cover`].
pub type HistoryGoals<'a, H> = Goals<dyn Fn(&H, &<H as History>::Observation, bool) -> bool + 'a>;

impl<H: History, G> Histories<H, G> {
	/// Repeat replays and offers, comparing acceptance, offered events, and observable rule or goal
	/// results. Differences invisible to those callbacks cannot be detected.
	///
	/// # Panics
	///
	/// If the repeated evaluations disagree.
	pub fn audit(self) -> Self {
		Self { audit: true, ..self }
	}

	/// Require a shortest accepted history whose observation satisfies the predicate, also told
	/// whether the history is quiet: shorter than the depth with no accepted extension, so its
	/// [quiet rule](History::quiet) is checked. A history at the depth is never quiet, so a goal
	/// requiring quiet is never met by cutting a history off at the depth.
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
	) -> Histories<H, HistoryGoals<'a, H>>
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

	fn run(&self, goals: &HistoryGoals<'_, H>) -> Result<Coverage<Vec<H::Event>>, Error<H::Event>> {
		let named: Vec<_> = goals.named().collect();
		match search(&self.model, self.depth, self.audit, true, &named) {
			Outcome::Complete(stats, hits) => goals.finish(stats, hits).map_err(Error::Uncovered),
			Outcome::Broken(rule, events) => Err(Error::Broken(Broken { rule, events })),
			Outcome::Found(_) => unreachable!("rules are checked"),
		}
	}
}

impl<H: History> Histories<H, HistoryGoals<'_, H>> {
	/// As for plain [`check`](Histories::check), capturing each goal's first shortest path in offer order.
	/// Only a terminal history can witness a goal requiring `quiet`. A broken rule, including
	/// [quiet](History::quiet), takes precedence over any missing goals.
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
	/// The complete search missed named goals.
	Uncovered(Uncovered<Vec<E>>),
}

impl<E> Error<E> {
	/// The broken rule and its history, or `None` if the search missed goals.
	pub fn broken(&self) -> Option<&Broken<E>> {
		match self {
			Self::Broken(broken) => Some(broken),
			Self::Uncovered(_) => None,
		}
	}

	/// Consume the error into its broken rule and history, or `None` if the search missed goals.
	pub fn into_broken(self) -> Option<Broken<E>> {
		match self {
			Self::Broken(broken) => Some(broken),
			Self::Uncovered(_) => None,
		}
	}

	/// The broken rule's name, or `None` if the search missed goals.
	pub fn rule(&self) -> Option<&'static str> {
		self.broken().map(|broken| broken.rule)
	}
}

impl<E: fmt::Debug> fmt::Display for Error<E> {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		match self {
			Self::Broken(e) => e.fmt(f),
			Self::Uncovered(e) => e.fmt(f),
		}
	}
}
impl<E: fmt::Debug> std::error::Error for Error<E> {}

impl<H: History> Histories<H> {
	/// Check every accepted history with at most the depth's events, breadth first, and return
	/// a shortest one breaking a rule: the [invariant](History::invariant), or the
	/// [quiet rule](History::quiet) for a history shorter than the depth that no event extends.
	/// A history at the depth is never extended, so its quiet rule is never checked. A pass
	/// proves the rules only up to the depth.
	///
	/// Of the shortest, a broken invariant comes before a broken quiet rule, then the first in
	/// the order histories are offered. [`Stats::distinct`] counts the histories checked, the
	/// empty one included, [`Stats::quiet`] the terminal ones whose quiet rule was checked, and
	/// [`Stats::queue`] the widest level kept to extend.
	///
	/// # Panics
	///
	/// If the empty history does not replay, since that model has no history to check, if a
	/// terminal history refuses its second replay, or past 2^32 histories kept to extend.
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
	/// holds of, the first offered of those, or [`Unreached`] once every one is checked
	/// without it. `goal` is told whether the history is quiet, as for
	/// [`cover`](Histories::cover), including being asked as not quiet before that is settled.
	/// Once its witness is settled, the histories still before it are settled by replaying one
	/// accepted extension each, and the rest are never replayed. It also receives the model, so
	/// it can ask about any rule, broken or not: rules are not checked, so the search goes on past
	/// a broken invariant or quiet rule, and a quiet witness shows only that a terminal history
	/// is reachable, not that its quiet rule passes.
	/// Unlike [`Checker::find`](crate::Checker::find), a history search has no inconclusive
	/// outcome, so a missing witness is the `Err`.
	///
	/// # Panics
	///
	/// As [`check`](Histories::check).
	pub fn find(self, goal: impl Fn(&H, &H::Observation, bool) -> bool) -> Result<Vec<H::Event>, Unreached> {
		match search(&self.model, self.depth, self.audit, false, &[("find", goal)]) {
			Outcome::Complete(stats, _) => Err(Unreached { stats }),
			Outcome::Found(events) => Ok(events),
			Outcome::Broken(..) => unreachable!("rules are not checked"),
		}
	}
}

/// A rule an accepted history breaks, and a shortest such history.
#[non_exhaustive]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Broken<E> {
	/// The rule's name: the invariant's or the quiet rule's.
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

/// A [`find`](Histories::find) that checked every history up to its depth without reaching
/// its goal.
#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Unreached {
	/// What the search covered, as [`check`](Histories::check) counts it, except that
	/// [`Stats::queue`] leaves out terminal histories settled as they were observed.
	pub stats: Stats,
}

impl fmt::Display for Unreached {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		write!(
			f,
			"no history reaches the goal: checked {} histories, the longest of {} events",
			self.stats.distinct, self.stats.depth
		)
	}
}

impl std::error::Error for Unreached {}

/// How a search ended.
enum Outcome<E> {
	/// Every history up to the depth checked, with each goal's first shortest witness.
	Complete(Stats, Vec<Option<Vec<E>>>),
	Broken(&'static str, Vec<E>),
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
	/// `history` if kept, else at the depth, where it is never quiet.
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

/// Outcome of evaluating one history.
enum Step<E> {
	/// History was refused by `replay`.
	Disabled,
	/// History was accepted and passed the rules; its offered extensions (when requested) were
	/// appended to the caller's buffer, and these goals hold of it if it is not quiet.
	Accepted(Vec<usize>),
	/// History broke an invariant.
	Broken(Outcome<E>),
}

/// Result of evaluating one history once, after its observation is dropped.
#[derive(Debug, PartialEq, Eq)]
enum Verdict {
	Disabled,
	Broken(&'static str),
	Accepted(Vec<usize>),
}

/// Search every history of `model` up to `depth` events breadth first, checking the rules if
/// `rules` and recording each goal's first shortest witness, or else stopping at the first
/// witness of a goal.
///
/// Whether a history is quiet is settled only once its children are replayed, so a goal is
/// asked of each history as not quiet while it is observed, and as quiet only on a terminal
/// history's second replay, then recorded in the order histories are offered as each is
/// settled. A goal is never told a history is quiet that is not.
///
/// `find` settles a history meeting its goal unless quiet as soon as it is observed, by probing
/// for one accepted child or else asking the goal as quiet. Once it has a witness, it settles the
/// histories still before it by probing each for one accepted child, and returns.
fn search<H: History, G: Fn(&H, &H::Observation, bool) -> bool>(
	model: &H,
	depth: usize,
	audit: bool,
	rules: bool,
	goals: &[(&'static str, G)],
) -> Outcome<H::Event> {
	// The goals holding of `observation`, told whether it is quiet. Witnessed goals are skipped
	// unless auditing, so an audit compares every goal on every replay.
	let holding =
		|path: &[H::Event], observation: &H::Observation, quiet: bool, hits: &[Option<Vec<H::Event>>]| -> Vec<usize> {
			(goals.iter().zip(hits).enumerate())
				.filter(|(_, ((name, goal), hit))| {
					(audit || hit.is_none())
						&& blame(
							|| goal(model, observation, quiet),
							|| context(&format!("goal {name:?}"), &path, None),
						)
				})
				.map(|(index, _)| index)
				.collect()
		};
	// The names of goals two evaluations disagree on.
	let differ = |a: &[usize], b: &[usize]| -> Vec<&'static str> {
		(goals.iter().enumerate())
			.filter(|(index, _)| a.contains(index) != b.contains(index))
			.map(|(_, (name, _))| *name)
			.collect()
	};
	// Every replay, naming its history if it panics.
	let replay = |path: &[H::Event]| blame(|| model.replay(path), || context("`replay`", &path, None));
	// Drop each observation before replaying again. An observation can own the
	// production object itself and need not support equality or formatting.
	let evaluate_once = |path: &[H::Event],
	                     want_events: bool,
	                     hits: &[Option<Vec<H::Event>>],
	                     offered: &mut Vec<H::Event>|
	 -> Verdict {
		offered.clear();
		let Ok(observation) = replay(path) else {
			return Verdict::Disabled;
		};
		if rules && let Err(rule) = blame(|| model.invariant(&observation), || context("`invariant`", &path, None)) {
			return Verdict::Broken(rule);
		}
		if want_events {
			blame(
				|| model.events(path, &observation, offered),
				|| context("`events`", &path, None),
			);
		}
		Verdict::Accepted(holding(path, &observation, false, hits))
	};

	let mut scratch = Vec::new();
	let mut audit_scratch = Vec::new();
	let mut eval = |path: &[H::Event],
	                want_events: bool,
	                hits: &[Option<Vec<H::Event>>],
	                offers: &mut Vec<H::Event>|
	 -> Step<H::Event> {
		let verdict = if !audit {
			evaluate_once(path, want_events, hits, &mut scratch)
		} else {
			// Audit: drop the first observation before the second replay runs, and require
			// identical acceptance, verdicts, goal answers, and offered events.
			let first = evaluate_once(path, want_events, hits, &mut audit_scratch);
			let second = evaluate_once(path, want_events, hits, &mut scratch);
			match (&first, &second) {
				(Verdict::Disabled, Verdict::Disabled) => {}
				(Verdict::Disabled, _) | (_, Verdict::Disabled) => {
					assert_eq!(first, second, "replay after {path:?}");
				}
				(Verdict::Broken(_), _) | (_, Verdict::Broken(_)) => {
					assert_eq!(first, second, "replay/invariant after {path:?}");
				}
				(Verdict::Accepted(a), Verdict::Accepted(b)) => {
					let differs = differ(a, b);
					assert!(differs.is_empty(), "replay/goal {differs:?} after {path:?}");
					assert_eq!(audit_scratch, scratch, "events after {path:?}");
				}
			}
			second
		};
		match verdict {
			Verdict::Disabled => Step::Disabled,
			Verdict::Broken(rule) => Step::Broken(Outcome::Broken(rule, path.to_vec())),
			Verdict::Accepted(busy) => {
				offers.append(&mut scratch);
				Step::Accepted(busy)
			}
		}
	};

	// Replay a terminal history again for its quiet rule, where checked, and the goals holding
	// of it as quiet.
	let settle_quiet = |path: &[H::Event], hits: &[Option<Vec<H::Event>>]| -> (Result<(), &'static str>, Vec<usize>) {
		let once = || {
			let observation = replay(path).ok()?;
			let verdict = if rules {
				blame(|| model.quiet(&observation), || context("`quiet`", &path, None))
			} else {
				Ok(())
			};
			Some((verdict, holding(path, &observation, true, hits)))
		};
		let settled = once();
		if audit {
			let first = settled.as_ref().map(|(verdict, quiet)| (*verdict, quiet.clone()));
			let second = once();
			assert_eq!(first.is_some(), second.is_some(), "replay/quiet after {path:?}");
			if let (Some((a, x)), Some((b, y))) = (&first, &second) {
				assert_eq!(a, b, "replay/quiet after {path:?}");
				let differs = differ(x, y);
				assert!(differs.is_empty(), "replay/goal {differs:?} after {path:?}");
			}
		}
		settled.unwrap_or_else(|| {
			panic!("an accepted history no longer replays after {path:?}: replay must be deterministic")
		})
	};

	let replay_accepted = |path: &[H::Event]| -> bool {
		let first = replay(path).is_ok();
		if audit {
			let second = replay(path).is_ok();
			assert_eq!(first, second, "replay after {path:?}");
		}
		first
	};

	// For `find`, settle whether `path`, kept to extend with `offers` and meeting the goal unless
	// it is quiet, is a witness once every history before it is settled: it is unless it is
	// terminal and the goal fails as quiet, where this is the count of its refused children.
	// Settled now, it lets the search probe rather than fully evaluate the histories still to
	// settle before it.
	let confirm = |path: &[H::Event], offers: &[H::Event], hits: &[Option<Vec<H::Event>>]| -> Result<(), usize> {
		let mut child = path.to_vec();
		let mut refused = 0;
		for (position, event) in offers.iter().enumerate() {
			if offers[..position].contains(event) {
				continue;
			}
			child.push(event.clone());
			if replay_accepted(&child) {
				return Ok(());
			}
			refused += 1;
			child.pop();
		}
		if settle_quiet(path, hits).1.is_empty() {
			Err(refused)
		} else {
			Ok(())
		}
	};

	let mut witnesses = Witnesses::new(goals.len());
	let mut path = Vec::new();
	let mut current_offers: Vec<H::Event> = Vec::new();
	let mut current_ends: Vec<usize> = Vec::new();
	let mut stats = Stats {
		distinct: 1,
		generated: 0,
		depth: 0,
		queue: usize::from(depth > 0),
		refused: 0,
		quiet: 0,
	};
	// For `find`, its confirmed witness's index (as in [`Node`]), returned once the histories
	// before it are settled.
	let mut found = None;
	match eval(&path, depth > 0, &witnesses.hits, &mut current_offers) {
		Step::Disabled => panic!("the empty history is disabled: a history model must accept it"),
		Step::Broken(outcome) => return outcome,
		Step::Accepted(busy) => {
			if depth > 0 {
				current_ends.push(current_offers.len());
			}
			if !rules && depth > 0 && !busy.is_empty() {
				match confirm(&path, &current_offers, &witnesses.hits) {
					Ok(()) => found = Some(0),
					// The empty history is terminal and was the only one left to check.
					Err(refused) => {
						stats.refused = refused;
						stats.quiet = 1;
						return Outcome::Complete(stats, vec![None]);
					}
				}
			} else {
				witnesses.busy(busy, (depth > 0).then_some(0), &path);
			}
		}
	}

	let mut nodes: Vec<Node<H::Event>> = Vec::new();
	// The indices of the histories one event shorter than those being built.
	let mut level = 0..1;
	let mut next_offers: Vec<H::Event> = Vec::new();
	let mut next_ends: Vec<usize> = Vec::new();
	for length in 1..=depth {
		// The last level is checked but never extended, so it is not kept.
		let keep = length < depth;
		// A child's broken rule, or for `find` a child at the depth meeting the goal, reported once
		// the level's shorter histories are settled.
		let mut pending = None;
		witnesses.next_level();
		next_offers.clear();
		next_ends.clear();
		for parent in level.clone() {
			path.clear();
			let mut at = parent;
			while at != 0 {
				let node = &nodes[at - 1];
				path.push(node.event.clone());
				at = node.parent as usize;
			}
			path.reverse();
			let slot = parent - level.start;
			let offer_start = if slot == 0 { 0 } else { current_ends[slot - 1] };
			let offer_end = current_ends[slot];
			if found == Some(parent) {
				return Outcome::Found(path);
			}
			let parent_events = &current_offers[offer_start..offer_end];
			// Once a child's outcome is pending or `find` has its witness, the remaining parents'
			// children only matter to settle whether each is terminal, which one accepted child does.
			let probe = pending.is_some() || found.is_some();
			let mut enabled = false;
			for (position, event) in parent_events.iter().enumerate() {
				if parent_events[..position].contains(event) {
					continue;
				}
				path.push(event.clone());
				let want_events = keep && !probe;
				let step = if !probe {
					eval(&path, want_events, &witnesses.hits, &mut next_offers)
				} else if replay_accepted(&path) {
					Step::Accepted(Vec::new())
				} else {
					Step::Disabled
				};
				match step {
					Step::Disabled => stats.refused += 1,
					Step::Broken(broken) => {
						enabled = true;
						stats.distinct += 1;
						stats.generated += 1;
						stats.depth = length;
						pending = Some(broken);
					}
					Step::Accepted(busy) => {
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
								match confirm(&path, &next_offers[start..], &witnesses.hits) {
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
				let (verdict, holding) = settle_quiet(&path, &witnesses.hits);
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

#[cfg(test)]
mod test;
