//! A serial preflight. The real search still chooses representatives, counts and traces.
use std::collections::{HashMap, HashSet};

use super::*;
use crate::coverage::Offer;
use crate::liveness::Scope;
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
	/// What each liveness property marks the state.
	marks: Vec<u32>,
	// Key indices let diagnostics name even keys without Debug.
	successors: HashSet<(usize, Verdict, Answers, Option<Observed>)>,
}

/// What a liveness search reads of a step into another state.
#[derive(Debug, PartialEq, Eq, Hash)]
pub(crate) struct Observed {
	/// The class it takes, if fair, numbered as first seen, since `Debug` need not tell two apart.
	class: Option<(usize, String)>,
	/// What each property's step predicate, if it has one, says of it.
	holds: Vec<Option<bool>>,
}

/// What [`Checker::live`] or [`Checker::properties`] asks of a model beyond what every search does.
pub(crate) trait Temporal<M: Machine> {
	/// Audit `state`, which keeps the invariant, reached by the events `here` names, returning
	/// what each property marks it.
	fn state(&self, state: &M, here: &dyn Fn() -> String) -> Vec<u32>;

	/// Audit the step of `state`, reached by the events `here` names, by `event` into `next`,
	/// a different state reached by those `there` names, returning what a search reads of it:
	/// nothing if `next` breaks the invariant.
	fn step(
		&mut self,
		state: &M,
		event: &M::Event,
		next: &M,
		here: &dyn Fn() -> String,
		there: &dyn Fn() -> String,
	) -> Option<Observed>;
}

/// The fairness and properties a liveness search reads.
pub(crate) struct Promises<'p, M: Machine, F: Scope<M>> {
	properties: &'p [Property<'p, M, F>],
	/// Each class's number, whether it is strongly fair, and the step that first said so.
	classes: HashMap<F::Class, (usize, bool, String)>,
}

impl<'p, M: Machine, F: Scope<M>> Promises<'p, M, F> {
	pub(crate) fn new(properties: &'p [Property<'p, M, F>]) -> Self {
		Self {
			properties,
			classes: HashMap::new(),
		}
	}
}

impl<M: Machine, F: Scope<M>> Temporal<M> for Promises<'_, M, F> {
	fn state(&self, state: &M, here: &dyn Fn() -> String) -> Vec<u32> {
		let mark = |property: &Property<'_, M, F>| {
			let what = format!("property {:?}", property.name);
			let mark = || guard(&what, here, None, || property.mark(state));
			let first = mark();
			assert_eq!(first, mark(), "{what} after {}", here());
			first
		};
		self.properties.iter().map(mark).collect()
	}

	fn step(
		&mut self,
		state: &M,
		event: &M::Event,
		next: &M,
		here: &dyn Fn() -> String,
		there: &dyn Fn() -> String,
	) -> Option<Observed> {
		// The search reads nothing of a step into a state breaking the invariant.
		if guard("`invariant`", there, None, || next.invariant()).is_err() {
			return None;
		}
		let fairness = || guard("`fairness`", here, Some(event), || F::promise(state, event));
		let first = fairness();
		assert_eq!(first, fairness(), "fairness for {event:?} after {}", here());
		let class = first.map(|(class, strong)| {
			let name = format!("{class:?}");
			let number = self.classes.len();
			let (number, prior, at) = self.classes.entry(class).or_insert_with(|| (number, strong, there()));
			assert!(
				*prior == strong,
				"fairness promises class {name} both weak and strong fairness, by the steps to {at} and {}",
				there()
			);
			(*number, name)
		});
		let holds = |property: &Property<'_, M, F>| {
			let what = format!("property {:?}", property.name);
			let holds = || guard(&what, here, Some(event), || property.holds(state, next));
			let first = holds();
			assert_eq!(first, holds(), "{what} for {event:?} after {}", here());
			first
		};
		let holds = self.properties.iter().map(holds).collect();
		Some(Observed { class, holds })
	}
}

// Machine and matching keys need not implement Debug. Identify both by reproducing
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

fn step<M: Machine>(state: &M, event: &M::Event, here: impl Fn() -> String) -> Option<(M, Verdict)> {
	let step = || {
		let mut spare = None;
		let mut outputs = Vec::new();
		let broken = guard("`step`", &here, Some(event), || {
			Taken::new(state, event, &mut spare, Some(&mut outputs)).map(|taken| taken.broken)
		});
		broken.map(|broken| (spare.unwrap_or_else(|| state.clone()), broken, outputs))
	};
	let (first, second) = (step(), step());
	assert_eq!(
		first.is_ok(),
		second.is_ok(),
		"step enabledness for {event:?} after {}",
		here()
	);
	let (Ok((next, broken, out)), Ok((other, again, outputs))) = (first, second) else {
		return None;
	};
	assert!(
		next == other,
		"step for {event:?} after {} produced unequal states {:?} and {:?}",
		here(),
		Wide::probe(Engine::detect(), &next),
		Wide::probe(Engine::detect(), &other)
	);
	assert_eq!(broken, again, "step rule for {event:?} after {}", here());
	assert_eq!(out, outputs, "step outputs for {event:?} after {}", here());
	let check = |next: &M| {
		let taken = Taken {
			next: Some(next),
			broken,
		};
		guard("`transition`", &here, Some(event), || taken.check(state, event))
	};
	let verdict = check(&next);
	assert_eq!(verdict, check(&other), "transition for {event:?} after {}", here());
	Some((next, verdict))
}

impl<M: Machine, S, C: Canonical<M>> Checker<'_, M, S, C> {
	/// Audit the model if asked, and what `live` says a liveness search reads of it.
	pub(crate) fn validate<P: Fn(&Offer<'_, M>) -> bool + ?Sized>(
		&self,
		rules: bool,
		goals: &[(&'static str, Box<P>)],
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
		let ask =
			|offer: &Offer<'_, M>| -> Answers { goals.iter().map(|(name, holds)| (*name, holds(offer))).collect() };
		let engine = Engine::detect();
		let kind = if C::REDUCED && C::BISIMILAR {
			"quotient"
		} else {
			"canonical"
		};
		let keying = format!("the {kind} key");
		let key = |state: &M| {
			let first = self.canonical.key(state).into_owned();
			let second = self.canonical.key(state);
			assert!(
				first == *second,
				"{kind} returned unequal keys {:?} and {:?}",
				Wide::probe(engine, &first),
				Wide::probe(engine, &*second)
			);
			first
		};
		let initial = guard(&keying, || "[]".to_owned(), None, || key(&self.init));
		let mut admitted = HashSet::from([0]);
		let mut fingerprints = HashMap::new();
		if self.fingerprint {
			fingerprints.insert(Wide::probe(engine, &initial), (initial.clone(), 0));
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
				// A check asks goals only about a step that keeps the rules, into a state that does.
				let reached = || path(&links, index, Some(&event));
				let sound = || verdict.is_ok() && guard("`invariant`", reached, None, || next.invariant()).is_ok();
				let answers = if !goals.is_empty() && (!rules || sound()) {
					let offer = Offer::step(&state, &event, &next);
					let answers = || guard("a goal", || path(&links, index, None), Some(&event), || ask(&offer));
					let first = answers();
					assert_eq!(
						first,
						answers(),
						"goal for {event:?} after {}",
						path(&links, index, None)
					);
					first
				} else {
					Vec::new()
				};
				let target = guard(&keying, || path(&links, index, None), Some(&event), || key(&next));
				let fingerprint = self.fingerprint.then(|| Wide::probe(engine, &target));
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
				let kept = !rules || verdict.is_ok();
				let (id, within) = if C::REDUCED {
					let count = keys.len();
					let id = *keys.entry(target.clone()).or_insert(count);
					let within = kept && !past && (admitted.contains(&id) || !full(admitted.len()));
					if within {
						admitted.insert(id);
					}
					(id, within)
				} else {
					(links.len() + 1, !(past || full(seen.len())) || seen.contains(&next))
				};
				let stutter = next == state;
				// A key's states are compared by every step they take, even past the frontier,
				// which another of them may be nearer. Identity matching compares none, so it
				// discards excluded machines immediately.
				let taken = match &mut live {
					Some(live) if kept && !stutter && (within || C::REDUCED) => {
						let there = || path(&links, index, Some(&event));
						live.step(&state, &event, &next, &|| path(&links, index, None), &there)
					}
					_ => None,
				};
				// A bisimulation lets one state stutter where another refuses, so long as no rule
				// breaks and no goal holds of it, but not where another steps within the key.
				let idle = stutter && verdict.is_ok() && !answers.iter().any(|(_, holds)| *holds);
				if C::REDUCED && !(C::BISIMILAR && idle) {
					successors.insert((id, verdict, answers, taken));
				}
				if !within {
					continue;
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

			let marks = match &live {
				Some(live) if valid => live.state(&state, &here),
				_ => Vec::new(),
			};
			let quiet = (valid && terminal).then(|| {
				let quiet = || guard("`quiet`", here, None, || state.quiet());
				let rule = quiet();
				assert_eq!(rule, quiet(), "quiet after {}", here());
				rule
			});
			let answers = if valid {
				let answers = || {
					guard("a goal", here, None, || {
						ask(&Offer::State {
							state: &state,
							quiet: terminal,
						})
					})
				};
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
				marks,
				successors,
			};
			if let Some((at, first)) = representatives.get(&group) {
				assert_eq!(
					first,
					&behavior,
					"{kind} key {group} disagrees after {} and {}",
					path(&links, *at, None),
					here()
				);
			} else {
				representatives.insert(group, (index, behavior));
			}
		}
	}
}
