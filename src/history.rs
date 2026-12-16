//! Exact bounded history search: every accepted event sequence up to a depth, each replayed
//! by default once from scratch (a terminal one twice when checked), in a breadth-first tree with no
//! state matching.

use std::fmt;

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
/// deterministic. Without [audit](Histories::audit), it replays each history once, and only replays a history again to check
/// its [quiet rule](History::quiet), panicking if that replay is refused.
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
	/// histories are replayed a second time, to observe them for this rule.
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
///
/// // A shortest history filling the stack, read against the model's own cap.
/// let full = klaw::history(Stack { cap: 2 }, 2).find(|stack, len| *len == stack.cap)?;
/// assert_eq!(full, [Op::Push, Op::Push]);
///
/// // Require a witness while checking the rules.
/// let covered = klaw::history(Stack { cap: 2 }, 2)
///     .cover("full", |stack, len| *len == stack.cap)
///     .check()?;
/// assert_eq!(covered.witness("full").unwrap(), &[Op::Push, Op::Push]);
///
/// // Three operations overfill it.
/// let Err(klaw::history::Error::Broken(broken)) = klaw::history(Stack { cap: 2 }, 3).check() else { panic!() };
/// assert_eq!(broken.rule, "WithinCap");
/// assert_eq!(broken.events, [Op::Push, Op::Push, Op::Push]);
///
/// // Two operations never reach three items.
/// let missing = klaw::history(Stack { cap: 2 }, 2).find(|_, len| *len == 3);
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
pub type HistoryGoals<'a, H> = Goals<dyn Fn(&H, &<H as History>::Observation) -> bool + 'a>;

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

	/// Require a shortest accepted history whose observation satisfies the predicate.
	///
	/// # Panics
	///
	/// Registering the same name twice panics.
	pub fn cover<'a>(
		self,
		name: &'static str,
		pred: impl Fn(&H, &H::Observation) -> bool + 'a,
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

	fn run(
		&self,
		goals: impl Fn(&H::Observation) -> Vec<(&'static str, bool)>,
		observe: impl FnMut(&[H::Event], &H::Observation),
	) -> Result<Stats, Error<H::Event>> {
		match search(
			&self.model,
			self.depth,
			self.audit,
			goals,
			None::<fn(&H, &H::Observation) -> bool>,
			observe,
		) {
			Outcome::Complete(stats) => Ok(stats),
			Outcome::Broken(rule, events) => Err(Error::Broken(Broken { rule, events })),
			Outcome::Found(_) => unreachable!("nothing to find"),
		}
	}
}

impl<H: History> Histories<H, HistoryGoals<'_, H>> {
	/// As for plain [`check`](Histories::check), capturing each goal's first shortest path in offer order.
	/// A terminal history can witness a goal. A broken rule, including [quiet](History::quiet),
	/// takes precedence over any missing goals.
	///
	/// # Panics
	///
	/// As for plain [`check`](Histories::check).
	pub fn check(self) -> Result<Coverage<Vec<H::Event>>, Error<H::Event>> {
		let mut hits = self.goals.hits();
		let stats = self.run(
			|o| self.goals.answers(|p| p(&self.model, o)),
			|path, observation| {
				self.goals
					.observe(&mut hits, |pred| pred(&self.model, observation).then(|| path.to_vec()))
			},
		)?;
		self.goals.finish(stats, hits).map_err(Error::Uncovered)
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
	/// empty one included, and [`Stats::queue`] the widest level kept to extend.
	///
	/// # Panics
	///
	/// If the empty history does not replay, since that model has no history to check, if a
	/// terminal history refuses its second replay, or past 2^32 histories kept to extend.
	pub fn check(self) -> Result<Stats, Error<H::Event>> {
		self.run(|_| Vec::new(), |_, _| {})
	}

	/// A shortest accepted history with at most the depth's events whose observation `goal`
	/// holds of, the first offered of those, or [`Unreached`] once every one is checked
	/// without it. `goal` also receives the model, so it can ask about any rule, broken or not:
	/// rules are not checked, so the search goes on past a broken invariant or quiet rule.
	/// Unlike [`Checker::find`](crate::Checker::find), a history search has no inconclusive
	/// outcome, so a missing witness is the `Err`.
	///
	/// # Panics
	///
	/// As [`check`](Histories::check).
	pub fn find(self, goal: impl Fn(&H, &H::Observation) -> bool) -> Result<Vec<H::Event>, Unreached> {
		match search(
			&self.model,
			self.depth,
			self.audit,
			|_| Vec::new(),
			Some(goal),
			|_, _| {},
		) {
			Outcome::Complete(stats) => Err(Unreached { stats }),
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
	/// What the search covered, as [`check`](Histories::check) counts it.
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
	/// Every history up to the depth checked.
	Complete(Stats),
	Broken(&'static str, Vec<E>),
	Found(Vec<E>),
}

/// An accepted history kept to extend: its parent's index, where the empty history is 0 and
/// the `i`th node is history `i + 1`, and the event extending it.
struct Node<E> {
	parent: u32,
	event: E,
}

/// Outcome of evaluating one non-terminal history.
enum Step<E> {
	/// History was refused by `replay`.
	Disabled,
	/// History was accepted and passed rules/goal checks; its offered extensions (when
	/// requested) were appended to the caller's buffer.
	Accepted,
	/// History ended the search (`Found`) or broke an invariant (`Broken`).
	Stop(Outcome<E>),
}

/// Result of evaluating one non-terminal history once, after its observation is dropped.
#[derive(Debug, PartialEq, Eq)]
enum Verdict {
	Disabled,
	Found,
	Broken(&'static str),
	Accepted(Vec<(&'static str, bool)>),
}

/// Search every history of `model` up to `depth` events breadth first, checking the rules
/// unless there is a `goal`, then for the first history whose observation it holds of.
fn search<H: History>(
	model: &H,
	depth: usize,
	audit: bool,
	goals: impl Fn(&H::Observation) -> Vec<(&'static str, bool)>,
	goal: Option<impl Fn(&H, &H::Observation) -> bool>,
	mut observe: impl FnMut(&[H::Event], &H::Observation),
) -> Outcome<H::Event> {
	// Drop each observation before replaying again. An observation can own the
	// production object itself and need not support equality or formatting.
	let mut evaluate_once =
		|path: &[H::Event], want_events: bool, record: bool, offered: &mut Vec<H::Event>| -> Verdict {
			offered.clear();
			let Ok(observation) = model.replay(path) else {
				return Verdict::Disabled;
			};
			if let Some(goal) = &goal {
				if goal(model, &observation) {
					return Verdict::Found;
				}
				if want_events {
					model.events(path, &observation, offered);
				}
				return Verdict::Accepted(Vec::new());
			}
			if let Err(rule) = model.invariant(&observation) {
				return Verdict::Broken(rule);
			}
			let answers = if audit { goals(&observation) } else { Vec::new() };
			if record {
				observe(path, &observation);
			}
			if want_events {
				model.events(path, &observation, offered);
			}
			Verdict::Accepted(answers)
		};

	let mut scratch = Vec::new();
	let mut audit_scratch = Vec::new();
	let mut eval = |path: &[H::Event], want_events: bool, offers: &mut Vec<H::Event>| -> Step<H::Event> {
		let verdict = if !audit {
			evaluate_once(path, want_events, true, &mut scratch)
		} else {
			// Audit: drop the first observation before the second replay runs, and require
			// identical acceptance, verdicts, coverage answers, and offered events.
			let first = evaluate_once(path, want_events, false, &mut audit_scratch);
			let second = evaluate_once(path, want_events, true, &mut scratch);
			match (&first, &second) {
				(Verdict::Disabled, Verdict::Disabled) | (Verdict::Found, Verdict::Found) => {}
				(Verdict::Disabled, _) | (_, Verdict::Disabled) => {
					assert_eq!(first, second, "replay after {path:?}");
				}
				(Verdict::Found, _) | (_, Verdict::Found) => {
					assert_eq!(first, second, "replay/find after {path:?}");
				}
				(Verdict::Broken(a), Verdict::Broken(b)) => {
					assert_eq!(a, b, "replay/invariant after {path:?}");
				}
				(Verdict::Broken(_), _) | (_, Verdict::Broken(_)) => {
					assert_eq!(first, second, "replay/invariant after {path:?}");
				}
				(Verdict::Accepted(a), Verdict::Accepted(b)) => {
					assert_eq!(a, b, "replay/cover after {path:?}");
					assert_eq!(audit_scratch, scratch, "events after {path:?}");
				}
			}
			second
		};
		match verdict {
			Verdict::Disabled => Step::Disabled,
			Verdict::Found => Step::Stop(Outcome::Found(path.to_vec())),
			Verdict::Broken(rule) => Step::Stop(Outcome::Broken(rule, path.to_vec())),
			Verdict::Accepted(_) => {
				offers.append(&mut scratch);
				Step::Accepted
			}
		}
	};

	let check_quiet = |path: &[H::Event]| -> Result<(), &'static str> {
		if !audit {
			let Ok(observation) = model.replay(path) else {
				panic!("an accepted history no longer replays: replay must be deterministic");
			};
			return model.quiet(&observation);
		}
		let first = match model.replay(path) {
			Ok(observation) => {
				let verdict = model.quiet(&observation);
				drop(observation);
				Ok(verdict)
			}
			Err(Disabled) => Err(Disabled),
		};
		let second = model.replay(path);
		assert_eq!(first.is_ok(), second.is_ok(), "replay/quiet after {path:?}");
		let Ok(observation) = second else {
			panic!("an accepted history no longer replays: replay must be deterministic");
		};
		let verdict = model.quiet(&observation);
		assert_eq!(first, Ok(verdict), "replay/quiet after {path:?}");
		verdict
	};

	let replay_accepted = |path: &[H::Event]| -> bool {
		let first = model.replay(path).is_ok();
		if audit {
			let second = model.replay(path).is_ok();
			assert_eq!(first, second, "replay after {path:?}");
		}
		first
	};

	let mut path = Vec::new();
	let mut current_offers: Vec<H::Event> = Vec::new();
	let mut current_ends: Vec<usize> = Vec::new();
	match eval(&path, depth > 0, &mut current_offers) {
		Step::Disabled => panic!("the empty history is disabled: a history model must accept it"),
		Step::Stop(outcome) => return outcome,
		Step::Accepted => {
			if depth > 0 {
				current_ends.push(current_offers.len());
			}
		}
	}

	let mut stats = Stats {
		distinct: 1,
		generated: 0,
		depth: 0,
		queue: usize::from(depth > 0),
		refused: 0,
	};
	let mut nodes: Vec<Node<H::Event>> = Vec::new();
	// The indices of the histories one event shorter than those being built.
	let mut level = 0..1;
	let mut next_offers: Vec<H::Event> = Vec::new();
	let mut next_ends: Vec<usize> = Vec::new();
	for length in 1..=depth {
		// The last level is checked but never extended, so it is not kept.
		let keep = length < depth;
		// A child's broken rule, reported once the level's shorter quiet rules are checked.
		let mut pending = None;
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
			let parent_events = &current_offers[offer_start..offer_end];
			let mut enabled = false;
			for (position, event) in parent_events.iter().enumerate() {
				if parent_events[..position].contains(event) {
					continue;
				}
				path.push(event.clone());
				let want_events = keep && pending.is_none();
				let step = if pending.is_none() {
					eval(&path, want_events, &mut next_offers)
				} else if replay_accepted(&path) {
					// With a child's rule already broken, later parents' children only matter to
					// settle whether those parents are terminal (for a shorter quiet violation).
					Step::Accepted
				} else {
					Step::Disabled
				};
				match step {
					Step::Disabled => stats.refused += 1,
					Step::Stop(Outcome::Found(found)) => return Outcome::Found(found),
					Step::Stop(broken) => {
						enabled = true;
						stats.distinct += 1;
						stats.generated += 1;
						stats.depth = length;
						pending = Some(broken);
					}
					Step::Accepted => {
						enabled = true;
						stats.distinct += 1;
						stats.generated += 1;
						stats.depth = length;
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
				// With a rule broken, a parent's other children only matter to its quietness,
				// which one accepted child settles.
				if enabled && pending.is_some() {
					break;
				}
			}
			if !enabled && goal.is_none() {
				// Only terminal histories pay this second replay, so nothing else is stored.
				if let Err(rule) = check_quiet(&path) {
					return Outcome::Broken(rule, path);
				}
			}
		}
		if let Some(broken) = pending {
			return broken;
		}
		level = level.end..nodes.len() + 1;
		std::mem::swap(&mut current_offers, &mut next_offers);
		std::mem::swap(&mut current_ends, &mut next_ends);
		if level.is_empty() {
			break;
		}
		stats.queue = stats.queue.max(level.len());
	}
	Outcome::Complete(stats)
}

#[cfg(test)]
mod test;
