use std::cell::Cell;
use std::rc::Rc;

use klaw::{History, HistoryStep, Rules, Transition};

use crate::link::{Link, NUMBERS};

pub struct Model;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
	Send,
	Resend,
	Lose,
	Deliver,
}

pub struct State {
	link: Link,
	sent: usize,
	received: Rc<Cell<usize>>,
}

impl History for Model {
	type Event = Event;
	type State = State;

	fn init(&self, _: &mut Rules) -> State {
		let received = Rc::new(Cell::new(0));
		let count = received.clone();
		State {
			link: Link::new(move |_| count.set(count.get() + 1)),
			sent: 0,
			received,
		}
	}

	fn events(&self, _: &[Event], _: &State, out: &mut Vec<Event>) {
		out.extend([Event::Send, Event::Resend, Event::Lose, Event::Deliver]);
	}

	fn step(&self, mut state: State, event: &Event, cx: HistoryStep<'_, State>) -> Transition {
		let taken = match event {
			Event::Send => state.link.send(0),
			Event::Resend => state.link.resend(),
			Event::Lose => state.link.lose(),
			Event::Deliver => state.link.deliver(),
		};
		if !taken {
			return cx.refuse();
		}
		state.sent += usize::from(*event == Event::Send);
		cx.accept(state)
	}

	fn invariant(&self, state: &State) -> Result<(), &'static str> {
		if state.received.get() <= state.sent {
			Ok(())
		} else {
			Err("Duplicated")
		}
	}
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Key {
	/// Each number is its distance from the one expected, since only their order matters.
	next: u8,
	outstanding: bool,
	wire: Vec<u8>,
	/// The rule compares two counts that grow forever, so only their difference can be kept.
	missing: isize,
}

pub fn key(state: &State) -> Key {
	let distance = |number: u8| (number + NUMBERS - state.link.expected()) % NUMBERS;
	Key {
		next: distance(state.link.next()),
		outstanding: state.link.outstanding(),
		wire: state.link.wire().into_iter().map(distance).collect(),
		missing: state.sent as isize - state.received.get() as isize,
	}
}

pub fn check() -> Result<klaw::Report<Vec<Event>>, klaw::Error<Vec<Event>>> {
	klaw::history(Model)
		.up_to(24)
		.key(key)
		.audit_merges()
		.cover("wrapping", |_, state| state.link.wire().contains(&(NUMBERS - 1)))
		.check()
}

#[test]
fn delivered_once() {
	check().unwrap();
}

#[test]
fn key_is_sound() {
	klaw::history(Model).up_to(8).key(key).audit().check().unwrap();
}
