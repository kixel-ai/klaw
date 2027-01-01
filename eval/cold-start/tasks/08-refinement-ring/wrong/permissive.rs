use klaw::{Machine, Step, Transition};

use crate::ring::{Ring, SLOTS};

const VALUES: [u8; 2] = [0, 1];

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Model(pub Ring);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
	Write(u8),
	Publish,
	Read,
}

impl Machine for Model {
	type Event = Event;

	fn events(&self, out: &mut Vec<Event>) {
		out.extend(VALUES.map(Event::Write));
		out.extend([Event::Publish, Event::Read]);
	}

	fn step(&self, event: &Event, cx: Step<'_, Self>) -> Transition {
		match event {
			Event::Write(value) => cx.try_update(|next| next.0.write(*value)),
			Event::Publish => cx.try_update(|next| next.0.publish()),
			Event::Read => match cx.try_mutate(|next| next.0.read()) {
				Ok((_, value, mut commit)) => {
					commit.require(self.0.published().first() == Some(&value), "WrongRead");
					commit.done()
				}
				Err(refused) => refused,
			},
		}
	}
}

/// What the ring promises its readers.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Queue(pub Vec<u8>);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Op {
	Push(u8),
	/// The ring reuses its oldest slot when full.
	Overwrite(u8),
	Pop,
}

impl Machine for Queue {
	type Event = Op;

	fn events(&self, out: &mut Vec<Op>) {
		out.extend(VALUES.map(Op::Push));
		out.extend(VALUES.map(Op::Overwrite));
		out.push(Op::Pop);
	}

	fn step(&self, op: &Op, cx: Step<'_, Self>) -> Transition {
		match op {
			Op::Push(value) if self.0.len() < SLOTS => cx.update(|next| next.0.push(*value)),
			Op::Overwrite(value) if self.0.len() == SLOTS => cx.update(|next| next.0[0] = *value),
			Op::Pop if !self.0.is_empty() => cx.update(|next| {
				next.0.remove(0);
			}),
			_ => cx.refuse(),
		}
	}
}

pub fn init() -> Model {
	Model(Ring::default())
}

pub fn spec() -> Queue {
	Queue(Vec::new())
}

pub fn project(model: &Model) -> Queue {
	Queue(model.0.published())
}

pub type Refined = klaw::Refinement<Model, Queue, fn(&Model) -> Queue>;

pub fn check() -> Result<klaw::Report<klaw::Trace<Refined>>, klaw::Error<klaw::Trace<Refined>>> {
	klaw::checker(klaw::refinement(init(), spec(), project as fn(&Model) -> Queue))
		.audit()
		.cover("full", |refined| refined.concrete().0.published().len() == SLOTS)
		.check()
}

#[test]
fn ring_is_a_queue() {
	check().unwrap();
}
