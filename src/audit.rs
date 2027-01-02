//! A serial preflight. The real search still chooses representatives, counts and traces.

use std::borrow::Cow;
use std::cell::Cell;
use std::collections::{HashMap, VecDeque};
use std::fmt;

use super::*;
use crate::coverage::Offer;
use crate::hash::{Engine, Fingerprint};
use crate::panic::{MATCHING, blame, context};

mod agreement;
mod behavior;
mod determinism;
pub(super) mod policy;
mod reduction;
pub(crate) mod sample;

use agreement::Agreement;
use behavior::{Behavior, Example, Names, Observed, Successor};
use determinism::Checks;
pub(crate) use determinism::{Promises, Temporal};
use reduction::Reduction;
use sample::Sample;

type Verdict = Result<(), &'static str>;
/// One answer per goal, in registration order, or empty when no goal was asked.
type Answers = Vec<bool>;

thread_local! {
	static RUNNING: Cell<bool> = const { Cell::new(false) };
}

pub(crate) fn is_running() -> bool {
	RUNNING.with(Cell::get)
}

struct Running(bool);

impl Running {
	fn new() -> Self {
		Self(RUNNING.with(|running| running.replace(true)))
	}
}

impl Drop for Running {
	fn drop(&mut self) {
		RUNNING.with(|running| running.set(self.0));
	}
}

/// Run `f`, the model's `what`, naming the events to here, and `event` if stepping, if it panics.
fn guard<T>(
	what: impl fmt::Display,
	here: impl FnOnce() -> String,
	event: Option<&dyn fmt::Debug>,
	f: impl FnOnce() -> T,
) -> T {
	blame(f, || context(what, &format_args!("{}", here()), event))
}

fn path<E: fmt::Debug>(links: &[(usize, E)], mut index: usize, last: Option<&E>) -> String {
	let mut events = Vec::from_iter(last);
	while index != 0 {
		let (parent, event) = &links[index - 1];
		events.push(event);
		index = *parent;
	}
	events.reverse();
	format!("{events:?}")
}

/// The source and event of a step whose target may never enter the queue.
struct Edge<'a, E> {
	links: &'a [(usize, E)],
	index: usize,
	event: &'a E,
}

impl<E: fmt::Debug> Edge<'_, E> {
	fn here(&self) -> String {
		path(self.links, self.index, None)
	}

	fn reached(&self) -> String {
		path(self.links, self.index, Some(self.event))
	}
}

/// Finish the representative traversal before comparing merges, and those before
/// checking their children. A child also reached directly must get a full merge check.
enum Reach<E> {
	Expand,
	Merge,
	/// The matching edge out of the merge's representative, for diagnostics.
	Child {
		source: usize,
		event: E,
		target: usize,
	},
}

struct Visit<M: Machine> {
	state: M,
	index: usize,
	group: usize,
	depth: usize,
	reach: Reach<M::Event>,
}

impl<'a, M: Machine, S, C: matching::Reduced, A: CanAudit, G, P> Checker<'a, M, S, C, A, G, P> {
	/// Audit merges across a finite reduced graph, even when concrete histories grow without bound.
	///
	/// Before the search, one thread expands the first state of each key in breadth-first order
	/// within [`max_states`](Checker::max_states) and [`max_depth`](Checker::max_depth). A step
	/// from such a representative can merge into an admitted key even one step past the depth
	/// bound. For each new concrete merge target, the audit compares its rules, goals, property
	/// predicates and outgoing steps with the representative's, including fairness under
	/// [`live`](Checker::live). [`canonical`](Checker::canonical) preserves step and refusal
	/// counts up to renaming. [`quotient`](Checker::quotient) compares sets of steps instead.
	///
	/// The audit compares up to two steps from each merge. It repeats the same comparison
	/// at each matching child, including its outgoing steps. The second step compares
	/// edge observations and target keys without expanding the grandchildren for this merge.
	/// A transition past a bound can still be observed, including any key and step goals.
	/// The extra comparison follows only children within the depth bound whose keys the
	/// representative traversal admitted. Lookahead never admits a key or changes the report.
	///
	/// A pass means the observations made agreed. It says nothing about a continuation cut
	/// short by a bound, differences hidden by `Eq`, or later divergence. A parallel search
	/// can choose different representatives. Keep history in `Eq` and project it away in the
	/// key so the audit can tell histories apart. Also run [`audit`](Checker::audit) on a
	/// small finite instance.
	///
	/// ```compile_fail,E0599
	/// fn exact<M: klaw::Machine>(init: M) {
	///     let _ = klaw::checker(init).audit_merges();
	/// }
	/// ```
	///
	/// # Panics
	///
	/// As [`audit`](Checker::audit) does on the states examined, including its repeated
	/// calls to check determinism and its `Eq`, `Hash` and key checks.
	pub fn audit_merges(self) -> Checker<'a, M, S, C, Audited, G, P> {
		self.audited(Audit::Merges)
	}
}

impl<M: Machine, S, C: Canonical<M>, A: AuditReady, G, P> Checker<'_, M, S, C, A, G, P> {
	/// Audit the model if asked, and what `live` says a liveness search reads of it.
	pub(crate) fn validate<Q: Fn(&Offer<'_, M>) -> bool + ?Sized>(
		&self,
		rules: bool,
		goals: &[(Cow<'static, str>, Box<Q>)],
		has_step_goals: bool,
		mut live: Option<&mut dyn Temporal<M>>,
	) {
		let (limit, merges) = match self.audit {
			Audit::Off => return,
			Audit::Full => (None, false),
			Audit::Limit(n) => (Some(n), false),
			Audit::Merges => (None, true),
		};
		if self.bounds.states == Some(0) {
			return;
		}
		let checks = Checks {
			rules,
			goals,
			has_step_goals,
		};
		let _running = Running::new();
		let engine = Engine::detect();
		let (mut agreement, initial) = Agreement::new(&self.canonical, engine, &self.init);
		let mut reduction = C::REDUCED.then(|| Reduction::new(initial, agreement.kind, C::BISIMILAR, merges));
		let mut links = Vec::new();
		// Only the representative queue admits keys. Each entry in the second queue
		// can add at most one more generation, even on an infinite concrete graph.
		let mut comparisons = VecDeque::new();
		let mut queue = VecDeque::from([Visit {
			state: self.init.clone(),
			index: 0,
			group: 0,
			depth: 0,
			reach: Reach::Expand,
		}]);
		while let Some(visit) = queue.pop_front().or_else(|| comparisons.pop_front()) {
			let state = &visit.state;
			let index = visit.index;
			let here = || path(&links, index, None);
			let (mut behavior, events) = checks.begin(state, &here);
			let source = agreement.source(state, &here);
			for event in events {
				let edge = Edge {
					links: &links,
					index,
					event: &event,
				};
				let Some((next, hash, verdict)) = determinism::step(engine, state, &event, || edge.here()) else {
					behavior.refused += usize::from(!C::BISIMILAR);
					continue;
				};
				behavior.enabled.get_or_insert_with(|| event.clone());
				let kept = !rules || verdict.is_ok();
				if !kept && !C::REDUCED {
					continue;
				}
				// Full and limited audits bound concrete depth even within a single key.
				let past = self.bounds.deepest(visit.depth).is_some() || limit == Some(agreement.len());
				// A rule-breaking target is never keyed by search. Keep its successor in a
				// reduced behavior comparison under the source key without invoking user key code.
				if !kept && C::REDUCED {
					let answers = checks.step_goals(state, &edge, &next, verdict, false);
					if let Some(reduction) = &reduction {
						agreement.broken(&source, &edge, &next, hash);
						let step = Successor {
							key: visit.group,
							verdict,
							goals: answers,
							observed: None,
						};
						reduction.record(&mut behavior, &event, false, step, None);
					}
					continue;
				}
				let target = agreement.target(&source, &edge, &next, hash);
				let (group, reach) = if let Some(reduction) = &mut reduction {
					let group = reduction.number(&target, &edge);
					let reach = reduction.admit(group, &visit.reach, past, self.bounds);
					(group, reach)
				} else {
					let within = target.known.is_some() || (!past && self.bounds.full(agreement.len()).is_none());
					(links.len() + 1, within.then_some(Reach::Expand))
				};
				let within = reach.is_some();
				let answers = checks.step_goals(state, &edge, &next, verdict, !rules || C::REDUCED || within);
				// A reduced key's states are compared by every step they take, even
				// past the frontier, which another of them may be nearer.
				let observed = match &mut live {
					Some(live) if kept && !target.stutter && (within || C::REDUCED) => {
						live.step(state, &event, &next, &|| edge.here(), &|| edge.reached())
					}
					_ => None,
				};
				let mut reach = reach;
				if let Some(reduction) = &reduction {
					let step = Successor {
						key: group,
						verdict,
						goals: answers,
						observed,
					};
					if matches!(visit.reach, Reach::Merge) && !past && target.known.is_none() {
						reach = reduction.child(visit.group, &step);
					}
					let index = target
						.known
						.map(|seen| seen.index)
						.or_else(|| reach.as_ref().map(|_| links.len() + 1));
					reduction.record(&mut behavior, &event, target.stutter, step, index);
				}
				let Some(reach) = reach else { continue };
				if target.known.is_some() {
					continue;
				}
				let next_index = links.len() + 1;
				agreement.remember(
					&next,
					hash,
					target.key,
					next_index,
					group,
					|| edge.here(),
					Some(edge.event),
				);
				links.push((index, event));
				let pending = if matches!(reach, Reach::Expand) {
					&mut queue
				} else {
					&mut comparisons
				};
				pending.push_back(Visit {
					state: next,
					index: next_index,
					group,
					depth: visit.depth + 1,
					reach,
				});
			}
			checks.finish(state, &|| path(&links, index, None), &mut behavior, live.as_deref());
			if let Some(reduction) = &mut reduction
				&& let Some((at, behavior)) = reduction.compare(&visit, behavior)
			{
				let witness = match visit.reach {
					Reach::Child { target, .. } if target != at => Some(self.replay_behavior(
						target,
						visit.group,
						&links,
						engine,
						&checks,
						&agreement,
						reduction,
						&mut live,
					)),
					_ => None,
				};
				reduction.disagree(&visit, &links, at, witness.as_ref(), &behavior, live.as_deref(), goals);
			}
		}
	}

	/// Reconstruct a concrete merge node's behavior on the cold disagreement path so
	/// two-step explanations name its actual witness events without retaining every merge.
	#[expect(clippy::too_many_arguments, reason = "cold witness replay on audit failure")]
	#[cold]
	fn replay_behavior<Q: Fn(&Offer<'_, M>) -> bool + ?Sized>(
		&self,
		index: usize,
		group: usize,
		links: &[(usize, M::Event)],
		engine: Engine,
		checks: &Checks<'_, Q>,
		agreement: &Agreement<'_, M, C>,
		reduction: &Reduction<C::Key, M::Event>,
		live: &mut Option<&mut dyn Temporal<M>>,
	) -> Behavior<M::Event> {
		let mut trail = Vec::new();
		let mut cursor = index;
		while cursor != 0 {
			let (parent, event) = &links[cursor - 1];
			trail.push((*parent, event));
			cursor = *parent;
		}
		let mut state = guard(MATCHING, || "[]".to_owned(), None, || self.init.clone());
		let mut spare = None;
		for (parent, event) in trail.into_iter().rev() {
			guard(
				"`step`",
				|| path(links, parent, None),
				Some(event),
				|| {
					crate::step::advance(&mut state, event, &mut spare, None).expect("an audited step replays");
				},
			);
		}
		let here = || path(links, index, None);
		let (mut behavior, events) = checks.begin(&state, &here);
		let source = agreement.source(&state, &here);
		for event in events {
			let edge = Edge {
				links,
				index,
				event: &event,
			};
			let Some((next, hash, verdict)) = determinism::step(engine, &state, &event, || edge.here()) else {
				behavior.refused += usize::from(!C::BISIMILAR);
				continue;
			};
			behavior.enabled.get_or_insert_with(|| event.clone());
			let kept = !checks.rules || verdict.is_ok();
			if !kept {
				let answers = checks.step_goals(&state, &edge, &next, verdict, false);
				let step = Successor {
					key: group,
					verdict,
					goals: answers,
					observed: None,
				};
				reduction.record(&mut behavior, &event, false, step, None);
				continue;
			}
			let target = agreement.target(&source, &edge, &next, hash);
			let target_group = guard(
				format_args!("the {} key", agreement.kind),
				|| edge.here(),
				Some(edge.event),
				|| reduction.known_key(&target.key.value),
			);
			let answers = checks.step_goals(&state, &edge, &next, verdict, true);
			let observed = match live {
				Some(live) if !target.stutter => live.step(&state, &event, &next, &|| edge.here(), &|| edge.reached()),
				_ => None,
			};
			let step = Successor {
				key: target_group,
				verdict,
				goals: answers,
				observed,
			};
			reduction.record(&mut behavior, &event, target.stutter, step, None);
		}
		checks.finish(&state, &here, &mut behavior, live.as_deref());
		behavior
	}
}

#[cfg(test)]
mod test;
