use std::num::NonZeroUsize;

use klaw::{History, HistoryStep, Rules, Transition};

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

pub struct Seen {
	outbox: Outbox,
	sent: usize,
	delivered: usize,
}

impl History for Model {
	type Event = Event;
	type State = Seen;

	fn init(&self, _: &mut Rules) -> Seen {
		Seen {
			outbox: Outbox::new(WINDOW),
			sent: 0,
			delivered: 0,
		}
	}

	fn events(&self, _: &[Event], seen: &Seen, out: &mut Vec<Event>) {
		if self.sends.is_none_or(|sends| seen.sent < sends) {
			out.extend([Event::Send(1), Event::Send(2)]);
		}
		if seen.delivered < seen.sent {
			out.push(Event::Deliver);
		}
	}

	fn step(&self, mut state: Seen, event: &Event, cx: HistoryStep<'_, Seen>) -> Transition {
		match event {
			Event::Send(size) => {
				if state.outbox.send(*size).is_err() {
					return cx.refuse();
				}
				state.sent += 1;
			}
			Event::Deliver => {
				let Some(frame) = state.outbox.deliver() else {
					return cx.refuse();
				};
				if frame.number != state.delivered {
					let (state, mut commit) = cx.commit(state);
					commit.require(false, "Reordered");
					return commit.done();
				}
				state.delivered += 1;
			}
		}
		let (state, mut commit) = cx.commit(state);
		commit.require(state.outbox.in_flight() <= WINDOW, "OverWindow");
		commit.done()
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
