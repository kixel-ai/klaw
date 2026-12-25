//! A serial preflight. The real search still chooses representatives, counts and traces.
use std::collections::{HashMap, HashSet};

use super::*;
use crate::panic::{blame, context};

/// Run `f`, the model's `what`, naming the events to here, and `event` if stepping, if it panics.
fn guard<T>(what: &str, here: impl FnOnce() -> String, event: Option<&dyn fmt::Debug>, f: impl FnOnce() -> T) -> T {
	blame(f, || context(what, &format_args!("{}", here()), event))
}

type Verdict = Result<(), &'static str>;
type Answers = Vec<(&'static str, bool)>;

#[derive(Debug, PartialEq, Eq)]
struct Behavior {
	invariant: Verdict,
	quiet: Option<Verdict>,
	goals: Answers,
	// Key indices let diagnostics name even keys without Debug.
	successors: HashSet<(usize, Verdict)>,
}

// Machine and canonical keys need not implement Debug. Identify both by reproducing
// paths, keeping just one parent link per concrete state until a diagnostic needs them.
fn path<E: fmt::Debug>(links: &[(usize, E)], mut index: usize) -> String {
	let mut events = Vec::new();
	while index != 0 {
		let (parent, event) = &links[index - 1];
		events.push(event);
		index = *parent;
	}
	events.reverse();
	format!("{events:?}")
}

fn debug_items<T: fmt::Debug>(items: &[T]) -> Vec<String> {
	items.iter().map(|item| format!("{item:?}")).collect()
}

fn step<M: Explore>(state: &M, event: &M::Event, here: impl Fn() -> String) -> Option<(M, Verdict)> {
	let step = || {
		let mut next = state.clone();
		let mut out = Vec::new();
		let enabled = guard("`step`", &here, Some(event), || next.step(event.clone(), &mut out));
		(enabled, next, out)
	};
	let (enabled, next, out) = step();
	let (repeat, other, outputs) = step();
	assert_eq!(enabled, repeat, "step enabledness for {event:?} after {}", here());
	assert!(
		next == other,
		"step for {event:?} after {} produced unequal states {:?} and {:?}",
		here(),
		Wide::probe(&next),
		Wide::probe(&other)
	);
	assert_eq!(
		debug_items(&out),
		debug_items(&outputs),
		"step outputs for {event:?} after {}",
		here()
	);
	if enabled.is_err() {
		assert!(
			next == *state && out.is_empty(),
			"step refused {event:?} after {} but changed the machine or its outputs",
			here()
		);
		return None;
	}
	let transition = |next, out| {
		guard("`transition`", &here, Some(event), || {
			state.transition(event, next, out)
		})
	};
	let verdict = transition(&next, &out);
	assert_eq!(
		verdict,
		transition(&other, &outputs),
		"transition for {event:?} after {}",
		here()
	);
	Some((next, verdict))
}

impl<M: Explore, S, C: Canonical<M>, G> Checker<M, S, C, G> {
	pub(crate) fn validate(&self, rules: bool, goals: impl Fn(&M, bool) -> Answers) {
		let limit = match self.audit {
			Audit::Off => return,
			Audit::Full => None,
			Audit::Limit(n) => Some(n),
		};
		if limit == Some(0) || self.bounds.states == Some(0) {
			return;
		}
		let key = |state: &M| {
			let first = self.canonical.key(state).into_owned();
			let second = self.canonical.key(state);
			assert!(
				first == *second,
				"canonical returned unequal keys {:?} and {:?}",
				Wide::probe(&first),
				Wide::probe(&*second)
			);
			first
		};
		let initial = guard("the canonical key", || "[]".to_owned(), None, || key(&self.init));
		let mut admitted = HashSet::from([0]);
		let mut fingerprints = HashMap::new();
		if !self.exact {
			fingerprints.insert(Wide::probe(&initial), (initial.clone(), 0));
		}
		let mut keys = HashMap::new();
		if C::REDUCED {
			keys.insert(initial, 0);
		}
		let mut representatives = HashMap::<usize, (usize, Behavior)>::new();
		let mut seen = HashSet::from([self.init.clone()]);
		let mut links = Vec::new();
		let mut queue = VecDeque::from([(self.init.clone(), 0, 0, 0)]);
		while let Some((state, index, group, depth)) = queue.pop_front() {
			let here = || path(&links, index);
			let check = || guard("`invariant`", here, None, || state.invariant());
			let invariant = check();
			assert_eq!(invariant, check(), "invariant after {}", here());
			let valid = !rules || invariant.is_ok();
			let mut events = Vec::new();
			let mut again = Vec::new();
			if valid {
				guard("`events`", here, None, || state.events(&mut events));
				guard("`events`", here, None, || state.events(&mut again));
				assert_eq!(debug_items(&events), debug_items(&again), "events after {}", here());
			}
			let mut terminal = true;
			let mut successors = HashSet::new();
			for event in events {
				let Some((next, verdict)) = step(&state, &event, || path(&links, index)) else {
					continue;
				};
				terminal = false;
				if rules && verdict.is_err() && !C::REDUCED {
					continue;
				}
				let target = guard("the canonical key", || path(&links, index), Some(&event), || key(&next));
				let fingerprint = (!self.exact).then(|| Wide::probe(&target));
				if let Some(fingerprint) = fingerprint
					&& let Some((prior, at)) = fingerprints.get(&fingerprint)
				{
					assert!(
						*prior == target,
						"Hash collision {fingerprint:?} for unequal keys after {} and {} + {event:?}",
						path(&links, *at),
						path(&links, index)
					);
				}
				// These bound every concrete state, since one key may cover infinitely many;
				// `max_states` instead counts keys, so it never cuts a class short.
				let past = self.bounds.depth.is_some_and(|d| depth >= d) || limit == Some(seen.len());
				let full = |count| self.bounds.states == Some(count);
				// Only symmetry needs successor keys past the frontier. Identity
				// matching discards excluded machines immediately.
				let id = if C::REDUCED {
					let count = keys.len();
					let id = *keys.entry(target.clone()).or_insert(count);
					successors.insert((id, verdict));
					if rules && verdict.is_err() {
						continue;
					}
					if past || !admitted.contains(&id) && full(admitted.len()) {
						continue;
					}
					admitted.insert(id);
					id
				} else {
					if past || full(seen.len()) {
						continue;
					}
					links.len() + 1
				};
				if seen.insert(next.clone()) {
					links.push((index, event));
					queue.push_back((next, links.len(), id, depth + 1));
					if let Some(fingerprint) = fingerprint {
						fingerprints.entry(fingerprint).or_insert((target, links.len()));
					}
				}
			}
			let here = || path(&links, index);

			let quiet = (valid && terminal).then(|| {
				let quiet = || guard("`quiet`", here, None, || state.quiet());
				let rule = quiet();
				assert_eq!(rule, quiet(), "quiet after {}", here());
				rule
			});
			let answers = if valid {
				let answers = || guard("a goal", here, None, || goals(&state, terminal));
				let first = answers();
				assert_eq!(first, answers(), "goal after {}", here());
				first
			} else {
				Vec::new()
			};
			if !C::REDUCED {
				continue;
			}
			let behavior = Behavior {
				invariant,
				quiet,
				goals: answers,
				successors,
			};
			if let Some((at, first)) = representatives.get(&group) {
				assert_eq!(
					first,
					&behavior,
					"canonical key {group} disagrees after {} and {}",
					path(&links, *at),
					here()
				);
			} else {
				representatives.insert(group, (index, behavior));
			}
		}
	}
}
