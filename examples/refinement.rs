//! Check a concrete protocol against a smaller abstract protocol.

use klaw::{Machine, Step, checker, refinement};

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Abstract(u8);

#[derive(Clone, Debug, PartialEq, Eq)]
enum Event {
	Advance,
}

impl Machine for Abstract {
	type Event = Event;

	fn events(&self, out: &mut Vec<Event>) {
		if self.0 < 2 {
			out.push(Event::Advance);
		}
	}

	fn step(&self, _: &Event, cx: Step<'_, Self>) -> klaw::Transition {
		if self.0 < 2 {
			cx.update(|next| next.0 += 1)
		} else {
			cx.refuse()
		}
	}

	fn quiet(&self) -> Result<(), &'static str> {
		if self.0 == 2 { Ok(()) } else { Err("Deadlock") }
	}
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Concrete {
	value: u8,
	prepared: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum ConcreteEvent {
	Prepare,
	Advance,
}

impl Machine for Concrete {
	type Event = ConcreteEvent;

	fn events(&self, out: &mut Vec<ConcreteEvent>) {
		out.extend([ConcreteEvent::Prepare, ConcreteEvent::Advance]);
	}

	fn step(&self, event: &ConcreteEvent, cx: Step<'_, Self>) -> klaw::Transition {
		match event {
			ConcreteEvent::Prepare if !self.prepared => cx.update(|next| next.prepared = true),
			ConcreteEvent::Advance if self.prepared && self.value < 2 => cx.update(|next| next.value += 1),
			_ => cx.refuse(),
		}
	}

	fn quiet(&self) -> Result<(), &'static str> {
		if self.prepared && self.value == 2 {
			Ok(())
		} else {
			Err("Deadlock")
		}
	}
}

fn project(concrete: &Concrete) -> Abstract {
	Abstract(concrete.value)
}

fn main() {
	let report = checker(refinement(
		Concrete {
			value: 0,
			prepared: false,
		},
		Abstract(0),
		project,
	))
	.audit()
	.check()
	.unwrap();
	assert_eq!(report.stats.quiet, 1);
}
