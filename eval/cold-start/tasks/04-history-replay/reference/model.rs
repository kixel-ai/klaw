use std::num::NonZeroUsize;

use klaw::{Disabled, History, ReplayCx};

use crate::outbox::Outbox;

const WINDOW: usize = 2;

pub struct Model {
	pub sends: Option<usize>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
	Send(usize),
	Deliver,
}

#[derive(Default)]
pub struct Seen {
	sent: usize,
	delivered: usize,
}

impl History for Model {
	type Event = Event;
	type Observation = Seen;

	fn events(&self, _: &[Event], seen: &Seen, out: &mut Vec<Event>) {
		if self.sends.is_none_or(|sends| seen.sent < sends) {
			out.extend([Event::Send(1), Event::Send(2)]);
		}
		if seen.delivered < seen.sent {
			out.push(Event::Deliver);
		}
	}

	fn replay(&self, history: &[Event], cx: &mut ReplayCx) -> Result<Seen, Disabled> {
		let mut outbox = Outbox::new(WINDOW);
		let mut seen = Seen::default();
		for event in history {
			match event {
				Event::Send(size) => {
					outbox.send(*size).map_err(|_| Disabled)?;
					seen.sent += 1;
				}
				Event::Deliver => {
					let frame = outbox.deliver().ok_or(Disabled)?;
					cx.require(frame.number == seen.delivered, "Reordered");
					seen.delivered += 1;
				}
			}
			cx.require(outbox.in_flight() <= WINDOW, "OverWindow");
		}
		Ok(seen)
	}

	fn quiet(&self, seen: &Seen) -> Result<(), &'static str> {
		if seen.delivered == seen.sent {
			Ok(())
		} else {
			Err("Lost")
		}
	}
}

type Checked = Result<klaw::history::Report<Event>, klaw::Error<Vec<Event>>>;

pub fn check() -> Checked {
	klaw::history(Model { sends: Some(3) })
		.max_depth(6)
		.audit()
		.cover_quiet("drained", |_, seen| seen.delivered == 3)
		.check()
}

pub fn endless() -> Checked {
	klaw::history(Model { sends: None })
		.up_to(5)
		.threads(NonZeroUsize::new(4).unwrap())
		.check()
}

#[test]
fn three_frames() {
	assert!(check().unwrap().witness("drained").is_some());
}

#[test]
fn endless_prefix() {
	assert_eq!(endless().unwrap().stats.quiet, 0);
}
