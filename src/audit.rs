//! A serial preflight. The real search still chooses representatives, counts and traces.
use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet, VecDeque};
use std::fmt;

use super::*;
use crate::coverage::Offer;
use crate::hash::Engine;
use crate::liveness::Scope;
use crate::matching::{Matching, Wide};
use crate::panic::{MATCHING, blame, context};
use crate::step::Taken;

/// Run `f`, the model's `what`, naming the events to here, and `event` if stepping, if it panics.
fn guard<T>(what: &str, here: impl FnOnce() -> String, event: Option<&dyn fmt::Debug>, f: impl FnOnce() -> T) -> T {
	blame(f, || context(what, &format_args!("{}", here()), event))
}

type Verdict = Result<(), &'static str>;
type Answers = Vec<(&'static str, bool)>;

/// How many states, and keys, an audit compares each new one with to find equal ones that `Hash`
/// tells apart, which the tables a search or this audit keeps find only if they happen to probe
/// where the other is.
const SAMPLED: usize = 256;

/// The first states or keys an audit meets, each with its hash and the events to it.
struct Sample<T>(Vec<(T, [u64; 2], String)>);

impl<T: Clone + Eq> Sample<T> {
	fn new() -> Self {
		Self(Vec::new())
	}

	/// The events to one kept that equals `new` but not its `hash`.
	fn conflict(&self, new: &T, hash: [u64; 2]) -> Option<&str> {
		let told_apart = |(kept, other, _): &&(T, [u64; 2], String)| *other != hash && kept == new;
		self.0.iter().find(told_apart).map(|(_, _, at)| &**at)
	}

	/// Keep `new` if there is room.
	fn keep(&mut self, new: &T, hash: [u64; 2], here: impl FnOnce() -> String) {
		if self.0.len() < SAMPLED {
			self.0.push((new.clone(), hash, here()));
		}
	}
}

#[derive(Debug, PartialEq, Eq)]
struct Behavior {
	invariant: Verdict,
	quiet: Option<Verdict>,
	goals: Answers,
	/// What each liveness property marks the state.
	marks: Vec<u32>,
	/// How many events the state refuses, which a symmetry keeps but a bisimulation need not, so
	/// zero for a quotient.
	refused: usize,
	/// How many steps are alike, which a bisimulation need not keep either, so one for a quotient.
	// Key indices let diagnostics name even keys without Debug.
	successors: HashMap<(usize, Verdict, Answers, Option<Observed>), usize>,
}

/// What a liveness search reads of a step into another state.
#[derive(Debug, PartialEq, Eq, Hash)]
pub(crate) struct Observed {
	/// The classes it takes, ascending, numbered as first seen, since `Debug` need not tell two apart.
	classes: Vec<(usize, String)>,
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
		let fairness = || -> Vec<(F::Class, bool)> {
			let mut out = Vec::new();
			guard("`fairness`", here, Some(event), || {
				F::promise(state, event, next, &mut out);
			});
			out.into_iter().filter_map(Fairness::promise).collect()
		};
		let first = fairness();
		// Neither their order nor a repeat says anything more.
		assert_eq!(
			HashSet::<_>::from_iter(first.clone()),
			HashSet::from_iter(fairness()),
			"fairness for {event:?} after {}",
			here()
		);
		let number = |(class, strong)| {
			let name = format!("{class:?}");
			let number = self.classes.len();
			let (number, prior, at) = self.classes.entry(class).or_insert_with(|| (number, strong, there()));
			assert!(
				*prior == strong,
				"fairness promises class {name} both weak and strong fairness, by the steps to {at} and {}",
				there()
			);
			(*number, name)
		};
		let mut classes: Vec<_> = first.into_iter().map(number).collect();
		classes.sort_unstable();
		classes.dedup();
		let holds = |property: &Property<'_, M, F>| {
			let what = format!("property {:?}", property.name);
			let holds = || guard(&what, here, Some(event), || property.holds(state, next));
			let first = holds();
			assert_eq!(first, holds(), "{what} for {event:?} after {}", here());
			first
		};
		let holds = self.properties.iter().map(holds).collect();
		Some(Observed { classes, holds })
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

/// Take a step twice, returning the state it reaches, that state's hash, and the rule it breaks,
/// or `None` if refused.
fn step<M: Machine>(
	engine: Engine,
	state: &M,
	event: &M::Event,
	here: impl Fn() -> String,
) -> Option<(M, [u64; 2], Verdict)> {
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
	let (equal, hash, rehash) = guard(MATCHING, &here, Some(event), || {
		(next == other, Wide::probe(engine, &next), Wide::probe(engine, &other))
	});
	assert!(
		equal,
		"step for {event:?} after {} produced unequal states {hash:?} and {rehash:?}",
		here(),
	);
	assert!(
		hash == rehash,
		"step for {event:?} after {} produced equal states of unequal `Hash`",
		here()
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
	Some((next, hash, verdict))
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
			// A build may leave the audit out, as `site/wasm` does to stay small, but never skips one.
			_ if cfg!(klaw_without_audit) => panic!("this build of klaw leaves out the audit"),
			Audit::Full => None,
			Audit::Limit(n) => Some(n),
		};
		if limit == Some(0) || self.bounds.states == Some(0) {
			return;
		}
		let ask =
			|offer: &Offer<'_, M>| -> Answers { goals.iter().map(|(name, holds)| (*name, holds(offer))).collect() };
		let engine = Engine::detect();
		let kind = match (C::REDUCED, C::BISIMILAR) {
			(true, true) => "quotient",
			(true, false) => "canonical",
			(false, _) => "identity",
		};
		let keying = if C::REDUCED {
			format!("the {kind} key")
		} else {
			MATCHING.to_owned()
		};
		// The key of a state and its hash.
		let key = |state: &M| {
			let first = self.canonical.key(state).into_owned();
			let second = self.canonical.key(state);
			let (hash, rehash) = (Wide::probe(engine, &first), Wide::probe(engine, &*second));
			assert!(first == *second, "{kind} returned unequal keys {hash:?} and {rehash:?}");
			assert!(hash == rehash, "{kind} returned equal keys of unequal `Hash`");
			(first, hash)
		};
		let root = || path::<M::Event>(&[], 0, None);
		let (initial, initial_hash) = guard(&keying, root, None, || key(&self.init));
		let mut sampled = Sample::new();
		let init_hash = guard(MATCHING, root, None, || Wide::probe(engine, &self.init));
		sampled.keep(&self.init, init_hash, root);
		let mut sampled_keys = Sample::new();
		let mut admitted = HashSet::from([0]);
		let mut fingerprints = HashMap::new();
		if self.fingerprint {
			fingerprints.insert(initial_hash, (initial.clone(), 0));
		}
		// Each key's number, its hash, and the step that first led to it, whose own state the audit
		// may never keep.
		let mut keys = HashMap::new();
		if C::REDUCED {
			sampled_keys.keep(&initial, initial_hash, root);
			keys.insert(initial, (0, initial_hash, 0, None));
		}
		let mut representatives = HashMap::<usize, (usize, Behavior)>::new();
		// Each state's hash, index, and key's number.
		let mut seen = HashMap::from([(self.init.clone(), (init_hash, 0, 0))]);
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
			let mut refused = 0;
			let mut successors = HashMap::new();
			let state_hash = guard(MATCHING, here, None, || Wide::probe(engine, &state));
			let own = C::REDUCED.then(|| guard(&keying, here, None, || key(&state)));
			for event in events {
				let Some((next, hash, verdict)) = step(engine, &state, &event, || path(&links, index, None)) else {
					refused += usize::from(!C::BISIMILAR);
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
				let (target, target_hash) = guard(&keying, || path(&links, index, None), Some(&event), || key(&next));
				let stutter = guard(MATCHING, || path(&links, index, None), Some(&event), || next == state);
				assert!(
					!stutter || hash == state_hash,
					"step for {event:?} after {} led back to an equal state of unequal `Hash`",
					path(&links, index, None)
				);
				if let Some((own, own_hash)) = &own {
					let same = target == *own;
					assert!(
						!same || target_hash == *own_hash,
						"step for {event:?} after {} led to an equal {kind} key of unequal `Hash`",
						path(&links, index, None)
					);
					assert!(
						!stutter || same,
						"step for {event:?} after {} led back to an equal state of an unequal {kind} key",
						path(&links, index, None)
					);
				}
				let fingerprint = self.fingerprint.then_some(target_hash);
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
				// Even past the frontier, no state may equal one seen but for its hash.
				let known = seen.get(&next).copied();
				let prior = match known {
					Some((prior, at, _)) => (prior != hash).then(|| path(&links, at, None)),
					None => sampled.conflict(&next, hash).map(str::to_owned),
				};
				if let Some(prior) = prior {
					panic!("equal states of unequal `Hash` after {prior} and {}", reached());
				}
				// These bound every concrete state, since one key may cover infinitely many;
				// `max_states` instead counts keys, so it never cuts a class short.
				let past = self.bounds.depth.is_some_and(|d| depth >= d) || limit == Some(seen.len());
				let full = |count| self.bounds.states == Some(count);
				let kept = !rules || verdict.is_ok();
				let (id, within) = if C::REDUCED {
					let count = keys.len();
					let (id, prior) = match keys.entry(target.clone()) {
						Entry::Occupied(entry) => {
							let (id, prior, at, by) = entry.get();
							(*id, (*prior != target_hash).then(|| path(&links, *at, by.as_ref())))
						}
						Entry::Vacant(entry) => {
							let prior = sampled_keys.conflict(&target, target_hash).map(str::to_owned);
							sampled_keys.keep(&target, target_hash, reached);
							entry.insert((count, target_hash, index, Some(event.clone())));
							(count, prior)
						}
					};
					if let Some(prior) = prior {
						panic!(
							"{kind} returned equal keys of unequal `Hash` after {prior} and {}",
							reached()
						);
					}
					if let Some((_, at, prior)) = known {
						assert!(
							id == prior,
							"{kind} returned keys that tell equal states apart after {} and {}",
							path(&links, at, None),
							reached()
						);
					}
					let within = kept && !past && (admitted.contains(&id) || !full(admitted.len()));
					if within {
						admitted.insert(id);
					}
					(id, within)
				} else {
					(links.len() + 1, known.is_some() || !(past || full(seen.len())))
				};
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
					let alike = successors.entry((id, verdict, answers, taken)).or_insert(0);
					*alike = if C::BISIMILAR { 1 } else { *alike + 1 };
				}
				if known.is_some() || !within {
					continue;
				}
				sampled.keep(&next, hash, reached);
				links.push((index, event));
				seen.insert(next.clone(), (hash, links.len(), id));
				queue.push_back((next, links.len(), id, depth + 1));
				if let Some(fingerprint) = fingerprint {
					fingerprints.entry(fingerprint).or_insert((target, links.len()));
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
				refused,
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
