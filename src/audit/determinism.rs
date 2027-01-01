//! Repeated calls check the model and every predicate the search uses.

use std::collections::HashSet;

use super::*;
use crate::liveness::Scope;
use crate::step::{Broken, Taken};

/// The model's code an audit runs to tell its fairness classes apart.
const CLASS: &str = "`Hash` or `Eq` of a fairness class";

/// Panic, naming `what` the model was asked twice, unless it answered alike.
fn same<T: PartialEq + fmt::Debug>(first: &T, again: &T, what: impl FnOnce() -> String) {
	assert!(
		first == again,
		"{} is not deterministic: {first:?}, then {again:?}",
		what()
	);
}

/// What the model emitted, each item formatted by `Debug`.
#[derive(PartialEq, Eq)]
struct Items(Vec<String>);

impl fmt::Debug for Items {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		write!(f, "[{}]", self.0.join(", "))
	}
}

/// Take a step twice, returning the state it reaches, that state's hash, and the rule it breaks,
/// or `None` if refused.
pub(super) fn step<M: Machine>(
	engine: Engine,
	state: &M,
	event: &M::Event,
	here: impl Fn() -> String,
) -> Option<(M, Fingerprint, Verdict)> {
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
		(next == other, engine.digest(&next), engine.digest(&other))
	});
	assert!(
		equal,
		"step for {event:?} after {} is not deterministic: taken twice, it produced unequal states:\n  first: {next:?}\n second: {other:?}",
		here()
	);
	assert!(
		hash == rehash,
		"step for {event:?} after {} produced equal states of unequal `Hash`: {next:?}",
		here()
	);
	let what = |what| format!("{what} for {event:?} after {}", here());
	let rule = |broken: Option<Broken>| broken.map(|broken| broken.rule);
	same(&rule(broken), &rule(again), || what("step rule"));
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

/// A class's promise, as `Weak(..)` or `Strong(..)`.
fn promise<C>(class: C, strong: bool) -> Fairness<C> {
	if strong {
		Fairness::Strong(class)
	} else {
		Fairness::Weak(class)
	}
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
		let differ = guard(CLASS, here, Some(event), || {
			HashSet::<_>::from_iter(&first) != HashSet::from_iter(&again)
		});
		if differ {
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
			let classes = &mut self.classes;
			let (number, prior, at) = guard(CLASS, here, Some(event), move || {
				classes.entry(class).or_insert_with(|| (number, strong, there()))
			});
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

/// A check asks named goals where all rules hold. A find asks its goal everywhere.
pub(super) struct Checks<'a, P: ?Sized> {
	pub(super) rules: bool,
	pub(super) goals: &'a [(Cow<'static, str>, Box<P>)],
	pub(super) has_step_goals: bool,
}

impl<P: ?Sized> Checks<'_, P> {
	/// Check the state before stepping. An invariant failure ends a check here.
	pub(super) fn begin<M: Machine>(
		&self,
		state: &M,
		here: &dyn Fn() -> String,
	) -> (Behavior<M::Event>, Vec<M::Event>) {
		let check = || guard("`invariant`", here, None, || state.invariant());
		let invariant = check();
		same(&invariant, &check(), || format!("invariant after {}", here()));
		let mut events = Vec::new();
		if !self.rules || invariant.is_ok() {
			let mut again = Vec::new();
			guard("`events`", here, None, || state.events(&mut events));
			guard("`events`", here, None, || state.events(&mut again));
			same(&events, &again, || format!("`events` after {}", here()));
			assert!(
				events.iter().enumerate().all(|(i, event)| !events[..i].contains(event)),
				"`events` after {} offered duplicate equal events: {events:?}",
				here()
			);
		}
		let behavior = Behavior {
			invariant,
			quiet: None,
			enabled: None,
			goals: Vec::new(),
			marks: Vec::new(),
			refused: 0,
			successors: HashMap::new(),
		};
		(behavior, events)
	}

	pub(super) fn step_goals<M: Machine>(
		&self,
		state: &M,
		edge: &Edge<'_, M::Event>,
		next: &M,
		verdict: Verdict,
		needed: bool,
	) -> Answers
	where
		P: Fn(&Offer<'_, M>) -> bool,
	{
		let sound = || verdict.is_ok() && guard("`invariant`", || edge.reached(), None, || next.invariant()).is_ok();
		if self.goals.is_empty() {
			return Vec::new();
		}
		if !self.has_step_goals {
			return if verdict.is_ok() {
				vec![false; self.goals.len()]
			} else {
				Vec::new()
			};
		}
		if !needed {
			return if verdict.is_ok() {
				vec![false; self.goals.len()]
			} else {
				Vec::new()
			};
		}
		if self.rules && !sound() {
			return Vec::new();
		}
		self.ask(&Offer::step(state, edge.event, next), &|| edge.here(), Some(edge.event))
	}

	/// Once enabledness is known, check the state predicates, quiet rule and goals.
	pub(super) fn finish<M: Machine>(
		&self,
		state: &M,
		here: &dyn Fn() -> String,
		behavior: &mut Behavior<M::Event>,
		live: Option<&dyn Temporal<M>>,
	) where
		P: Fn(&Offer<'_, M>) -> bool,
	{
		if self.rules && behavior.invariant.is_err() {
			return;
		}
		if let Some(live) = live {
			behavior.marks = live.state(state, here);
		}
		let terminal = behavior.enabled.is_none();
		if terminal {
			let quiet = || guard("`quiet`", here, None, || state.quiet());
			let rule = quiet();
			same(&rule, &quiet(), || format!("quiet after {}", here()));
			behavior.quiet = Some(rule);
		}
		behavior.goals = self.ask(&Offer::State { state, quiet: terminal }, here, None);
	}

	fn ask<M: Machine>(&self, offer: &Offer<'_, M>, here: &dyn Fn() -> String, event: Option<&M::Event>) -> Answers
	where
		P: Fn(&Offer<'_, M>) -> bool,
	{
		let ask = |(name, holds): &(Cow<'static, str>, Box<P>)| {
			let event = event.map(|event| event as &dyn fmt::Debug);
			if self.rules {
				guard(format_args!("goal {name:?}"), here, event, || holds(offer))
			} else {
				guard("a goal", here, event, || holds(offer))
			}
		};
		// Every goal is asked before any is again, as one may read what another sets.
		let [first, again]: [Answers; 2] = std::array::from_fn(|_| self.goals.iter().map(ask).collect());
		for ((name, _), (first, again)) in self.goals.iter().zip(first.iter().zip(&again)) {
			same(first, again, || match event {
				Some(event) => format!("goal {name:?} for {event:?} after {}", here()),
				None => format!("goal {name:?} after {}", here()),
			});
		}
		first
	}
}
