//! The context [`Machine::step`] acts through, and the one way every search, replay, and audit
//! takes a step.

use std::fmt;

use crate::error::Breach;
use crate::{Disabled, Machine, Stats, ViolationKind};

/// Proof that a machine or history event was either accepted or refused.
///
/// Only klaw can construct a transition. Consuming step contexts make it impossible to return a
/// refusal after changing state or recording a rule.
#[must_use]
pub struct Transition(());

impl Transition {
	pub(crate) const fn new() -> Self {
		Self(())
	}
}

/// The context passed to [`Machine::step`]. Each branch must return a [`Transition`] by
/// consuming this context. Choose [`refuse`](Self::refuse) for a disabled event or
/// [`stay`](Self::stay) for an enabled event that leaves the state unchanged.
///
/// ```compile_fail,E0308
/// use klaw::{Machine, Step, Transition};
///
/// fn incomplete<M: Machine>(cx: Step<'_, M>, enabled: bool) -> Transition {
///     match enabled {
///         true => cx.update(|_| {}),
///         false => {}
///     }
/// }
/// ```
///
/// Only klaw makes a `Step`. Take chosen events in a test with [`walk()`](crate::walk()),
/// and share production code or typed output checks through an inherent method.
pub struct Step<'a, M> {
	base: &'a M,
	/// Scratch space, possibly holding a previous attempt, until a new state is committed.
	spare: &'a mut Option<M>,
	commit: Commit<'a>,
}

#[derive(Default)]
struct Outcome {
	accepted: bool,
	dirty: bool,
	broken: Option<Broken>,
}

/// A rule the step itself broke.
#[derive(Clone, Copy)]
pub(crate) struct Broken {
	pub(crate) rule: &'static str,
	/// Whether a rule [`Machine::transition`] breaks is reported instead.
	pub(crate) yields: bool,
}

impl<'a, M: Machine> Step<'a, M> {
	pub(crate) fn outputs(&mut self) -> Option<&mut Vec<String>> {
		self.commit.outputs.as_deref_mut()
	}

	/// The scratch space, for an adapter to build the next state from what it already holds.
	pub(crate) fn spare(&mut self) -> &mut Option<M> {
		self.spare
	}

	/// Refuse the event without cloning the state.
	pub fn refuse(self) -> Transition {
		Transition(())
	}

	/// Run `f` on a copy of the current state and accept the result.
	pub fn update(self, f: impl FnOnce(&mut M)) -> Transition {
		let (next, commit) = self.mutate();
		f(next);
		commit.done()
	}

	/// Try a fallible update on a copy. Returning `false` refuses the event and discards
	/// all changes, even if `f` changed the copy before discovering the refusal.
	pub fn try_update(self, f: impl FnOnce(&mut M) -> bool) -> Transition {
		let (next, commit) = self.mutate();
		if f(next) { commit.done() } else { Transition(()) }
	}

	/// Borrow a copy to change and a separate [`Commit`] to record rules and outputs.
	/// Finish with [`Commit::done`]. A step cannot refuse once committed.
	///
	/// ```compile_fail,E0382
	/// use klaw::{Machine, Step, Transition};
	///
	/// fn too_late<M: Machine>(cx: Step<'_, M>) -> Transition {
	///     let (_, mut commit) = cx.mutate();
	///     commit.require(false, "broken");
	///     cx.refuse()
	/// }
	/// ```
	pub fn mutate(self) -> (&'a mut M, Commit<'a>) {
		let next = match self.spare {
			Some(spare) => {
				spare.clone_from(self.base);
				spare
			}
			None => self.spare.insert(self.base.clone()),
		};
		self.commit.outcome.dirty = true;
		(next, self.commit)
	}

	/// Try a fallible update that returns a value for rules or outputs. On `None`, changes
	/// are discarded and the error is the refusal to return from [`Machine::step`].
	pub fn try_mutate<R>(self, f: impl FnOnce(&mut M) -> Option<R>) -> Result<(&'a mut M, R, Commit<'a>), Transition> {
		let (next, commit) = self.mutate();
		let value = f(next).ok_or(Transition(()))?;
		Ok((next, value, commit))
	}

	/// Accept a computed next state without first cloning the current one.
	///
	/// ```compile_fail,E0382
	/// use klaw::{Machine, Step, Transition};
	///
	/// fn too_late<M: Machine>(cx: Step<'_, M>, next: M) -> Transition {
	///     let _commit = cx.replace(next);
	///     cx.refuse()
	/// }
	/// ```
	pub fn replace(self, next: M) -> Commit<'a> {
		*self.spare = Some(next);
		self.commit.outcome.dirty = true;
		self.commit
	}

	/// Accept an unchanged state without a clone. This event prevents [quiet](Machine::quiet)
	/// even though temporal properties ignore the stutter.
	///
	/// ```compile_fail,E0382
	/// use klaw::{Machine, Step, Transition};
	///
	/// fn too_late<M: Machine>(cx: Step<'_, M>) -> Transition {
	///     let _commit = cx.stay();
	///     cx.refuse()
	/// }
	/// ```
	pub fn stay(self) -> Commit<'a> {
		self.commit
	}
}

/// Record rules and outputs for an enabled event and finish with [`done`](Self::done).
///
/// ```compile_fail,E0308
/// use klaw::{Machine, Step, Transition};
///
/// fn unfinished<M: Machine>(cx: Step<'_, M>) -> Transition {
///     let (_, commit) = cx.mutate();
///     drop(commit)
/// }
/// ```
#[must_use = "finish the accepted step with .done()"]
pub struct Commit<'a> {
	outcome: &'a mut Outcome,
	outputs: Option<&'a mut Vec<String>>,
}

impl Commit<'_> {
	/// Record the first failed rule, checked before [`Machine::transition`].
	pub fn rule(&mut self, result: Result<(), &'static str>) {
		if let Err(rule) = result {
			self.broken(Broken { rule, yields: false });
		}
	}

	/// Record `broken` unless a rule already is.
	pub(crate) fn broken(&mut self, broken: Broken) {
		self.outcome.broken.get_or_insert(broken);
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
		if let Some(outputs) = &mut self.outputs {
			outputs.push(format!("{:?}", output()));
		}
	}

	/// Finish the accepted step.
	pub fn done(self) -> Transition {
		self.outcome.accepted = true;
		Transition(())
	}
}

/// An accepted step.
pub(crate) struct Taken<'a, M> {
	/// The state it reached, in the spare it was given, or `None` if it stayed where it was.
	pub(crate) next: Option<&'a M>,
	pub(crate) broken: Option<Broken>,
}

impl<'a, M: Machine> Taken<'a, M> {
	/// Step `base` by `event`, building any next state in `spare`, whatever it holds, and
	/// appending formatted outputs to `outputs` if given.
	pub(crate) fn new(
		base: &'a M,
		event: &M::Event,
		spare: &'a mut Option<M>,
		outputs: Option<&mut Vec<String>>,
	) -> Result<Self, Disabled> {
		let mut outcome = Outcome::default();
		let step = Step {
			base,
			spare,
			commit: Commit {
				outcome: &mut outcome,
				outputs,
			},
		};
		let _ = base.step(event, step);
		if !outcome.accepted {
			return Err(Disabled);
		}
		Ok(Self {
			next: if outcome.dirty { spare.as_ref() } else { None },
			broken: outcome.broken,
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

	/// The first rule the step breaks, its own or the one [`Machine::transition`] names, asked at
	/// most once.
	#[inline]
	pub(crate) fn breach(&self, base: &M, event: &M::Event) -> Option<Breach> {
		let own = |broken: Broken| Breach {
			rule: broken.rule,
			kind: ViolationKind::StepRule,
		};
		match self.broken {
			Some(broken) if !broken.yields => Some(own(broken)),
			_ => match base.transition(event, self.next.unwrap_or(base)) {
				Ok(()) => self.broken.map(own),
				Err(rule) => Some(Breach {
					rule,
					kind: ViolationKind::Transition,
				}),
			},
		}
	}

	/// As [`breach`](Taken::breach), by its rule alone.
	pub(crate) fn check(&self, base: &M, event: &M::Event) -> Result<(), &'static str> {
		self.breach(base, event).map_or(Ok(()), |breach| Err(breach.rule))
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
