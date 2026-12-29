//! The context [`Machine::step`] acts through, and the one way every search, replay, and audit
//! takes a step.

use std::fmt;

use crate::{Disabled, Machine, Stats, ViolationKind};

/// Proof that a machine or history event was either accepted or refused.
///
/// Only klaw can construct a transition. Consuming step contexts make it impossible to return a
/// refusal after changing state or recording a rule.
#[must_use]
pub struct Transition(());

impl Transition {
	pub(crate) const fn accepted() -> Self {
		Self(())
	}
}

/// What one [`Machine::step`] does: the next state, the rules it breaks, and the outputs it emits.
///
/// A step that accepts its event without calling [`mutate`](Step::mutate) or
/// [`replace`](Step::replace) stays in the state it left, at the cost of no clone. The event was
/// still enabled, so the state is not [quiet](Machine::quiet), though no property counts it a step.
///
/// Only klaw makes one, so nothing else can call [`Machine::step`]. Take chosen events in a test with
/// [`walk()`](crate::walk()), and put what a step shares with production code, or with a test of
/// typed outputs, in an inherent method that `step` calls.
pub struct Step<'a, M> {
	base: &'a M,
	/// The next state once `dirty`; until then a leftover to clone into.
	spare: &'a mut Option<M>,
	dirty: bool,
	/// The first rule broken, which a search that checks no rules ignores.
	broken: Option<&'static str>,
	/// Whether the step emitted an output, kept or not.
	emitted: bool,
	/// Where outputs go, or `None` where nothing reads them.
	outputs: Option<&'a mut Vec<String>>,
}

impl<M: Machine> Step<'_, M> {
	/// The next state, a copy of the machine until changed. Refuse the event before calling this,
	/// not after: the copy is made on the first call, so a refusal costs no clone.
	pub fn mutate(&mut self) -> &mut M {
		if !self.dirty {
			self.dirty = true;
			match self.spare {
				Some(spare) => spare.clone_from(self.base),
				None => *self.spare = Some(self.base.clone()),
			}
		}
		self.spare.as_mut().expect("copied once dirty")
	}

	/// Make `next` the next state, such as one computed by a function that may refuse.
	pub fn replace(&mut self, next: M) {
		self.dirty = true;
		*self.spare = Some(next);
	}

	/// Break the rule `result` names, if any, as [`Machine::transition`] would; the first broken is
	/// reported.
	pub fn rule(&mut self, result: Result<(), &'static str>) {
		if let Err(rule) = result {
			self.broken.get_or_insert(rule);
		}
	}

	/// Break `rule` unless it `holds`.
	pub fn require(&mut self, holds: bool, rule: &'static str) {
		if !holds {
			self.rule(Err(rule));
		}
	}

	/// Emit what the step asks of its environment, for a trace to show. `output` runs only while a
	/// trace is replayed, a machine [walked](crate::walk()), or a model
	/// [audited](crate::Checker::audit), so it must not affect the step.
	pub fn emit<T: fmt::Debug>(&mut self, output: impl FnOnce() -> T) {
		self.emitted = true;
		if let Some(outputs) = &mut self.outputs {
			outputs.push(format!("{:?}", output()));
		}
	}
}

/// An accepted step.
pub(crate) struct Taken<'a, M> {
	/// The state it reached, in the spare it was given, or `None` if it stayed where it was.
	pub(crate) next: Option<&'a M>,
	pub(crate) broken: Option<&'static str>,
}

impl<'a, M: Machine> Taken<'a, M> {
	/// Step `base` by `event`, building any next state in `spare`, whatever it holds, and
	/// appending formatted outputs to `outputs` if given.
	///
	/// # Panics
	///
	/// If the machine refuses the event after acting on it. This asks what the step did rather
	/// than compares states, so a field that `Eq` skips cannot hide a change.
	pub(crate) fn new(
		base: &'a M,
		event: &M::Event,
		spare: &'a mut Option<M>,
		outputs: Option<&mut Vec<String>>,
	) -> Result<Self, Disabled> {
		let mut step = Step {
			base,
			spare: &mut *spare,
			dirty: false,
			broken: None,
			emitted: false,
			outputs,
		};
		let result = base.step(event.clone(), &mut step);
		let Step {
			dirty, broken, emitted, ..
		} = step;
		if let Err(disabled) = result {
			let acted = match (dirty, broken) {
				(true, _) => "changed the machine",
				(_, Some(_)) => "broke a rule",
				_ if emitted => "emitted an output",
				_ => return Err(disabled),
			};
			panic!(
				"`step` refused {event:?} but {acted}; refuse with Err(Disabled) before touching cx, or try on a \
				 clone and call cx.replace(next)"
			);
		}
		Ok(Self {
			next: if dirty { spare.as_ref() } else { None },
			broken,
		})
	}

	/// [`new`](Taken::new) for a search, which reads no outputs, or `None` where the machine
	/// refuses the event, counting either in `stats`.
	pub(crate) fn counted(base: &'a M, event: &M::Event, spare: &'a mut Option<M>, stats: &mut Stats) -> Option<Self> {
		let taken = Self::new(base, event, spare, None).ok();
		match taken {
			Some(_) => stats.generated += 1,
			None => stats.refused += 1,
		}
		taken
	}

	/// What kind of rule [`check`](Taken::check) finds broken, if any: apart from it, so that every
	/// step's check still returns in registers.
	pub(crate) fn kind(&self) -> ViolationKind {
		match self.broken {
			Some(_) => ViolationKind::StepRule,
			None => ViolationKind::Transition,
		}
	}

	/// The step's own broken rule, or else what [`Machine::transition`] says of it.
	pub(crate) fn check(&self, base: &M, event: &M::Event) -> Result<(), &'static str> {
		match self.broken {
			Some(rule) => Err(rule),
			None => base.transition(event, self.next.unwrap_or(base)),
		}
	}
}

/// Step `state` in place, leaving its old value in `spare`.
pub(crate) fn advance<M: Machine>(
	state: &mut M,
	event: &M::Event,
	spare: &mut Option<M>,
	outputs: Option<&mut Vec<String>>,
) -> Result<(), Disabled> {
	if Taken::new(state, event, spare, outputs)?.next.is_some() {
		std::mem::swap(state, spare.as_mut().expect("the next state"));
	}
	Ok(())
}
