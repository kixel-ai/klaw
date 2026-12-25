//! A serial preflight. The real search still chooses representatives, counts and traces.
use std::collections::{HashMap, HashSet};

use super::*;
use crate::panic::{blame, context};

/// Run `f`, the model's `what`, naming the events to here, and `event` if stepping, if it panics.
fn guard<T>(what: &str, here: impl FnOnce() -> String, event: Option<&dyn fmt::Debug>, f: impl FnOnce() -> T) -> T {
	blame(f, || context(what, &format_args!("{}", here()), event))
}

type Verdict = Result<(), &'static str>;
pub(crate) type Answers = Vec<(&'static str, bool)>;

#[derive(Debug, PartialEq, Eq)]
struct Behavior {
	invariant: Verdict,
	quiet: Option<Verdict>,
	goals: Answers,
	// Key indices let diagnostics name even keys without Debug.
	successors: HashSet<(usize, Verdict)>,
}

/// What [`Checker::live`] asks of a model beyond what every search does.
pub(crate) trait Temporal<M: Explore> {
	/// Audit `state`, which keeps the invariant, reached by the events `here` names.
	fn state(&self, state: &M, here: &dyn Fn() -> String);

	/// Audit the step of `state`, reached by the events `here` names, by `event` into `next`,
	/// a different state reached by those `there` names.
	fn step(&mut self, state: &M, event: &M::Event, next: &M, here: &dyn Fn() -> String, there: &dyn Fn() -> String);
}

/// The fairness and properties a liveness search reads.
pub(crate) struct Promises<'p, M: Fair> {
	properties: &'p [Property<'p, M>],
	/// Whether each class is strongly fair, and the step that first said so.
	classes: HashMap<M::Class, (bool, String)>,
}

impl<'p, M: Fair> Promises<'p, M> {
	pub(crate) fn new(properties: &'p [Property<'p, M>]) -> Self {
		Self {
			properties,
			classes: HashMap::new(),
		}
	}
}

impl<M: Fair> Temporal<M> for Promises<'_, M> {
	fn state(&self, state: &M, here: &dyn Fn() -> String) {
		for property in self.properties {
			let what = format!("property {:?}", property.name);
			let mark = || guard(&what, here, None, || property.mark(state));
			assert_eq!(mark(), mark(), "{what} after {}", here());
		}
	}

	fn step(&mut self, state: &M, event: &M::Event, next: &M, here: &dyn Fn() -> String, there: &dyn Fn() -> String) {
		// The search reads nothing of a step into a state breaking the invariant.
		if guard("`invariant`", there, None, || next.invariant()).is_err() {
			return;
		}
		let fairness = || guard("`fairness`", here, Some(event), || state.fairness(event));
		let first = fairness();
		assert_eq!(first, fairness(), "fairness for {event:?} after {}", here());
		if let Some((class, strong)) = first.promise() {
			match self.classes.get(&class) {
				Some((prior, at)) => assert!(
					*prior == strong,
					"fairness promises class {class:?} both weak and strong fairness, by the steps to {at} and {}",
					there()
				),
				None => {
					self.classes.insert(class, (strong, there()));
				}
			}
		}
		for property in self.properties {
			let what = format!("property {:?}", property.name);
			let holds = || guard(&what, here, Some(event), || property.holds(state, next));
			assert_eq!(holds(), holds(), "{what} for {event:?} after {}", here());
		}
	}
}

// Machine and canonical keys need not implement Debug. Identify both by reproducing
// paths, keeping just one parent link per concrete state until a diagnostic needs them.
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
	/// Audit the model if asked, and what `live` says a liveness search reads of it.
	pub(crate) fn validate(
		&self,
		rules: bool,
		goals: impl Fn(&M, bool) -> Answers,
		mut live: Option<&mut dyn Temporal<M>>,
	) {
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
			let here = || path(&links, index, None);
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
				let Some((next, verdict)) = step(&state, &event, || path(&links, index, None)) else {
					continue;
				};
				terminal = false;
				if rules && verdict.is_err() && !C::REDUCED {
					continue;
				}
				let target = guard(
					"the canonical key",
					|| path(&links, index, None),
					Some(&event),
					|| key(&next),
				);
				let fingerprint = (!self.exact).then(|| Wide::probe(&target));
				if let Some(fingerprint) = fingerprint
					&& let Some((prior, at)) = fingerprints.get(&fingerprint)
				{
					assert!(
						*prior == target,
						"Hash collision {fingerprint:?} for unequal keys after {} and {} + {event:?}",
						path(&links, *at, None),
						path(&links, index, None)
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
					if (past || full(seen.len())) && !seen.contains(&next) {
						continue;
					}
					links.len() + 1
				};
				if let Some(live) = &mut live
					&& next != state
				{
					let there = || path(&links, index, Some(&event));
					live.step(&state, &event, &next, &|| path(&links, index, None), &there);
				}
				if seen.insert(next.clone()) {
					links.push((index, event));
					queue.push_back((next, links.len(), id, depth + 1));
					if let Some(fingerprint) = fingerprint {
						fingerprints.entry(fingerprint).or_insert((target, links.len()));
					}
				}
			}
			let here = || path(&links, index, None);

			if valid && let Some(live) = &live {
				live.state(&state, &here);
			}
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
					path(&links, *at, None),
					here()
				);
			} else {
				representatives.insert(group, (index, behavior));
			}
		}
	}
}
