use klaw::{Disabled, Machine, Step};

use crate::queue::{Queue, Token};

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Model {
	queue: Queue,
	tokens: [Option<Token>; 2],
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
	Acquire(usize),
	Expire,
	Complete(usize),
}

impl Machine for Model {
	type Event = Event;

	fn events(&self, out: &mut Vec<Event>) {
		out.push(Event::Expire);
		for worker in 0..self.tokens.len() {
			out.extend([Event::Acquire(worker), Event::Complete(worker)]);
		}
	}

	fn step(&self, event: Event, cx: &mut Step<'_, Self>) -> Result<(), Disabled> {
		// Only trying tells whether the queue refuses, so try on a copy.
		let mut next = self.clone();
		match event {
			Event::Acquire(worker) if self.tokens[worker].is_none() => {
				next.tokens[worker] = Some(next.queue.acquire(worker).ok_or(Disabled)?);
			}
			Event::Expire if next.queue.expire() => {}
			Event::Complete(worker) => {
				let token = next.tokens[worker].take().ok_or(Disabled)?;
				let accepted = next.queue.complete(token);
				cx.require(accepted || next.queue.holder() == self.queue.holder(), "LeaseStolen");
			}
			_ => return Err(Disabled),
		}
		cx.replace(next);
		Ok(())
	}

	fn quiet(&self) -> Result<(), &'static str> {
		let mut queue = self.queue.clone();
		let spent = queue.is_done() || queue.acquire(0).is_none();
		if spent && self.queue.holder().is_none() {
			Ok(())
		} else {
			Err("Stranded")
		}
	}
}

pub fn init() -> Model {
	Model {
		queue: Queue::new(3),
		tokens: [None; 2],
	}
}

pub fn check() -> Result<klaw::Report<klaw::Trace<Model>>, klaw::Error<klaw::Trace<Model>>> {
	klaw::checker(init())
		.audit()
		.cover("done", |model| model.queue.is_done())
		.cover_step("stale", |before, event, after| match event {
			Event::Complete(worker) => {
				before.queue.holder().is_some_and(|holder| holder != *worker) && !after.queue.is_done()
			}
			_ => false,
		})
		.check()
}

#[test]
fn only_its_worker_ends_a_lease() {
	let report = check().unwrap();
	assert_eq!(report.witness("stale").unwrap().events.len(), 4);
}

#[test]
fn stale_completion_keeps_the_new_lease() {
	let mut walk = klaw::walk(init());
	walk.run([Event::Acquire(0), Event::Expire, Event::Acquire(1), Event::Complete(0)])
		.unwrap();
	assert_eq!(walk.state().queue.holder(), Some(1));
}
