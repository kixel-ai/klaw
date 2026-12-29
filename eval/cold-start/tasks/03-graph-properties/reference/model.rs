use klaw::{Disabled, Machine, Property, Step};

use crate::connection::{Connection, Phase};

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Model(Connection);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
	Shutdown,
	Ack,
	Timeout,
	Abort,
}

impl Model {
	fn ended(&self) -> bool {
		matches!(self.0.phase(), Phase::Closed | Phase::Aborted)
	}
}

impl Machine for Model {
	type Event = Event;

	fn events(&self, out: &mut Vec<Event>) {
		out.extend([Event::Shutdown, Event::Ack, Event::Timeout, Event::Abort]);
	}

	fn step(&self, event: Event, cx: &mut Step<'_, Self>) -> Result<(), Disabled> {
		let mut next = self.clone();
		let applies = match event {
			Event::Shutdown => next.0.shutdown(),
			Event::Ack => next.0.on_ack(),
			Event::Timeout => next.0.on_timeout(),
			Event::Abort => next.0.abort(),
		};
		if !applies {
			return Err(Disabled);
		}
		cx.replace(next);
		Ok(())
	}

	fn quiet(&self) -> Result<(), &'static str> {
		if self.ended() { Ok(()) } else { Err("Stranded") }
	}
}

pub fn init() -> Model {
	Model(Connection::new())
}

/// Two timeouts open, the shutdown, two more timeouts, and the one that gives up.
pub const WORST: usize = 6;

fn is(phase: Phase) -> impl Fn(&Model) -> bool + Sync {
	move |model| model.0.phase() == phase
}

pub fn check() -> Result<klaw::Report<klaw::Trace<Model>>, klaw::Error<klaw::Trace<Model>>> {
	klaw::checker(init())
		.audit()
		.cover_quiet("closed", is(Phase::Closed))
		.cover_quiet("aborted", is(Phase::Aborted))
		.properties(&[
			Property::once("DrainedFirst", is(Phase::Closed), is(Phase::Draining)),
			Property::eventually_within("EndsInTime", WORST, Model::ended),
			Property::recoverable("CanEnd", Model::ended),
		])
}

#[test]
fn lifecycle() {
	check().unwrap();
}

#[test]
fn the_deadline_is_tight() {
	let error = klaw::checker(init())
		.properties(&[Property::eventually_within("EndsInTime", WORST - 1, Model::ended)])
		.unwrap_err();
	assert_eq!(error.rule(), Some("EndsInTime"));
}
