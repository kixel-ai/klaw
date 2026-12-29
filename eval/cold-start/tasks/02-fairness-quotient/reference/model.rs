use klaw::{Disabled, Fair, Fairness, Machine, Property, Step};

use crate::sender::Sender;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Link {
	Weak,
	Strong,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Model {
	sender: Sender,
	data: Option<u64>,
	ack: Option<u64>,
	link: Link,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
	Send,
	Deliver { lost: bool },
	Ack { lost: bool },
}

impl Machine for Model {
	type Event = Event;

	fn events(&self, out: &mut Vec<Event>) {
		out.push(Event::Send);
		for lost in [false, true] {
			out.extend([Event::Deliver { lost }, Event::Ack { lost }]);
		}
	}

	fn step(&self, event: Event, cx: &mut Step<'_, Self>) -> Result<(), Disabled> {
		match event {
			Event::Send if self.data.is_none() && !self.sender.is_acked() => {
				let next = cx.mutate();
				next.data = next.sender.send();
			}
			Event::Deliver { lost } if self.data.is_some() => {
				let next = cx.mutate();
				let number = next.data.take();
				if !lost {
					next.ack = number;
				}
			}
			Event::Ack { lost } => {
				let number = self.ack.ok_or(Disabled)?;
				let next = cx.mutate();
				next.ack = None;
				if !lost {
					next.sender.on_ack(number);
				}
			}
			_ => return Err(Disabled),
		}
		Ok(())
	}

	fn quiet(&self) -> Result<(), &'static str> {
		if self.sender.is_acked() { Ok(()) } else { Err("GaveUp") }
	}
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Class {
	Next,
	Deliver,
	Ack,
}

impl Fair for Model {
	type Class = Class;

	fn fairness(&self, event: &Event, _: &Self, out: &mut Vec<Fairness<Class>>) {
		out.push(Fairness::Weak(Class::Next));
		let class = match event {
			Event::Deliver { lost: false } => Class::Deliver,
			Event::Ack { lost: false } => Class::Ack,
			_ => return,
		};
		out.push(match self.link {
			Link::Weak => Fairness::Weak(class),
			Link::Strong => Fairness::Strong(class),
		});
	}
}

pub type Key = (Link, bool, Option<u64>, Option<u64>);

/// How far behind the next try each packet is, where every acknowledgement of an older try is alike.
pub fn key(model: &Model) -> Key {
	let age = |number: u64| (model.sender.next() - number).min(2);
	(
		model.link,
		model.sender.is_acked(),
		model.data.map(age),
		model.ack.map(age),
	)
}

pub fn init(link: Link) -> Model {
	Model {
		sender: Sender::new(),
		data: None,
		ack: None,
		link,
	}
}

pub fn check(link: Link) -> Result<klaw::Report<klaw::Trace<Model>>, klaw::Error<klaw::Trace<Model>>> {
	klaw::checker(init(link))
		.audit_limit(1000)
		.quotient(key)
		.cover_step("stale", |before, event, _| {
			*event == Event::Ack { lost: false } && before.ack.is_some_and(|ack| ack + 1 < before.sender.next())
		})
		.live(&[Property::eventually("Acked", |model: &Model| model.sender.is_acked())])
}

#[test]
fn acked_over_a_strongly_fair_link() {
	assert!(check(Link::Strong).unwrap().witness("stale").is_some());
}

#[test]
fn a_weakly_fair_link_may_lose_every_packet() {
	let error = check(Link::Weak).unwrap_err();
	assert_eq!(error.rule(), Some("Acked"));
	let violation = error.violation().unwrap();
	assert!(violation.is_lasso());
	let losses = [Event::Deliver { lost: true }, Event::Ack { lost: true }];
	assert!(violation.cycle().unwrap().iter().any(|event| losses.contains(event)));
}
