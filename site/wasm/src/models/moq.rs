//! Stream credit as MoQ spends it. A small model shows how a late `STOP_SENDING` can mint credit.

use klaw::{Disabled, Machine, Step};

use crate::catalog::Model;
use crate::driver::{Driver, MAX_STATES};
use crate::trace::{self, Diff};

pub(crate) const MODEL: Model = Model {
	id: "moq",
	title: "MoQ stream credit",
	about: "The publisher has one stream credit, so it can send only one group at a time.",
	bug: "A late STOP_SENDING returns the same credit twice.",
	fix: "Only the event that closes the stream returns credit.",
	unit: "states",
	run,
};

/// Streams the subscriber lets the publisher have open at once.
const MAX_STREAMS: u8 = 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Phase {
	/// Waiting for a stream.
	Waiting,
	Streaming,
	Delivered,
}

/// A `STOP_SENDING` on its way to the publisher.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Stop {
	/// For the stream that is open.
	InTime,
	/// For a stream that has ended since.
	Late,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct Group {
	phase: Phase,
	stop: Option<Stop>,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Session {
	fixed: bool,
	credit: u8,
	groups: [Group; 3],
}

impl Session {
	fn new(fixed: bool) -> Self {
		let group = Group {
			phase: Phase::Waiting,
			stop: None,
		};
		Self {
			fixed,
			credit: MAX_STREAMS,
			groups: [group; 3],
		}
	}

	fn delivered(&self) -> bool {
		self.groups.iter().all(|group| group.phase == Phase::Delivered)
	}

	fn diff(&self, next: &Self, diff: &mut Diff) {
		diff.field("credit", self.credit, next.credit);
		for (i, (a, b)) in self.groups.iter().zip(&next.groups).enumerate() {
			diff.field(format_args!("groups[{i}].phase"), a.phase, b.phase);
			match (a.stop, b.stop) {
				(Some(from), Some(to)) => diff.field(format_args!("groups[{i}].stop.0"), from, to),
				_ => diff.field(format_args!("groups[{i}].stop"), a.stop, b.stop),
			}
		}
	}
}

/// Something that happens to a group, by its index.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Event {
	OpenStream(usize),
	Deliver(usize),
	ResetStream(usize),
	SendStop(usize),
	ReceiveStop(usize),
}

use Event::{Deliver, OpenStream, ReceiveStop, ResetStream, SendStop};
use Phase::{Delivered, Streaming, Waiting};
use Stop::{InTime, Late};

// site:start
impl Machine for Session {
	type Event = Event;

	fn events(&self, out: &mut Vec<Event>) {
		for g in 0..self.groups.len() {
			out.extend([OpenStream(g), Deliver(g), ResetStream(g)]);
			out.extend([SendStop(g), ReceiveStop(g)]);
		}
	}

	fn step(&self, event: Event, cx: &mut Step<'_, Self>) -> Result<(), Disabled> {
		let (OpenStream(g) | Deliver(g) | ResetStream(g) | SendStop(g) | ReceiveStop(g)) = event;
		let Group { phase, stop } = self.groups[g];
		match event {
			OpenStream(_) if phase == Waiting && self.credit > 0 => {
				let next = cx.mutate();
				next.credit -= 1;
				next.groups[g].phase = Streaming;
			}
			// Either ends the stream, so a STOP_SENDING on its way is late.
			Deliver(_) | ResetStream(_) if phase == Streaming => {
				let next = cx.mutate();
				next.credit += 1;
				next.groups[g] = Group {
					phase: if event == Deliver(g) { Delivered } else { Waiting },
					stop: stop.map(|_| Late),
				};
			}
			SendStop(_) if phase == Streaming && stop.is_none() => {
				cx.mutate().groups[g].stop = Some(InTime);
			}
			ReceiveStop(_) if stop.is_some() => {
				let next = cx.mutate();
				next.groups[g].stop = None;
				if stop == Some(InTime) {
					next.groups[g].phase = Waiting;
				}
				// site:fix
				if stop == Some(InTime) || !self.fixed {
					next.credit += 1;
				}
			}
			_ => return Err(Disabled),
		}
		Ok(())
	}

	fn invariant(&self) -> Result<(), &'static str> {
		let open = self.groups.iter().filter(|group| group.phase == Streaming);
		if open.count() > MAX_STREAMS as usize {
			Err("WithinCredit")
		} else {
			Ok(())
		}
	}

	fn quiet(&self) -> Result<(), &'static str> {
		if self.delivered() { Ok(()) } else { Err("Deadlock") }
	}
}
// site:end

fn run(fixed: bool, driver: &Driver<'_>) -> String {
	let init = Session::new(fixed);
	let mut search = klaw::checker(init).max_states(MAX_STATES).on_progress(driver.watch());
	if fixed {
		search = search
			.cover_quiet("every group arrives", Session::delivered)
			.cover_step(
				"a late STOP_SENDING",
				|session, event, _| matches!(*event, ReceiveStop(g) if session.groups[g].stop == Some(Late)),
			);
	}
	// With the bug, credit grows without end past the first broken rule, where an audit goes on.
	let result = if cfg!(test) && fixed {
		search.audit().check()
	} else {
		search.check()
	};
	trace::machine(driver.elapsed_ms(), &result, Session::diff)
}
