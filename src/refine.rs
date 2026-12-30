//! Refinement checking by composing two Machine implementations.

use std::fmt;
use std::hash::{Hash, Hasher};
use std::marker::PhantomData;

use crate::step::Taken;
use crate::{Fair, Fairness, Machine, Step, Transition};

/// Use existential matching of a concrete step against the abstract machine's enabled events.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Existential;

#[doc(hidden)]
pub trait EventMapping<C: Machine, A: Machine>: Clone {
	const CHECK_ENABLED: bool;
	const EXPLICIT: bool;

	fn map(&self, concrete: &C, event: &C::Event, next: &C) -> Option<A::Event>;
}

impl<C: Machine, A: Machine> EventMapping<C, A> for Existential {
	const CHECK_ENABLED: bool = true;
	const EXPLICIT: bool = false;

	fn map(&self, _: &C, _: &C::Event, _: &C) -> Option<A::Event> {
		None
	}
}

#[derive(Clone, Debug)]
#[doc(hidden)]
pub struct EarlyQuiet<E>(E);

impl<C, A, E> EventMapping<C, A> for EarlyQuiet<E>
where
	C: Machine,
	A: Machine,
	E: EventMapping<C, A>,
{
	const CHECK_ENABLED: bool = false;
	const EXPLICIT: bool = E::EXPLICIT;

	fn map(&self, concrete: &C, event: &C::Event, next: &C) -> Option<A::Event> {
		self.0.map(concrete, event, next)
	}
}

#[derive(Clone, Debug)]
#[doc(hidden)]
pub struct Mapped<E, F>(F, PhantomData<E>);

impl<C, A, E, F> EventMapping<C, A> for Mapped<E, F>
where
	C: Machine,
	A: Machine,
	E: EventMapping<C, A>,
	F: Clone + Fn(&C, &C::Event, &C) -> Option<A::Event>,
{
	const CHECK_ENABLED: bool = E::CHECK_ENABLED;
	const EXPLICIT: bool = true;

	fn map(&self, concrete: &C, event: &C::Event, next: &C) -> Option<A::Event> {
		(self.0)(concrete, event, next)
	}
}

/// A concrete Machine that stutter-simulates an abstract Machine.
///
/// Construct one with refinement. The concrete state is retained as the checker state. Each
/// accepted concrete step must either leave its projection unchanged or reach it with one accepted
/// abstract step. By default a concrete quiet state must also have no enabled abstract event.
/// The adapter checks safety and step simulation. It does not inherit abstract fairness or prove
/// abstract progress. State predicates and liveness properties can express projected progress
/// explicitly over this adapter.
///
/// Each visited state stores the concrete value, an Option<&'static str> initialization marker, and
/// cloned P and E values. The marker is ignored by equality, hashing, and debug output.
/// Non-capturing function items are zero-sized, while function pointers and Arc-backed closures
/// contribute one pointer each.
#[must_use]
pub struct Refinement<C, A, P, E = Existential>
where
	C: Machine,
	A: Machine,
	E: EventMapping<C, A>,
{
	concrete: C,
	project: P,
	mapping: E,
	init_error: Option<&'static str>,
	abstract_state: PhantomData<fn() -> A>,
}

/// Construct a refinement adapter.
///
/// The initial projection and abstract invariant are checked once. A mismatch is retained as the
/// constant RefinementInit violation without adding abstract state to every visited node.
///
/// ```
/// use klaw::{Machine, Step, checker, refinement};
///
/// #[derive(Clone, Debug, PartialEq, Eq, Hash)]
/// struct Counter(u8);
/// impl Machine for Counter {
///     type Event = ();
///     fn events(&self, out: &mut Vec<()>) { if self.0 == 0 { out.push(()); } }
///     fn step(&self, _: &(), cx: Step<'_, Self>) -> klaw::Transition {
///         if self.0 == 0 { cx.update(|next| next.0 = 1) } else { cx.refuse() }
///     }
///     fn quiet(&self) -> Result<(), &'static str> {
///         if self.0 == 1 { Ok(()) } else { Err("Deadlock") }
///     }
/// }
/// let report = checker(refinement(Counter(0), Counter(0), |state| state.clone())).check().unwrap();
/// assert_eq!(report.stats.distinct, 2);
/// ```
pub fn refinement<C, A, P>(concrete: C, abstract_init: A, project: P) -> Refinement<C, A, P>
where
	C: Machine,
	A: Machine,
	P: Clone + Fn(&C) -> A,
{
	let projected = project(&concrete);
	let abstract_error = abstract_init.invariant().err();
	let init_error = if projected != abstract_init {
		Some("RefinementInit")
	} else {
		abstract_error
	};
	Refinement {
		concrete,
		project,
		mapping: Existential,
		init_error,
		abstract_state: PhantomData,
	}
}

impl<C, A, P, E> Refinement<C, A, P, E>
where
	C: Machine,
	A: Machine,
	P: Clone + Fn(&C) -> A,
	E: EventMapping<C, A>,
{
	/// Provide an explicit abstract event for each concrete step.
	///
	/// The mapper is consulted only when the projection changes. Returning None, or returning an
	/// event that the abstract machine does not offer, makes that step fail with RefinementStep.
	pub fn map_event<F>(self, map: F) -> Refinement<C, A, P, Mapped<E, F>>
	where
		F: Clone + Fn(&C, &C::Event, &C) -> Option<A::Event>,
	{
		Refinement {
			concrete: self.concrete,
			project: self.project,
			mapping: Mapped(map, PhantomData),
			init_error: self.init_error,
			abstract_state: PhantomData,
		}
	}

	/// Permit concrete stopping while abstract events remain enabled.
	pub fn allow_early_quiet(self) -> Refinement<C, A, P, EarlyQuiet<E>> {
		Refinement {
			concrete: self.concrete,
			project: self.project,
			mapping: EarlyQuiet(self.mapping),
			init_error: self.init_error,
			abstract_state: PhantomData,
		}
	}

	/// Borrow the concrete state.
	pub fn concrete(&self) -> &C {
		&self.concrete
	}

	fn abstract_state(&self, concrete: &C) -> A {
		let state = (self.project)(concrete);
		if crate::audit::is_running() {
			assert_eq!(
				state,
				(self.project)(concrete),
				"refinement projection is not deterministic"
			);
		}
		state
	}

	fn abstract_events(&self, state: &A) -> Vec<A::Event> {
		let mut events = Vec::new();
		state.events(&mut events);
		if crate::audit::is_running() {
			let mut again = Vec::new();
			state.events(&mut again);
			assert_eq!(events, again, "abstract events are not deterministic");
			assert!(
				events.iter().enumerate().all(|(i, event)| !events[..i].contains(event)),
				"abstract events contain duplicate equal events: {events:?}"
			);
		}
		events
	}

	fn abstract_step(&self, concrete: &C, event: &C::Event, next: &C) -> Result<(), &'static str> {
		let before = self.abstract_state(concrete);
		let after = self.abstract_state(next);
		if before == after {
			if crate::audit::is_running() {
				for abstract_event in self.abstract_events(&before) {
					self.check_abstract_step(&before, &abstract_event);
				}
			}
			return after.invariant();
		}

		let mapped = self.mapping.map(concrete, event, next);
		if crate::audit::is_running() {
			assert_eq!(
				mapped,
				self.mapping.map(concrete, event, next),
				"refinement event mapping is not deterministic"
			);
		}
		let offered = self.abstract_events(&before);
		if crate::audit::is_running() {
			for abstract_event in &offered {
				self.check_abstract_step(&before, abstract_event);
			}
		}
		let mut matching_rule = None;
		let mut try_event = |abstract_event: A::Event| {
			let first = self.take_abstract_step(&before, &abstract_event);
			if crate::audit::is_running() {
				assert_eq!(
					first,
					self.take_abstract_step(&before, &abstract_event),
					"abstract step is not deterministic"
				);
			}
			let Some((reached, broken, _)) = first else {
				return false;
			};
			if reached != after {
				return false;
			}
			let rule = broken.or_else(|| reached.invariant().err());
			if let Some(rule) = rule {
				matching_rule.get_or_insert(rule);
				false
			} else {
				true
			}
		};

		if E::EXPLICIT {
			if let Some(event) = mapped
				&& offered.contains(&event)
				&& try_event(event)
			{
				return Ok(());
			}
		} else {
			if offered.into_iter().any(&mut try_event) {
				return Ok(());
			}
		}
		Err(matching_rule.unwrap_or("RefinementStep"))
	}

	fn take_abstract_step(&self, before: &A, event: &A::Event) -> Option<(A, Option<&'static str>, Vec<String>)> {
		let mut spare = None;
		let mut outputs = Vec::new();
		let collected = crate::audit::is_running().then_some(&mut outputs);
		let taken = Taken::new(before, event, &mut spare, collected).ok()?;
		let next = taken.next.unwrap_or(before).clone();
		let broken = taken.check(before, event).err();
		Some((next, broken, outputs))
	}

	fn check_abstract_step(&self, before: &A, event: &A::Event) {
		let first = self.take_abstract_step(before, event);
		assert_eq!(
			first,
			self.take_abstract_step(before, event),
			"abstract step is not deterministic"
		);
	}

	fn abstract_quiet(&self, concrete: &C) -> Result<(), &'static str> {
		let abstract_state = self.abstract_state(concrete);
		abstract_state.invariant()?;
		if E::CHECK_ENABLED {
			let events = self.abstract_events(&abstract_state);
			for event in events {
				let mut spare = None;
				if Taken::new(&abstract_state, &event, &mut spare, None).is_ok() {
					return Err("RefinementQuiet");
				}
			}
		}
		abstract_state.quiet()
	}
}

impl<C, A, P, E> Clone for Refinement<C, A, P, E>
where
	C: Machine,
	A: Machine,
	P: Clone,
	E: EventMapping<C, A>,
{
	fn clone(&self) -> Self {
		Self {
			concrete: self.concrete.clone(),
			project: self.project.clone(),
			mapping: self.mapping.clone(),
			init_error: self.init_error,
			abstract_state: PhantomData,
		}
	}
}

impl<C, A, P, E> PartialEq for Refinement<C, A, P, E>
where
	C: Machine,
	A: Machine,
	P: Clone,
	E: EventMapping<C, A>,
{
	fn eq(&self, other: &Self) -> bool {
		self.concrete == other.concrete
	}
}

impl<C, A, P, E> Eq for Refinement<C, A, P, E>
where
	C: Machine,
	A: Machine,
	P: Clone,
	E: EventMapping<C, A>,
{
}

impl<C, A, P, E> Hash for Refinement<C, A, P, E>
where
	C: Machine,
	A: Machine,
	P: Clone,
	E: EventMapping<C, A>,
{
	fn hash<H: Hasher>(&self, state: &mut H) {
		self.concrete.hash(state);
	}
}

impl<C, A, P, E> fmt::Debug for Refinement<C, A, P, E>
where
	C: Machine,
	A: Machine,
	P: Clone,
	E: EventMapping<C, A>,
{
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.debug_struct("Refinement").field("concrete", &self.concrete).finish()
	}
}

impl<C, A, P, E> Machine for Refinement<C, A, P, E>
where
	C: Machine,
	A: Machine,
	P: Clone + Fn(&C) -> A,
	E: EventMapping<C, A>,
{
	type Event = C::Event;

	fn events(&self, out: &mut Vec<Self::Event>) {
		self.concrete.events(out);
	}

	fn step(&self, event: &Self::Event, cx: Step<'_, Self>) -> Transition {
		let mut cx = cx;
		let mut spare = None;
		let output_len = cx.outputs().as_ref().map(|outputs| outputs.len());
		let Ok(taken) = Taken::new(&self.concrete, event, &mut spare, cx.outputs()) else {
			if let Some(output_len) = output_len
				&& let Some(outputs) = cx.outputs()
			{
				outputs.truncate(output_len);
			}
			return cx.refuse();
		};
		let (concrete_rule, abstract_rule) = {
			let concrete_next = taken.next.unwrap_or(&self.concrete);
			let concrete_rule = taken.broken;
			let concrete_transition = concrete_rule
				.is_none()
				.then(|| self.concrete.transition(event, concrete_next).err())
				.flatten();
			let concrete_valid = concrete_rule.is_none() && concrete_transition.is_none();
			let concrete_invariant = concrete_valid && concrete_next.invariant().is_ok();
			let abstract_rule = (concrete_valid && concrete_invariant)
				.then(|| self.abstract_step(&self.concrete, event, concrete_next))
				.and_then(Result::err);
			(concrete_rule, abstract_rule)
		};
		let concrete_next = spare.unwrap_or_else(|| self.concrete.clone());
		let mut commit = cx.replace(Refinement {
			concrete: concrete_next,
			project: self.project.clone(),
			mapping: self.mapping.clone(),
			init_error: self.init_error,
			abstract_state: PhantomData,
		});
		if let Some(rule) = concrete_rule {
			commit.rule(Err(rule));
		}
		if let Some(rule) = abstract_rule {
			commit.rule(Err(rule));
		}
		commit.done()
	}

	fn transition(&self, event: &Self::Event, next: &Self) -> Result<(), &'static str> {
		self.concrete.transition(event, &next.concrete)
	}

	fn invariant(&self) -> Result<(), &'static str> {
		if let Some(rule) = self.init_error {
			return Err(rule);
		}
		self.concrete.invariant()?;
		self.abstract_state(&self.concrete).invariant()
	}

	fn quiet(&self) -> Result<(), &'static str> {
		self.concrete.quiet()?;
		self.abstract_quiet(&self.concrete)
	}
}

impl<C, A, P, E> Fair for Refinement<C, A, P, E>
where
	C: Fair,
	A: Machine,
	P: Clone + Fn(&C) -> A,
	E: EventMapping<C, A>,
{
	type Class = C::Class;

	fn fairness(&self, event: &Self::Event, next: &Self, out: &mut Vec<Fairness<Self::Class>>) {
		self.concrete.fairness(event, &next.concrete, out);
	}
}
