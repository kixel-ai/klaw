//! Walking a [`Machine`] through events a test chooses, under every rule a check runs.

use std::borrow::Cow;
use std::fmt;

use crate::error::Breach;
use crate::panic::{blame, context};
use crate::step::Taken;
use crate::{Machine, Trace, Violation, ViolationKind};

/// A cursor from `init` that takes the events a test gives it, checking every rule on the way.
///
/// ```
/// use klaw::{Machine, Step, WalkError};
///
/// /// A door that must be closed to lock.
/// #[derive(Clone, Debug, PartialEq, Eq, Hash)]
/// enum Door {
///     Open,
///     Closed,
///     Locked,
/// }
///
/// #[derive(Clone, Debug, PartialEq, Eq)]
/// enum Event {
///     Close,
///     Lock,
///     Kick,
/// }
///
/// impl Machine for Door {
///     type Event = Event;
///
///     fn events(&self, out: &mut Vec<Event>) {
///         out.extend([Event::Close, Event::Lock, Event::Kick]);
///     }
///
///     fn step(&self, event: &Event, cx: Step<'_, Self>) -> klaw::Transition {
///         let next = match (self, &event) {
///             (Door::Open, Event::Close) => Door::Closed,
///             (Door::Closed, Event::Lock) => Door::Locked,
///             (Door::Closed | Door::Locked, Event::Kick) => Door::Open,
///             _ => return cx.refuse(),
///         };
///         let mut commit = cx.replace(next);
///         commit.require(*self != Door::Locked, "LockHolds");
///         commit.emit(|| "click");
///         commit.done()
///     }
/// }
///
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let mut walk = klaw::walk(Door::Open);
///
/// // A refused event leaves the walk where it was.
/// assert!(matches!(walk.step(Event::Lock), Err(WalkError::Disabled(_))));
/// assert_eq!(*walk.state(), Door::Open);
///
/// assert_eq!(*walk.step(Event::Close)?, Door::Closed);
///
/// // Branch from a shared prefix.
/// let mut kicked = walk.clone();
/// assert_eq!(*kicked.run([Event::Kick, Event::Close])?, Door::Closed);
/// assert_eq!(kicked.outputs(), [r#""click""#, r#""click""#]);
///
/// // A broken rule is reported as a check reports it, with the trace that breaks it.
/// let error = walk.run([Event::Lock, Event::Kick]).unwrap_err();
/// assert_eq!(error.rule(), Some("LockHolds"));
/// assert!(error.to_string().starts_with("LockHolds broken after 3 steps:\n"));
///
/// // The walk stays at the last step that broke nothing.
/// assert_eq!(*walk.state(), Door::Locked);
/// assert_eq!(walk.into_trace().events, [Event::Close, Event::Lock]);
/// # Ok(())
/// # }
/// ```
pub fn walk<M: Machine>(init: M) -> Walk<M> {
	let state = init.clone();
	Walk {
		trace: Trace {
			init,
			events: Vec::new(),
		},
		state,
		checked: false,
		outputs: Vec::new(),
		spare: None,
		offered: Vec::new(),
	}
}

/// A cursor walking a machine through chosen events, as [`walk()`] starts one.
///
/// It takes exactly the steps a [`Checker`](crate::Checker) would: an event must be among
/// [`Machine::events`] and accepted by [`Machine::step`], and each step is checked against the
/// rules it [requires](crate::Commit::require), then [`Machine::transition`], then the
/// [invariant](Machine::invariant) of the state it reaches. The first call also checks the initial
/// state's invariant, and every call fails while that is broken. Only
/// [`check_quiet`](Walk::check_quiet) checks [`Machine::quiet`], so call it where a schedule ends in
/// a state meant to be quiet.
///
/// An event that fails leaves the state and trace as they were, so the walk can go on. Clone it to
/// try several continuations of one prefix.
pub struct Walk<M: Machine> {
	trace: Trace<M>,
	state: M,
	/// Whether the initial state's invariant is known to hold.
	checked: bool,
	outputs: Vec<String>,
	/// A leftover to build the next state in.
	spare: Option<M>,
	/// A buffer for the events `state` offers.
	offered: Vec<M::Event>,
}

impl<M: Machine> Walk<M> {
	/// Take `event`, returning the state it reaches.
	///
	/// # Panics
	///
	/// As [`run`](Walk::run).
	pub fn step(&mut self, event: M::Event) -> Result<&M, WalkError<M>> {
		self.run([event])
	}

	/// Take each of `events` in order up to the first that fails, returning the state reached.
	///
	/// # Panics
	///
	/// If the machine panics, such as by a `debug_assert!`, again with a `String` naming what
	/// panicked and the events taken to there, before the original message. A payload that is not a
	/// string is resumed after printing them.
	pub fn run(&mut self, events: impl IntoIterator<Item = M::Event>) -> Result<&M, WalkError<M>> {
		self.outputs.clear();
		self.check_init()?;
		for event in events {
			self.take(event)?;
		}
		Ok(&self.state)
	}

	/// Check that no event is enabled here and that [`Machine::quiet`] accepts stopping here.
	///
	/// # Panics
	///
	/// As [`run`](Walk::run).
	pub fn check_quiet(&mut self) -> Result<(), WalkError<M>> {
		self.check_init()?;
		self.offered.clear();
		blame(
			|| self.state.events(&mut self.offered),
			|| context("`events`", &self.trace.events, None),
		);
		for event in self.offered.drain(..) {
			let step = || Taken::new(&self.state, &event, &mut self.spare, None).is_ok();
			if blame(step, || context("`step`", &self.trace.events, Some(&event))) {
				return Err(WalkError::NotQuiet(Box::new(NotQuiet {
					taken: self.trace.events.len(),
					event,
				})));
			}
		}
		let quiet = blame(|| self.state.quiet(), || context("`quiet`", &self.trace.events, None));
		quiet.map_err(|rule| {
			let kind = ViolationKind::Quiet;
			self.violation(Breach { rule, kind }, None)
		})
	}

	/// The state reached, the initial state before the first step.
	pub fn state(&self) -> &M {
		&self.state
	}

	/// The state reached, consuming the walk.
	pub fn into_state(self) -> M {
		self.state
	}

	/// What the steps taken by the last [`step`](Walk::step) or [`run`](Walk::run)
	/// [emitted](crate::Commit::emit), formatted by `Debug`, in emission order. A step that fails
	/// adds none; replay a [violation](WalkError::violation) for the outputs of its last step.
	pub fn outputs(&self) -> &[String] {
		&self.outputs
	}

	/// The steps taken so far.
	pub fn taken(&self) -> usize {
		self.trace.events.len()
	}

	/// The path taken so far.
	pub fn trace(&self) -> Trace<M> {
		self.trace.clone()
	}

	/// The path taken so far, without cloning.
	pub fn as_trace(&self) -> &Trace<M> {
		&self.trace
	}

	/// The path taken, consuming the walk.
	pub fn into_trace(self) -> Trace<M> {
		self.trace
	}

	fn check_init(&mut self) -> Result<(), WalkError<M>> {
		if !self.checked {
			// No event was taken yet, so the trace is the initial state alone.
			let invariant = blame(
				|| self.trace.init.invariant(),
				|| context("`invariant`", &self.trace.events, None),
			);
			invariant.map_err(|rule| {
				let kind = ViolationKind::Invariant;
				self.violation(Breach { rule, kind }, None)
			})?;
			self.checked = true;
		}
		Ok(())
	}

	/// Take `event`, appending its outputs, or change nothing if it fails.
	fn take(&mut self, event: M::Event) -> Result<(), WalkError<M>> {
		let refusal = |event, offered| {
			WalkError::Disabled(Box::new(Refusal {
				step: self.trace.events.len() + 1,
				event,
				offered,
			}))
		};
		self.offered.clear();
		blame(
			|| self.state.events(&mut self.offered),
			|| context("`events`", &self.trace.events, None),
		);
		if !self.offered.contains(&event) {
			return Err(refusal(event, Some(std::mem::take(&mut self.offered))));
		}

		// Keep the successful prefix even if the caller catches a model panic.
		struct Pending<'a> {
			start: usize,
			outputs: &'a mut Vec<String>,
		}
		impl Drop for Pending<'_> {
			fn drop(&mut self) {
				self.outputs.truncate(self.start);
			}
		}
		let pending = Pending {
			start: self.outputs.len(),
			outputs: &mut self.outputs,
		};
		let step = blame(
			|| Taken::new(&self.state, &event, &mut self.spare, Some(pending.outputs)),
			|| context("`step`", &self.trace.events, Some(&event)),
		);
		let Ok(taken) = step else {
			return Err(refusal(event, None));
		};
		// A step that stays put reaches a state whose invariant already held.
		let step = blame(
			|| taken.breach(&self.state, &event),
			|| context("`transition`", &self.trace.events, Some(&event)),
		);
		let breach = step.or_else(|| {
			let invariant = || taken.next.map_or(Ok(()), M::invariant);
			// As a check names it, by the events to the state it is asked of.
			let to = || Vec::from_iter(self.trace.events.iter().chain([&event]));
			let rule = blame(invariant, || context("`invariant`", &to(), None)).err()?;
			let kind = ViolationKind::Invariant;
			Some(Breach { rule, kind })
		});
		let moved = taken.next.is_some();
		if let Some(breach) = breach {
			drop(pending);
			return Err(self.violation(breach, Some(event)));
		}
		if moved {
			std::mem::swap(&mut self.state, self.spare.as_mut().expect("the next state"));
		}
		self.trace.events.push(event);
		std::mem::forget(pending);
		Ok(())
	}

	/// The `breach` of a rule by the path so far and then `last`.
	fn violation(&self, breach: Breach, last: Option<M::Event>) -> WalkError<M> {
		let mut trace = self.trace.clone();
		trace.events.extend(last);
		WalkError::Violation(Box::new(breach.violation(trace, None)))
	}
}

/// A walk that goes on from the same state, with the same trace and outputs.
impl<M: Machine> Clone for Walk<M> {
	fn clone(&self) -> Self {
		Self {
			trace: self.trace.clone(),
			state: self.state.clone(),
			checked: self.checked,
			outputs: self.outputs.clone(),
			spare: None,
			offered: Vec::new(),
		}
	}
}

/// Why a [`Walk`] could not go on. Each payload is boxed, so a `Result` holding one stays small
/// however large the machine.
#[non_exhaustive]
#[derive(Clone, PartialEq, Eq)]
pub enum WalkError<M: Machine> {
	/// The event cannot happen in the state the walk is at.
	Disabled(Box<Refusal<M::Event>>),
	/// A rule is broken, by the last step of the trace or the state it reaches.
	Violation(Box<Violation<Trace<M>>>),
	/// [`check_quiet`](Walk::check_quiet) found an event still enabled.
	NotQuiet(Box<NotQuiet<M::Event>>),
}

impl<M: Machine> WalkError<M> {
	/// The broken rule, or `None` if no rule was broken.
	pub fn violation(&self) -> Option<&Violation<Trace<M>>> {
		match self {
			Self::Violation(violation) => Some(violation),
			Self::Disabled(_) | Self::NotQuiet(_) => None,
		}
	}

	/// Consume the error into its broken rule, or `None` if the event was refused or the state was
	/// not quiet.
	pub fn into_violation(self) -> Option<Violation<Trace<M>>> {
		match self {
			Self::Violation(violation) => Some(*violation),
			Self::Disabled(_) | Self::NotQuiet(_) => None,
		}
	}

	/// The refused event, or `None` if a rule was broken or an event remained enabled.
	pub fn refusal(&self) -> Option<&Refusal<M::Event>> {
		match self {
			Self::Disabled(refusal) => Some(refusal),
			Self::Violation(_) | Self::NotQuiet(_) => None,
		}
	}

	/// The event that remained enabled, or `None` if an event was refused or a rule was broken.
	pub fn not_quiet(&self) -> Option<&NotQuiet<M::Event>> {
		match self {
			Self::NotQuiet(not_quiet) => Some(not_quiet),
			Self::Disabled(_) | Self::Violation(_) => None,
		}
	}

	/// The broken rule's name, or `None` if no rule was broken.
	pub fn rule(&self) -> Option<&'static str> {
		self.violation().map(|violation| match &violation.rule {
			Cow::Borrowed(rule) => *rule,
			Cow::Owned(_) => unreachable!("walk checks only Machine rules"),
		})
	}
}

impl<M: Machine> fmt::Display for WalkError<M> {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		match self {
			Self::Disabled(refusal) => fmt::Display::fmt(refusal, f),
			Self::Violation(violation) => fmt::Display::fmt(violation, f),
			Self::NotQuiet(enabled) => fmt::Display::fmt(enabled, f),
		}
	}
}

/// The same text as `Display`.
impl<M: Machine> fmt::Debug for WalkError<M> {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		fmt::Display::fmt(self, f)
	}
}

impl<M: Machine> std::error::Error for WalkError<M> {}

/// An event a [`Walk`] was given that cannot happen where it is.
#[non_exhaustive]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Refusal<E> {
	/// The step the event would have been, the first being 1.
	pub step: usize,
	/// The event given.
	pub event: E,
	/// What [`Machine::events`] offers instead, or `None` where it offers the event but
	/// [`Machine::step`] refuses it.
	pub offered: Option<Vec<E>>,
}

impl<E: fmt::Debug> fmt::Display for Refusal<E> {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		let Self { step, event, offered } = self;
		match offered {
			Some(offered) => write!(f, "step {step}: `events` does not offer {event:?}, only {offered:?}"),
			None => write!(f, "step {step}: `step` refuses {event:?}"),
		}
	}
}

/// An event still enabled where a [`Walk`] was checked to be quiet.
#[non_exhaustive]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NotQuiet<E> {
	/// The steps taken to the state.
	pub taken: usize,
	/// The first event enabled there.
	pub event: E,
}

impl<E: fmt::Debug> fmt::Display for NotQuiet<E> {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		write!(f, "not quiet after {} steps: {:?} is enabled", self.taken, self.event)
	}
}
