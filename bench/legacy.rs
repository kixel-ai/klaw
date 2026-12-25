//! The traits the pinned models were written against, a machine that steps in place apart from the
//! environment offering its events, and what runs them on this checkout's klaw.

use std::fmt;
use std::hash::Hash;

pub use klaw::Disabled;

/// A machine stepping in place, which a refusal leaves unchanged.
pub trait Machine: Clone + Eq + Hash {
	type Event: Clone + fmt::Debug;
	type Output: fmt::Debug;

	fn step(&mut self, event: Self::Event, out: &mut Vec<Self::Output>) -> Result<(), Disabled>;

	fn invariant(&self) -> Result<(), &'static str> {
		Ok(())
	}
}

/// A machine composed with its environment.
pub trait Explore: Machine {
	fn events(&self, out: &mut Vec<Self::Event>);

	fn transition(&self, _next: &Self) -> Result<(), &'static str> {
		Ok(())
	}

	fn quiet(&self) -> Result<(), &'static str> {
		Ok(())
	}
}

/// A pinned model as klaw steps it. Only taking an event tells whether the model refuses it, so
/// each offered event costs a clone.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Legacy<M>(pub M);

impl<M: Explore> klaw::Machine for Legacy<M> {
	type Event = M::Event;

	fn events(&self, out: &mut Vec<M::Event>) {
		self.0.events(out);
	}

	fn step(&self, event: M::Event, cx: &mut klaw::Step<'_, Self>) -> Result<(), Disabled> {
		let mut next = self.0.clone();
		let mut outputs = Vec::new();
		next.step(event, &mut outputs)?;
		cx.replace(Self(next));
		for output in outputs {
			cx.emit(|| output);
		}
		Ok(())
	}

	fn invariant(&self) -> Result<(), &'static str> {
		self.0.invariant()
	}

	fn transition(&self, _: &M::Event, next: &Self) -> Result<(), &'static str> {
		self.0.transition(&next.0)
	}

	fn quiet(&self) -> Result<(), &'static str> {
		self.0.quiet()
	}
}
