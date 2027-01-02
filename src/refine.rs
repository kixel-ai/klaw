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

mod sealed {
	use super::{EarlyQuiet, Existential, Mapped};

	pub trait Mapping {}

	impl Mapping for Existential {}
	impl<E: Mapping> Mapping for EarlyQuiet<E> {}
	impl<E: Mapping, F> Mapping for Mapped<E, F> {}
}

/// A [`Refinement`] event-mapping configuration that can still accept an explicit event mapper via
/// [`Refinement::map_event`]. Sealed.
pub trait CanMapEvent: sealed::Mapping {}

impl CanMapEvent for Existential {}
impl<E: CanMapEvent> CanMapEvent for EarlyQuiet<E> {}

/// A [`Refinement`] event-mapping configuration that can still enable
/// [`Refinement::allow_early_quiet`]. Sealed.
pub trait CanAllowEarlyQuiet: sealed::Mapping {}

impl CanAllowEarlyQuiet for Existential {}
impl<E: CanAllowEarlyQuiet, F> CanAllowEarlyQuiet for Mapped<E, F> {}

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
/// Construct one with [`refinement`]. The concrete state is retained as the checker state. Each
/// accepted concrete step runs the concrete [`Machine::transition`] rule first; if that passes, it
/// must either leave its projection unchanged or reach it with one accepted abstract step, or the
/// step breaks `RefinementStep` or the abstract rule it failed, reported as
/// [`ViolationKind::Transition`](crate::ViolationKind::Transition). Because
/// [`Checker::find`](crate::Checker::find) checks no rules, it does not run `project` or abstract
/// transitions. Invariants of the concrete and projected states are checked as any invariant is,
/// once a search admits the state. So the projection runs on a reached state after concrete
/// transition checks pass and before its concrete invariant does: it must handle concrete states
/// that break the invariant, and a step breaking both is reported as `RefinementStep`. By default a
/// concrete quiet state must also have no enabled abstract event. The adapter checks safety and
/// step simulation. It does not inherit abstract fairness or prove abstract progress. State
/// predicates and liveness properties can express projected progress explicitly over this adapter.
///
/// Each visited state stores the concrete value, a one-byte initialization marker, and cloned P and
/// E values. The marker is ignored by equality, hashing, and debug output.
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
	init_mismatch: bool,
	abstract_state: PhantomData<fn() -> A>,
}

/// Construct a refinement adapter.
///
/// The initial projection is compared with abstract_init once. A mismatch is retained as the
/// constant RefinementInit violation without adding abstract state to every visited node.
///
/// `project` runs during [`Machine::transition`] on each state a step reaches after the concrete
/// [transition](Machine::transition) passes and before the concrete
/// [invariant](Machine::invariant) is checked there, so it must not assume that the invariant holds.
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
	Refinement {
		concrete,
		project,
		mapping: Existential,
		init_mismatch: projected != abstract_init,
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
	/// A refinement accepts one explicit mapper. Calling this method again is rejected so that the
	/// first mapper cannot be silently discarded.
	///
	/// ```compile_fail,E0599
	/// # use klaw::{Machine, Step, Transition, refinement};
	/// # #[derive(Clone, Debug, PartialEq, Eq, Hash)]
	/// # struct State;
	/// # impl Machine for State {
	/// #     type Event = ();
	/// #     fn events(&self, _: &mut Vec<()>) {}
	/// #     fn step(&self, _: &(), cx: Step<'_, Self>) -> Transition { cx.refuse() }
	/// # }
	/// let _ = refinement(State, State, |_| State)
	///     .map_event(|_, _, _| None)
	///     .map_event(|_, _, _| None);
	/// ```
	/// ```compile_fail,E0599
	/// # use klaw::{Machine, Step, Transition, refinement};
	/// # #[derive(Clone, Debug, PartialEq, Eq, Hash)]
	/// # struct State;
	/// # impl Machine for State {
	/// #     type Event = ();
	/// #     fn events(&self, _: &mut Vec<()>) {}
	/// #     fn step(&self, _: &(), cx: Step<'_, Self>) -> Transition { cx.refuse() }
	/// # }
	/// let _ = refinement(State, State, |_| State)
	///     .map_event(|_, _, _| None)
	///     .allow_early_quiet()
	///     .map_event(|_, _, _| None);
	/// ```
	pub fn map_event<F>(self, map: F) -> Refinement<C, A, P, Mapped<E, F>>
	where
		E: CanMapEvent,
		F: Clone + Fn(&C, &C::Event, &C) -> Option<A::Event>,
	{
		Refinement {
			concrete: self.concrete,
			project: self.project,
			mapping: Mapped(map, PhantomData),
			init_mismatch: self.init_mismatch,
			abstract_state: PhantomData,
		}
	}

	/// Permit concrete stopping while abstract events remain enabled. The abstract
	/// [`quiet`](Machine::quiet) rule then applies only where no abstract event is enabled.
	///
	/// Calling this method again is rejected so redundant nesting is caught at compile time.
	///
	/// ```compile_fail,E0599
	/// # use klaw::{Machine, Step, Transition, refinement};
	/// # #[derive(Clone, Debug, PartialEq, Eq, Hash)]
	/// # struct State;
	/// # impl Machine for State {
	/// #     type Event = ();
	/// #     fn events(&self, _: &mut Vec<()>) {}
	/// #     fn step(&self, _: &(), cx: Step<'_, Self>) -> Transition { cx.refuse() }
	/// # }
	/// let _ = refinement(State, State, |_| State)
	///     .allow_early_quiet()
	///     .allow_early_quiet();
	/// ```
	///
	/// ```compile_fail,E0599
	/// # use klaw::{Machine, Step, Transition, refinement};
	/// # #[derive(Clone, Debug, PartialEq, Eq, Hash)]
	/// # struct State;
	/// # impl Machine for State {
	/// #     type Event = ();
	/// #     fn events(&self, _: &mut Vec<()>) {}
	/// #     fn step(&self, _: &(), cx: Step<'_, Self>) -> Transition { cx.refuse() }
	/// # }
	/// let _ = refinement(State, State, |_| State)
	///     .allow_early_quiet()
	///     .map_event(|_, _, _| None)
	///     .allow_early_quiet();
	/// ```
	pub fn allow_early_quiet(self) -> Refinement<C, A, P, EarlyQuiet<E>>
	where
		E: CanAllowEarlyQuiet,
	{
		Refinement {
			concrete: self.concrete,
			project: self.project,
			mapping: EarlyQuiet(self.mapping),
			init_mismatch: self.init_mismatch,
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

	/// Match the step of `event` to `next`, or `None` if the concrete machine stayed, with an
	/// abstract one. State invariants, concrete and abstract, are left to [`Machine::invariant`],
	/// so a search bound that never admits `next` cannot hide a failure here.
	fn abstract_step(&self, event: &C::Event, next: Option<&C>) -> Result<(), &'static str> {
		let audit = crate::audit::is_running();
		if next.is_none() && !audit {
			return Ok(());
		}
		let next = next.unwrap_or(&self.concrete);
		let before = self.abstract_state(&self.concrete);
		let after = self.abstract_state(next);
		let stutter = before == after;
		if stutter && !audit {
			return Ok(());
		}

		let map = || self.mapping.map(&self.concrete, event, next);
		let mapped = if stutter { None } else { map() };
		if audit && !stutter {
			assert_eq!(mapped, map(), "refinement event mapping is not deterministic");
		}
		let mut matched = stutter;
		let mut broken = None;
		let mut spare = None;
		for offered in self.abstract_events(&before) {
			let candidate = !matched && (!E::EXPLICIT || mapped.as_ref() == Some(&offered));
			// An audit takes every abstract step, even one that cannot match.
			if !candidate && !audit {
				continue;
			}
			let Some(taken) = Self::take_abstract(&before, &offered, &mut spare) else {
				continue;
			};
			if !candidate || *taken.next.unwrap_or(&before) != after {
				continue;
			}
			match taken.check(&before, &offered) {
				Ok(()) if audit => matched = true,
				Ok(()) => return Ok(()),
				Err(rule) => {
					broken.get_or_insert(rule);
				}
			}
		}
		if matched {
			Ok(())
		} else {
			Err(broken.unwrap_or("RefinementStep"))
		}
	}

	/// Take an abstract step, or `None` if refused. An audit takes it once more to compare.
	fn take_abstract<'a>(before: &'a A, event: &A::Event, spare: &'a mut Option<A>) -> Option<Taken<'a, A>> {
		if !crate::audit::is_running() {
			return Taken::new(before, event, spare, None).ok();
		}
		let (mut other, mut outputs, mut others) = (None, Vec::new(), Vec::new());
		let first = Taken::new(before, event, spare, Some(&mut outputs)).ok();
		let again = Taken::new(before, event, &mut other, Some(&mut others)).ok();
		let told = |taken: &Taken<'_, A>| (taken.next.unwrap_or(before).clone(), taken.check(before, event));
		assert_eq!(
			(first.as_ref().map(told), outputs),
			(again.as_ref().map(told), others),
			"abstract step is not deterministic"
		);
		first
	}

	fn abstract_quiet(&self) -> Result<(), &'static str> {
		let state = self.abstract_state(&self.concrete);
		let mut enabled = false;
		let mut spare = None;
		for event in self.abstract_events(&state) {
			enabled |= Self::take_abstract(&state, &event, &mut spare).is_some();
			if enabled && !crate::audit::is_running() {
				break;
			}
		}
		match (enabled, E::CHECK_ENABLED) {
			(true, true) => Err("RefinementQuiet"),
			// Only the concrete machine stopped, so the abstract quiet rule does not apply.
			(true, false) => Ok(()),
			(false, _) => state.quiet(),
		}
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
			init_mismatch: self.init_mismatch,
			abstract_state: PhantomData,
		}
	}

	fn clone_from(&mut self, source: &Self) {
		self.concrete.clone_from(&source.concrete);
		self.project.clone_from(&source.project);
		self.mapping.clone_from(&source.mapping);
		self.init_mismatch = source.init_mismatch;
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
		let (mut spare, closures) = match cx.spare().take() {
			Some(old) => (Some(old.concrete), Some((old.project, old.mapping))),
			None => (None, None),
		};
		let refine = |concrete| {
			let (project, mapping) = closures.unwrap_or_else(|| (self.project.clone(), self.mapping.clone()));
			Refinement {
				concrete,
				project,
				mapping,
				init_mismatch: self.init_mismatch,
				abstract_state: PhantomData,
			}
		};
		let output_len = cx.outputs().as_ref().map(|outputs| outputs.len());
		let Ok(taken) = Taken::new(&self.concrete, event, &mut spare, cx.outputs()) else {
			if let Some(output_len) = output_len
				&& let Some(outputs) = cx.outputs()
			{
				outputs.truncate(output_len);
			}
			// Left for the next step to build in, as by any refusal.
			*cx.spare() = spare.map(refine);
			return cx.refuse();
		};
		let moved = taken.next.is_some();
		let broken = taken.broken;
		let mut commit = if moved {
			cx.replace(refine(spare.expect("the next state")))
		} else {
			*cx.spare() = spare.map(refine);
			cx.stay()
		};
		if let Some(rule) = broken {
			commit.rule(Err(rule));
		}
		commit.done()
	}

	fn transition(&self, event: &Self::Event, next: &Self) -> Result<(), &'static str> {
		self.concrete.transition(event, &next.concrete)?;
		// The projection runs before the concrete invariant is checked, so it must handle concrete
		// states that break it.
		self.abstract_step(event, (!std::ptr::eq(self, next)).then_some(&next.concrete))
	}

	fn invariant(&self) -> Result<(), &'static str> {
		self.concrete.invariant()?;
		let state = self.abstract_state(&self.concrete);
		if self.init_mismatch {
			return Err("RefinementInit");
		}
		state.invariant()
	}

	fn quiet(&self) -> Result<(), &'static str> {
		self.concrete.quiet()?;
		self.abstract_quiet()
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
