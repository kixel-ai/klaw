//! A serial preflight. The real search still chooses representatives, counts and traces.

use std::borrow::Cow;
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
fn guard<T>(
	what: impl fmt::Display,
	here: impl FnOnce() -> String,
	event: Option<&dyn fmt::Debug>,
	f: impl FnOnce() -> T,
) -> T {
	blame(f, || context(what, &format_args!("{}", here()), event))
}

/// Panic, naming `what` the model was asked twice, unless it answered alike.
fn same<T: PartialEq + fmt::Debug>(first: &T, again: &T, what: impl FnOnce() -> String) {
	assert!(
		first == again,
		"{} is not deterministic: {first:?}, then {again:?}",
		what()
	);
}

type Verdict = Result<(), &'static str>;
/// One answer per goal, in registration order, or empty when no goal was asked.
type Answers = Vec<bool>;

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

/// What an audit compares of the states sharing a key.
struct Behavior<E> {
	invariant: Verdict,
	/// Whether the state may stop, or `None` where an event is enabled or a broken invariant left
	/// that unasked.
	quiet: Option<Verdict>,
	/// The first event enabled, which only an explanation reads.
	enabled: Option<E>,
	goals: Answers,
	/// What each liveness property marks the state.
	marks: Vec<u32>,
	/// How many events the state refuses, which a symmetry keeps but a bisimulation need not, so
	/// zero for a quotient.
	refused: usize,
	/// How many steps are alike, which a bisimulation need not keep either, so one for a quotient,
	/// and the first event taking one, which only an explanation reads.
	successors: HashMap<Successor, (usize, E)>,
}

/// What an audit compares of a step.
#[derive(PartialEq, Eq, Hash, PartialOrd, Ord)]
struct Successor {
	/// The number of the key it leads to, which an explanation can name without `Debug`.
	key: usize,
	verdict: Verdict,
	/// None where the step breaks a rule or leads to a broken invariant, so that no goal is asked.
	goals: Answers,
	observed: Option<Observed>,
}

/// What a liveness search reads of a step into another state.
#[derive(PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) struct Observed {
	/// The classes it takes, ascending, numbered as first seen, since `Debug` need not tell two
	/// apart, each with whether it is strongly fair and its name.
	classes: Vec<(usize, bool, String)>,
	/// What each property's step predicate, if it has one, says of it.
	holds: Vec<Option<bool>>,
}

/// A class's promise, as `Weak(..)` or `Strong(..)`.
fn promise<C>(class: C, strong: bool) -> Fairness<C> {
	if strong {
		Fairness::Strong(class)
	} else {
		Fairness::Weak(class)
	}
}

impl<E> PartialEq for Behavior<E> {
	fn eq(&self, other: &Self) -> bool {
		let count = |behavior: &Self, step| behavior.successors.get(step).map(|(count, _)| *count);
		self.invariant == other.invariant
			&& self.quiet == other.quiet
			&& self.goals == other.goals
			&& self.marks == other.marks
			&& self.refused == other.refused
			&& self.successors.len() == other.successors.len()
			&& (self.successors.iter()).all(|(step, (alike, _))| count(other, step) == Some(*alike))
	}
}

/// How to name what two [`Behavior`]s compare.
struct Names<'n> {
	/// The events to each state compared.
	at: [&'n str; 2],
	/// Each property's.
	properties: Vec<&'n str>,
	/// The goals' names.
	goals: Vec<&'n str>,
	/// Whether to say how many steps are alike, or only whether any is.
	counts: bool,
	/// The events first leading to the key of a number.
	key: &'n dyn Fn(usize) -> String,
}

impl Names<'_> {
	/// The first way that two unequal behaviors differ: what the states themselves answer, before
	/// what their steps do.
	fn explain<E: fmt::Debug>(&self, first: &Behavior<E>, second: &Behavior<E>) -> String {
		let both = [first, second];
		if first.invariant != second.invariant {
			return format!("invariant: {:?} vs {:?}", first.invariant, second.invariant);
		}
		if first.quiet != second.quiet {
			if let (Some(first), Some(second)) = (&first.quiet, &second.quiet) {
				return format!("quiet: {first:?} vs {second:?}");
			}
			let [first, second] = both.map(|behavior| match &behavior.enabled {
				Some(event) => format!("{event:?} is enabled"),
				None => "no event is enabled".to_owned(),
			});
			return format!("quiet: {first} vs {second}");
		}
		if first.goals != second.goals {
			let answers = self.goals.iter().zip(first.goals.iter().zip(&second.goals));
			return differing(answers, |(name, (a, b))| {
				(a != b).then(|| format!("goal {name:?}: {a} vs {b}"))
			});
		}
		if first.marks != second.marks {
			let marks = self.properties.iter().zip(first.marks.iter().zip(&second.marks));
			return differing(marks, |(name, (a, b))| {
				(a != b).then(|| format!("property {name:?}: its state predicates disagree"))
			});
		}
		if first.refused != second.refused {
			return format!("refused events: {} vs {}", first.refused, second.refused);
		}
		// The least step that each state takes more often than the other.
		let more = [(first, second), (second, first)].map(|(behavior, other)| {
			let alike = |step| other.successors.get(step).map_or(0, |(count, _)| *count);
			(behavior.successors.iter())
				.filter(|(step, (count, _))| *count > alike(step))
				.min_by_key(|(step, _)| *step)
		});
		let told = |numbered| more.map(|step| step.map(|(step, _)| self.step(step, numbered)));
		let details = match told(false) {
			// Classes that `Debug` alike.
			[Some(a), Some(b)] if a == b => told(true),
			details => details,
		};
		let steps = more.into_iter().flatten().zip(details.into_iter().flatten());
		let steps = steps.map(|((step, (_, event)), details)| {
			let [a, b] = both.map(|behavior| match behavior.successors.get(step) {
				Some((count, _)) if self.counts => count.to_string(),
				Some(_) => "some".to_owned(),
				None => "none".to_owned(),
			});
			let [here, there] = self.at;
			format!("steps like {event:?} {details}: {a} after {here} vs {b} after {there}")
		});
		steps.collect::<Vec<_>>().join("; ")
	}

	/// All that an audit compares of `step`, its classes numbered if `numbered`.
	fn step(&self, step: &Successor, numbered: bool) -> String {
		let Successor {
			key,
			verdict,
			goals,
			observed,
		} = step;
		let mut out = format!("into key {key} (first reached after {})", (self.key)(*key));
		match verdict {
			Ok(()) => out += ", breaking no rule",
			Err(rule) => out += &format!(", breaking {rule:?}"),
		}
		if !self.goals.is_empty() && goals.is_empty() {
			out += ", too broken to ask a goal";
		}
		for (name, holds) in self.goals.iter().zip(goals) {
			out += &format!(", goal {name:?} {holds}");
		}
		match observed {
			Some(Observed { classes, holds }) => {
				let classes = classes.iter().map(|(number, strong, name)| {
					let strength = if *strong { "Strong" } else { "Weak" };
					let number = if numbered { format!(" #{number}") } else { String::new() };
					format!("{strength}({name}){number}")
				});
				out += &format!(", fairness [{}]", classes.collect::<Vec<_>>().join(", "));
				for (name, holds) in self.properties.iter().zip(holds) {
					if let Some(holds) = holds {
						out += &format!(", property {name:?} {holds}");
					}
				}
			}
			None if !self.properties.is_empty() => out += ", which no property reads",
			None => {}
		}
		out
	}
}

/// What `explain` says of each of `items` that differ.
fn differing<T>(items: impl Iterator<Item = T>, explain: impl Fn(T) -> Option<String>) -> String {
	items.filter_map(explain).collect::<Vec<_>>().join(", ")
}

/// What [`Checker::live`] or [`Checker::properties`] asks of a model beyond what every search does.
pub(crate) trait Temporal<M: Machine> {
	/// Each property's name, in the order it is marked and judged.
	fn names(&self) -> Vec<&str>;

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
	fn names(&self) -> Vec<&str> {
		self.properties.iter().map(|property| property.name.as_ref()).collect()
	}

	fn state(&self, state: &M, here: &dyn Fn() -> String) -> Vec<u32> {
		let mark = |property: &Property<'_, M, F>| {
			let name = &property.name;
			let mark = || guard(format_args!("property {name:?}"), here, None, || property.mark(state));
			let (first, again) = (mark(), mark());
			// What it marks is klaw's own encoding of what its predicates say.
			assert!(
				first == again,
				"property {name:?} after {} is not deterministic: its predicates answer differently when asked again",
				here()
			);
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
		let (first, again) = (fairness(), fairness());
		// Neither their order nor a repeat says anything more.
		if HashSet::<_>::from_iter(&first) != HashSet::from_iter(&again) {
			let [first, again] = [first, again]
				.map(|promises| Vec::from_iter(promises.into_iter().map(|(class, strong)| promise(class, strong))));
			panic!(
				"fairness for {event:?} after {} is not deterministic: {first:?}, then {again:?}",
				here()
			);
		}
		let number = |(class, strong)| {
			let name = format!("{class:?}");
			let number = self.classes.len();
			let (number, prior, at) = self.classes.entry(class).or_insert_with(|| (number, strong, there()));
			assert!(
				*prior == strong,
				"fairness promises class {name} both weak and strong fairness, by the steps to {at} and {}",
				there()
			);
			(*number, strong, name)
		};
		let mut classes: Vec<_> = first.into_iter().map(number).collect();
		classes.sort_unstable();
		classes.dedup();
		let holds = |property: &Property<'_, M, F>| {
			let name = &property.name;
			let holds = || {
				guard(format_args!("property {name:?}"), here, Some(event), || {
					property.holds(state, next)
				})
			};
			let first = holds();
			same(&first, &holds(), || {
				format!("property {name:?} for {event:?} after {}", here())
			});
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

/// What the model listed, each item formatted by `Debug`, since it need not be `Eq`.
#[derive(PartialEq, Eq)]
struct Items(Vec<String>);

impl Items {
	fn new<T: fmt::Debug>(items: &[T]) -> Self {
		Self(items.iter().map(|item| format!("{item:?}")).collect())
	}
}

impl fmt::Debug for Items {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		write!(f, "[{}]", self.0.join(", "))
	}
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
	let told = |step: &Result<_, _>| if step.is_ok() { "accepted" } else { "refused" };
	assert!(
		first.is_ok() == second.is_ok(),
		"step enabledness for {event:?} after {} is not deterministic: {}, then {}",
		here(),
		told(&first),
		told(&second)
	);
	let (Ok((next, broken, outputs)), Ok((other, again, others))) = (first, second) else {
		return None;
	};
	let (equal, hash, rehash) = guard(MATCHING, &here, Some(event), || {
		(next == other, Wide::probe(engine, &next), Wide::probe(engine, &other))
	});
	assert!(
		equal,
		"step for {event:?} after {} is not deterministic: taken twice, it produced unequal states",
		here()
	);
	assert!(
		hash == rehash,
		"step for {event:?} after {} produced equal states of unequal `Hash`",
		here()
	);
	let what = |what| format!("{what} for {event:?} after {}", here());
	same(&broken, &again, || what("step rule"));
	same(&Items(outputs), &Items(others), || what("step output"));
	let check = |next: &M| {
		let taken = Taken {
			next: Some(next),
			broken,
		};
		guard("`transition`", &here, Some(event), || taken.check(state, event))
	};
	let verdict = check(&next);
	same(&verdict, &check(&other), || what("transition"));
	Some((next, hash, verdict))
}

impl<M: Machine, S, C: matching::Reduced> Checker<'_, M, S, C> {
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
	/// The audit retains these targets by `Eq`, but never queues their children. A later
	/// multi-threaded search may expand a different representative for a key and continue
	/// from a merge target whose children this audit did not examine. Keep history in `Eq`
	/// and project it away in the key so the audit can see different histories. A
	/// difference visible only by continuing from a merged target can still go unnoticed.
	/// Pair this with [`audit`](Checker::audit) on a small finite instance. The last audit
	/// setting wins.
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
	/// calls to check determinism and its `Eq`, `Hash`, key and fingerprint checks.
	pub fn audit_merges(mut self) -> Self {
		self.audit = Audit::Merges;
		self
	}
}

impl<M: Machine, S, C: Canonical<M>> Checker<'_, M, S, C> {
	/// Audit the model if asked, and what `live` says a liveness search reads of it.
	pub(crate) fn validate<P: Fn(&Offer<'_, M>) -> bool + ?Sized>(
		&self,
		rules: bool,
		goals: &[(Cow<'static, str>, Box<P>)],
		mut live: Option<&mut dyn Temporal<M>>,
	) {
		let (limit, merges) = match self.audit {
			Audit::Off => return,
			Audit::Full => (None, false),
			Audit::Limit(n) => (Some(n), false),
			Audit::Merges => (None, true),
		};
		if limit == Some(0) || self.bounds.states == Some(0) {
			return;
		}
		// What each goal answers of `offer`, at the events `here` names and by `event` if a step.
		let ask = |offer: &Offer<'_, M>, here: &dyn Fn() -> String, event: Option<&M::Event>| -> Answers {
			let ask = |(name, holds): &(Cow<'static, str>, Box<P>)| {
				// Only a check names its goals.
				let event = event.map(|event| event as &dyn fmt::Debug);
				if rules {
					guard(format_args!("goal {name:?}"), here, event, || holds(offer))
				} else {
					guard("a goal", here, event, || holds(offer))
				}
			};
			// Every goal is asked before any is again, as one may read what another sets.
			let [first, again]: [Answers; 2] = std::array::from_fn(|_| goals.iter().map(ask).collect());
			for ((name, _), (first, again)) in goals.iter().zip(first.iter().zip(&again)) {
				same(first, again, || match event {
					Some(event) => format!("goal {name:?} for {event:?} after {}", here()),
					None => format!("goal {name:?} after {}", here()),
				});
			}
			first
		};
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
			if C::REDUCED {
				assert!(
					first == *second,
					"{kind} is not deterministic: it returned unequal keys for one state"
				);
				assert!(hash == rehash, "{kind} returned equal keys of unequal `Hash`");
			} else {
				// The key is the state itself, compared with its clone.
				assert!(
					first == *second,
					"a state is unequal to its clone: it must equal itself, and `Clone` must keep all that `Eq` compares"
				);
				assert!(hash == rehash, "a state and its clone are equal but of unequal `Hash`");
			}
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
		// Each key's number and hash.
		let mut keys = HashMap::new();
		// By a key's number, the step that first led to it, whose own state the audit may never keep.
		let mut firsts = Vec::<(usize, Option<M::Event>)>::new();
		if C::REDUCED {
			sampled_keys.keep(&initial, initial_hash, root);
			keys.insert(initial, (0, initial_hash));
			firsts.push((0, None));
		}
		let mut representatives = HashMap::<usize, (usize, Behavior<M::Event>)>::new();
		// Each state's hash, index, and key's number.
		let mut seen = HashMap::from([(self.init.clone(), (init_hash, 0, 0))]);
		let mut links = Vec::new();
		// FIFO puts each representative before any merge into its key. Both run the
		// same checks, but only an expanding state can admit keys or queue children.
		let mut queue = VecDeque::from([(self.init.clone(), 0, 0, 0, true)]);
		while let Some((state, index, group, depth, expand)) = queue.pop_front() {
			let here = || path(&links, index, None);
			let check = || guard("`invariant`", here, None, || state.invariant());
			let invariant = check();
			same(&invariant, &check(), || format!("invariant after {}", here()));
			let valid = !rules || invariant.is_ok();
			let mut events = Vec::new();
			let mut again = Vec::new();
			if valid {
				guard("`events`", here, None, || state.events(&mut events));
				guard("`events`", here, None, || state.events(&mut again));
				same(&Items::new(&events), &Items::new(&again), || {
					format!("`events` after {}", here())
				});
			}
			let mut enabled = None;
			let mut refused = 0;
			let mut successors = HashMap::new();
			let state_hash = guard(MATCHING, here, None, || Wide::probe(engine, &state));
			let own = C::REDUCED.then(|| guard(&keying, here, None, || key(&state)));
			for event in events {
				let Some((next, hash, verdict)) = step(engine, &state, &event, || path(&links, index, None)) else {
					refused += usize::from(!C::BISIMILAR);
					continue;
				};
				enabled.get_or_insert_with(|| event.clone());
				if rules && verdict.is_err() && !C::REDUCED {
					continue;
				}
				// A check asks goals only about a step that keeps the rules, into a state that does.
				let reached = || path(&links, index, Some(&event));
				let sound = || verdict.is_ok() && guard("`invariant`", reached, None, || next.invariant()).is_ok();
				let answers = if !goals.is_empty() && (!rules || sound()) {
					let offer = Offer::step(&state, &event, &next);
					ask(&offer, &|| path(&links, index, None), Some(&event))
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
						"Hash collision for unequal {} after {} and {}: `Hash` must feed every field `Eq` compares",
						if C::REDUCED {
							format!("{kind} keys")
						} else {
							"states".to_owned()
						},
						path(&links, *at, None),
						reached()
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
				// Full and limited audits bound concrete depth even within a single key.
				let past = self.bounds.depth.is_some_and(|d| depth >= d) || limit == Some(seen.len());
				let full = |count| self.bounds.states == Some(count);
				let kept = !rules || verdict.is_ok();
				let (id, within, expand_next) = if C::REDUCED {
					let count = keys.len();
					let (id, prior) = match keys.entry(target.clone()) {
						Entry::Occupied(entry) => {
							let (id, prior) = *entry.get();
							let (at, by) = &firsts[id];
							(id, (prior != target_hash).then(|| path(&links, *at, by.as_ref())))
						}
						Entry::Vacant(entry) => {
							let prior = sampled_keys.conflict(&target, target_hash).map(str::to_owned);
							sampled_keys.keep(&target, target_hash, reached);
							entry.insert((count, target_hash));
							firsts.push((index, Some(event.clone())));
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
					// Even at max_depth the search merges steps into visited keys.
					// Numbering a key to compare successors does not itself admit it.
					let merge = admitted.contains(&id);
					let allowed = if merge {
						merges || !past
					} else {
						!past && !full(admitted.len())
					};
					let within = expand && kept && allowed;
					if within && !merge {
						admitted.insert(id);
					}
					(id, within, !merges || !merge)
				} else {
					(links.len() + 1, known.is_some() || !(past || full(seen.len())), true)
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
				let idle = stutter && verdict.is_ok() && !answers.contains(&true);
				if C::REDUCED && !(C::BISIMILAR && idle) {
					let successor = Successor {
						key: id,
						verdict,
						goals: answers,
						observed: taken,
					};
					let (alike, _) = successors.entry(successor).or_insert_with(|| (0, event.clone()));
					*alike = if C::BISIMILAR { 1 } else { *alike + 1 };
				}
				if known.is_some() || !within {
					continue;
				}
				sampled.keep(&next, hash, reached);
				links.push((index, event));
				seen.insert(next.clone(), (hash, links.len(), id));
				queue.push_back((next, links.len(), id, depth + 1, expand_next));
				if let Some(fingerprint) = fingerprint {
					fingerprints.entry(fingerprint).or_insert((target, links.len()));
				}
			}
			let here = || path(&links, index, None);

			let marks = match &live {
				Some(live) if valid => live.state(&state, &here),
				_ => Vec::new(),
			};
			let terminal = enabled.is_none();
			let quiet = (valid && terminal).then(|| {
				let quiet = || guard("`quiet`", here, None, || state.quiet());
				let rule = quiet();
				same(&rule, &quiet(), || format!("quiet after {}", here()));
				rule
			});
			let answers = if valid {
				let offer = Offer::State {
					state: &state,
					quiet: terminal,
				};
				ask(&offer, &here, None)
			} else {
				Vec::new()
			};
			if !C::REDUCED {
				continue;
			}
			let behavior = Behavior {
				invariant,
				quiet,
				enabled,
				goals: answers,
				marks,
				refused,
				successors,
			};
			if let Some((at, first)) = representatives.get(&group) {
				if *first != behavior {
					let at = [path(&links, *at, None), here()];
					let names = Names {
						at: [&at[0], &at[1]],
						properties: live.as_ref().map_or_else(Vec::new, |live| live.names()),
						goals: goals.iter().map(|(name, _)| name.as_ref()).collect(),
						counts: !C::BISIMILAR,
						key: &|key| {
							let (at, by) = &firsts[key];
							path(&links, *at, by.as_ref())
						},
					};
					panic!(
						"{kind} key {group} disagrees after {} and {}: {}",
						at[0],
						at[1],
						names.explain(first, &behavior)
					);
				}
			} else {
				debug_assert!(expand, "a merge target must follow its representative");
				representatives.insert(group, (index, behavior));
			}
		}
	}
}

#[cfg(test)]
mod test;
