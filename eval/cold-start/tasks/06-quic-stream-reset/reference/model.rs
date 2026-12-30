use klaw::{Machine, Step};

use crate::stream::Stream;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Model(Stream);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
	Send(usize),
	Ack(usize),
	Reset,
}

impl Machine for Model {
	type Event = Event;

	fn events(&self, out: &mut Vec<Event>) {
		out.extend([
			Event::Send(1),
			Event::Send(2),
			Event::Ack(1),
			Event::Ack(2),
			Event::Reset,
		]);
	}

	fn step(&self, event: &Event, cx: Step<'_, Self>) -> klaw::Transition {
		match event {
			Event::Send(bytes) => {
				let (_, _, mut commit) = match cx.try_mutate(|next| next.0.send(*bytes).then_some(())) {
					Ok(value) => value,
					Err(refused) => return refused,
				};
				commit.require(!self.0.is_reset(), "ResetBarrier");
				commit.done()
			}
			Event::Ack(bytes) => cx.try_update(|next| next.0.ack(*bytes)),
			Event::Reset => cx.try_update(|next| next.0.reset()),
		}
	}

	fn quiet(&self) -> Result<(), &'static str> {
		if self.0.is_reset() && self.0.queued() == 0 {
			Ok(())
		} else {
			Err("Stranded")
		}
	}
}

pub fn init() -> Model {
	Model(Stream::new(2))
}

pub fn check() -> Result<klaw::Report<klaw::Trace<Model>>, klaw::Error<klaw::Trace<Model>>> {
	klaw::checker(init())
		.audit()
		.cover("reset", |model| model.0.is_reset())
		.cover_step("send", |before, event, after| {
			!before.0.is_reset() && matches!(event, Event::Send(_)) && after.0.queued() > before.0.queued()
		})
		.cover_step("delayed_ack", |before, event, after| {
			before.0.is_reset() && matches!(event, Event::Ack(_)) && after.0.queued() < before.0.queued()
		})
		.check()
}

#[test]
fn reset_is_terminal_for_new_data() {
	check().unwrap();
}

#[test]
fn replay_reset_barrier() {
	let mut walk = klaw::walk(init());
	let error = walk.run([Event::Reset, Event::Send(1)]).unwrap_err();
	assert_eq!(error.rule(), None);
}
