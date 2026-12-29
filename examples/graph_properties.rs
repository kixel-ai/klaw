//! Rules about the past, step deadlines, and recovery, on a machine that says nothing of fairness.
//!
//! An invariant sees one state. These rules are about the paths between states, which
//! [`klaw::Checker::properties`] reads from the graph of any [`klaw::Machine`]. So the connection
//! below keeps no "was it ever drained" flag and no step counter, which would multiply its states.
//!
//! Run with `cargo run --example graph_properties`.

use klaw::{Disabled, Graph, Machine, Property, Step};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Phase {
	Open,
	/// Closing, once the peer acknowledges what was sent.
	Draining,
	/// Everything sent was acknowledged.
	Closed,
	/// The peer never acknowledged.
	Aborted,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Connection {
	phase: Phase,
	/// Retransmits left before giving up.
	retries: u8,
	/// The bug: an open connection may close at once, losing what was sent.
	skips_drain: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Event {
	Shutdown,
	Ack,
	Timeout,
}

impl Machine for Connection {
	type Event = Event;

	fn events(&self, out: &mut Vec<Event>) {
		out.extend([Event::Shutdown, Event::Ack, Event::Timeout]);
	}

	fn step(&self, event: Event, cx: &mut Step<'_, Self>) -> Result<(), Disabled> {
		match (self.phase, event) {
			(Phase::Open, Event::Shutdown) if self.skips_drain => cx.mutate().phase = Phase::Closed,
			(Phase::Open, Event::Shutdown) => cx.mutate().phase = Phase::Draining,
			(Phase::Draining, Event::Ack) => cx.mutate().phase = Phase::Closed,
			(Phase::Draining, Event::Timeout) if self.retries > 0 => cx.mutate().retries -= 1,
			(Phase::Draining, Event::Timeout) => cx.mutate().phase = Phase::Aborted,
			_ => return Err(Disabled),
		}
		Ok(())
	}

	fn quiet(&self) -> Result<(), &'static str> {
		if self.ended() { Ok(()) } else { Err("Deadlock") }
	}
}

impl Connection {
	const RETRIES: u8 = 2;

	fn new() -> Self {
		Self {
			phase: Phase::Open,
			retries: Self::RETRIES,
			skips_drain: false,
		}
	}

	fn ended(&self) -> bool {
		matches!(self.phase, Phase::Closed | Phase::Aborted)
	}
}

/// Whether a connection is in `phase`.
fn is(phase: Phase) -> impl Fn(&Connection) -> bool + Sync {
	move |c| c.phase == phase
}

/// The events of a shortest trace that breaks `property`.
fn breaks(init: Connection, property: Property<'_, Connection, Graph>) -> Vec<Event> {
	let violation = klaw::checker(init)
		.properties(&[property])
		.expect_err("the property is broken")
		.into_violation()
		.expect("a counterexample");
	// Unlike a liveness property, each is broken by a trace, never a cycle.
	assert!(!violation.is_lasso());
	println!("{violation}\n");
	violation.trace().events.clone()
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
	let ends_within = |steps| Property::eventually_within("Ends", steps, Connection::ended);
	let drained = || Property::once("Drained", is(Phase::Closed), is(Phase::Draining));
	let drain_ends = || Property::leads_to_within("DrainEnds", 3, is(Phase::Draining), Connection::ended);

	let stats = klaw::checker(Connection::new())
		.audit()
		.cover_quiet("aborted", is(Phase::Aborted))
		.properties(&[
			// Past: a connection closes only after it drained,
			drained(),
			// without ever aborting,
			Property::historically("NeverAborted", is(Phase::Closed), |c| c.phase != Phase::Aborted),
			// and without reopening since.
			Property::since(
				"NeverReopened",
				is(Phase::Closed),
				|c| c.phase != Phase::Open,
				is(Phase::Draining),
			),
			// Deadlines: every path ends, using up its retries at worst.
			ends_within(4),
			drain_ends(),
			// Recovery: some path to a clean close remains until the connection aborts.
			Property::can_reach("CanStillClose", |c| c.phase != Phase::Aborted, is(Phase::Closed)),
			Property::recoverable("CanEnd", Connection::ended),
		])?
		.stats;
	println!("every property holds over {} states\n", stats.distinct);

	// One step tighter, the deadline fails on the slowest path.
	let slowest = breaks(Connection::new(), ends_within(3));
	assert_eq!(slowest, [Event::Shutdown, Event::Timeout, Event::Timeout]);

	// An aborted connection never closes, so not every state can recover.
	let wedged = breaks(Connection::new(), Property::recoverable("CanClose", is(Phase::Closed)));
	assert_eq!(
		wedged,
		[Event::Shutdown, Event::Timeout, Event::Timeout, Event::Timeout]
	);

	// No single state shows the bug: `Closed` looks the same whether or not it drained first.
	let buggy = Connection {
		skips_drain: true,
		..Connection::new()
	};
	klaw::checker(buggy.clone()).check()?;
	// Skipping the drain also makes its deadline meaningless. No state starts the timer.
	let error = klaw::checker(buggy.clone()).properties(&[drain_ends()]).unwrap_err();
	assert_eq!(error.vacuous().unwrap().properties, ["DrainEnds"]);
	println!("{error}");
	assert_eq!(breaks(buggy, drained()), [Event::Shutdown]);
	Ok(())
}
