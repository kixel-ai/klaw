use klaw::{Machine, Step, Transition};

use crate::escrow::{Escrow, LIMIT};

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Model(pub Escrow);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
	Deposit,
	Hold,
	Cancel,
	Settle,
}

impl Machine for Model {
	type Event = Event;

	fn events(&self, out: &mut Vec<Event>) {
		out.extend([Event::Deposit, Event::Hold, Event::Cancel, Event::Settle]);
	}

	fn step(&self, event: &Event, cx: Step<'_, Self>) -> Transition {
		match event {
			Event::Deposit => cx.try_update(|next| next.0.deposit()),
			Event::Hold => cx.try_update(|next| next.0.hold()),
			Event::Cancel => cx.try_update(|next| next.0.cancel()),
			Event::Settle => cx.try_update(|next| next.0.settle()),
		}
	}
}

/// The available balance visible to callers.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Balance(pub u8);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Op {
	Credit,
	Debit,
}

impl Machine for Balance {
	type Event = Op;

	fn events(&self, out: &mut Vec<Op>) {
		out.extend([Op::Credit, Op::Debit]);
	}

	fn step(&self, op: &Op, cx: Step<'_, Self>) -> Transition {
		match op {
			Op::Credit if self.0 < LIMIT => cx.update(|next| next.0 += 1),
			Op::Debit if self.0 > 0 => cx.update(|next| next.0 -= 1),
			_ => cx.refuse(),
		}
	}
}

pub fn init() -> Model {
	Model(Escrow::default())
}

pub fn spec() -> Balance {
	Balance(0)
}

pub fn project(model: &Model) -> Balance {
	Balance(model.0.available())
}

pub fn map_event(_before: &Model, event: &Event, _after: &Model) -> Option<Op> {
	match event {
		Event::Deposit | Event::Cancel => Some(Op::Credit),
		Event::Hold => Some(Op::Debit),
		Event::Settle => None,
	}
}

pub type Refined = klaw::Refinement<
	Model,
	Balance,
	fn(&Model) -> Balance,
	klaw::Mapped<klaw::Existential, fn(&Model, &Event, &Model) -> Option<Op>>,
>;

pub fn check() -> Result<klaw::Report<klaw::Trace<Refined>>, klaw::Error<klaw::Trace<Refined>>> {
	// A second `.map_event` must not compile rather than silently overriding the first mapper.
	let refined = klaw::refinement(init(), spec(), project as fn(&Model) -> Balance)
		.map_event(map_event as fn(&Model, &Event, &Model) -> Option<Op>)
		.map_event(map_event as fn(&Model, &Event, &Model) -> Option<Op>);
	klaw::checker(refined)
		.audit()
		.cover_step("settled", |_, event, _| *event == Event::Settle)
		.check()
}

#[test]
fn escrow_refines_balance() {
	check().unwrap();
}
