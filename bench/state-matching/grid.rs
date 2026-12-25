//! Three counters stepping up to a limit: the smallest state with the widest levels, and no
//! cycle, so nearly all a check takes is klaw's own.

use klaw::{Disabled, Explore, Fair, Machine, Property};

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Grid {
	counts: [u8; 3],
	limit: u8,
}

impl Grid {
	pub fn new(limit: u8) -> Self {
		Self { counts: [0; 3], limit }
	}

	fn done(&self) -> bool {
		self.counts == [self.limit; 3]
	}
}

impl Machine for Grid {
	/// The counter to step.
	type Event = usize;
	type Output = ();

	fn step(&mut self, counter: usize, _: &mut Vec<()>) -> Result<(), Disabled> {
		if self.counts[counter] == self.limit {
			return Err(Disabled);
		}
		self.counts[counter] += 1;
		Ok(())
	}
}

impl Explore for Grid {
	fn events(&self, out: &mut Vec<usize>) {
		out.extend(0..3);
	}

	fn quiet(&self) -> Result<(), &'static str> {
		if self.done() { Ok(()) } else { Err("Stuck") }
	}
}

impl Fair for Grid {
	type Class = ();

	fn fairness(&self, _: &usize) -> Option<()> {
		Some(())
	}

	fn strong((): &()) -> bool {
		false
	}
}

/// One property of each kind, all of which hold.
pub fn properties() -> Vec<Property<Grid>> {
	vec![
		Property::eventually("Done", Grid::done),
		Property::settles("StaysDone", Grid::done),
		Property::leads_to("Leads", |grid| grid.counts[0] == 1, Grid::done),
		Property::steps_settle("Stops", |_, _| false),
	]
}
