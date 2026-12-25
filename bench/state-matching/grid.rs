//! Three counters stepping up to limits that set how wide the levels get: the smallest state
//! with the widest levels, and no cycle, so nearly all a check takes is klaw's own.

use klaw::{Disabled, Fair, Fairness, Machine, Property, Step};

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Grid<const X: u16, const Y: u16, const Z: u16> {
	counts: [u16; 3],
}

impl<const X: u16, const Y: u16, const Z: u16> Grid<X, Y, Z> {
	const LIMITS: [u16; 3] = [X, Y, Z];

	pub fn new() -> Self {
		Self { counts: [0; 3] }
	}

	fn done(&self) -> bool {
		self.counts == Self::LIMITS
	}
}

impl<const X: u16, const Y: u16, const Z: u16> Machine for Grid<X, Y, Z> {
	/// The counter to step.
	type Event = usize;

	fn step(&self, counter: usize, cx: &mut Step<'_, Self>) -> Result<(), Disabled> {
		if self.counts[counter] == Self::LIMITS[counter] {
			return Err(Disabled);
		}
		cx.mutate().counts[counter] += 1;
		Ok(())
	}

	fn events(&self, out: &mut Vec<usize>) {
		out.extend(0..3);
	}

	fn quiet(&self) -> Result<(), &'static str> {
		if self.done() { Ok(()) } else { Err("Stuck") }
	}
}

impl<const X: u16, const Y: u16, const Z: u16> Fair for Grid<X, Y, Z> {
	type Class = ();

	fn fairness(&self, _: &usize, _: &Self, out: &mut Vec<Fairness>) {
		out.push(Fairness::Weak(()));
	}
}

/// One property of each kind, all of which hold.
pub fn properties<const X: u16, const Y: u16, const Z: u16>() -> Vec<Property<'static, Grid<X, Y, Z>>> {
	vec![
		Property::eventually("Done", Grid::<X, Y, Z>::done),
		Property::settles("StaysDone", Grid::<X, Y, Z>::done),
		Property::leads_to(
			"Leads",
			|grid: &Grid<X, Y, Z>| grid.counts[0] == 1,
			Grid::<X, Y, Z>::done,
		),
		Property::steps_settle("Stops", |_, _| false),
	]
}
