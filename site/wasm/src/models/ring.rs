//! A bounded lock-free queue, one atomic operation at a time.

use klaw::{Disabled, Machine, Step};
use klaw_trace::Flow;

use crate::catalog::{Choice, Knob, Model, Request};
use crate::driver::{Driver, MAX_STATES, stats};

pub(crate) const MODEL: Model = Model {
	id: "ring",
	title: "Lock-free ring buffer",
	about: "Producers push into a ring of slots without a lock: load the tail, reserve a slot by moving it, then write. Every step is one atomic operation, and any thread may run between two.",
	bug: "The tail moves by a plain store, so two producers reserve one slot.",
	fix: "The tail moves by compare-and-swap, so the slower producer tries again.",
	unit: "states",
	knobs: &[
		Knob {
			id: "producers",
			label: "Producers",
			options: &[Choice::new("2", "2"), Choice::new("3", "3")],
			when: &[],
		},
		Knob {
			id: "capacity",
			label: "Slots",
			options: &[Choice::new("2", "2"), Choice::new("4", "4")],
			when: &[],
		},
	],
	run,
};

/// Items each producer pushes, so that together they wrap around the ring.
const ITEMS: u8 = 3;

/// A producer and its count of this item.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct Item(usize, u8);

/// Where a thread is between its atomic operations.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum At {
	Idle,
	/// Loaded this tail.
	Loaded(u8),
	/// Moved the tail past this one, so its slot is reserved.
	Reserved(u8),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct Producer {
	at: At,
	pushed: u8,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Ring {
	fixed: bool,
	/// Items pushed and popped so far, whose slots are these modulo the ring's size.
	tail: u8,
	head: u8,
	slots: Vec<Option<Item>>,
	producers: Vec<Producer>,
	/// Whether the consumer emptied the head's slot, but has yet to move the head.
	popping: bool,
}

impl Ring {
	fn slot(&self, position: u8) -> usize {
		usize::from(position) % self.slots.len()
	}

	fn full(&self) -> bool {
		usize::from(self.tail.saturating_sub(self.head)) >= self.slots.len()
	}

	fn drained(&self) -> bool {
		self.producers.iter().all(|producer| producer.pushed == ITEMS) && self.head == self.tail
	}
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Event {
	LoadTail(usize),
	StoreTail(usize),
	WriteSlot(usize),
	TakeSlot,
	StoreHead,
}

use At::{Idle, Loaded, Reserved};
use Event::{LoadTail, StoreHead, StoreTail, TakeSlot, WriteSlot};

// site:start
impl Machine for Ring {
	type Event = Event;

	fn events(&self, out: &mut Vec<Event>) {
		for p in 0..self.producers.len() {
			out.extend([LoadTail(p), StoreTail(p), WriteSlot(p)]);
		}
		out.extend([TakeSlot, StoreHead]);
	}

	fn step(&self, event: Event, cx: &mut Step<'_, Self>) -> Result<(), Disabled> {
		match event {
			LoadTail(p) => {
				let Producer { at, pushed } = self.producers[p];
				if at != Idle || pushed == ITEMS || self.full() {
					return Err(Disabled);
				}
				cx.mutate().producers[p].at = Loaded(self.tail);
			}
			StoreTail(p) => {
				let Loaded(tail) = self.producers[p].at else {
					return Err(Disabled);
				};
				let next = cx.mutate();
				// site:fix
				if self.fixed && self.tail != tail {
					next.producers[p].at = Idle; // The compare-and-swap failed: try again.
				} else {
					next.tail = tail + 1;
					next.producers[p].at = Reserved(tail);
				}
			}
			WriteSlot(p) => {
				let Reserved(tail) = self.producers[p].at else {
					return Err(Disabled);
				};
				let slot = self.slot(tail);
				cx.require(self.slots[slot].is_none(), "SlotOverwritten");
				let item = Item(p, self.producers[p].pushed);
				cx.emit(|| format!("push {item:?}"));
				let next = cx.mutate();
				next.slots[slot] = Some(item);
				next.producers[p] = Producer {
					at: Idle,
					pushed: item.1 + 1,
				};
			}
			TakeSlot if !self.popping => {
				let slot = self.slot(self.head);
				let item = self.slots[slot].ok_or(Disabled)?;
				cx.emit(|| format!("pop {item:?}"));
				let next = cx.mutate();
				next.slots[slot] = None;
				next.popping = true;
			}
			StoreHead if self.popping => {
				let next = cx.mutate();
				next.head += 1;
				next.popping = false;
			}
			_ => return Err(Disabled),
		}
		Ok(())
	}

	fn quiet(&self) -> Result<(), &'static str> {
		if self.drained() { Ok(()) } else { Err("LostItem") }
	}
}
// site:end

/// Whether taking `event` in `ring` fails to move the tail, as it is no longer what was loaded.
fn loses_race(ring: &Ring, event: &Event) -> bool {
	matches!(*event, StoreTail(p) if ring.producers[p].at != Loaded(ring.tail))
}

fn flow(before: &Ring, event: &Event, _: &Ring) -> Vec<Flow> {
	let producer = |p: usize| format!("producer {p}");
	let (ring, consumer) = ("ring", "consumer");
	match *event {
		LoadTail(p) => vec![Flow::new(ring, producer(p), format!("tail is {}", before.tail))],
		StoreTail(p) => {
			let Loaded(tail) = before.producers[p].at else {
				return Vec::new();
			};
			let label = match before.fixed {
				true => format!("CAS tail {tail} to {}", tail + 1),
				false => format!("store tail {}", tail + 1),
			};
			let flow = Flow::new(producer(p), ring, label);
			vec![if before.fixed && loses_race(before, event) {
				flow.dropped()
			} else {
				flow
			}]
		}
		WriteSlot(p) => {
			let Reserved(tail) = before.producers[p].at else {
				return Vec::new();
			};
			vec![Flow::new(
				producer(p),
				ring,
				format!("write slot {}", before.slot(tail)),
			)]
		}
		TakeSlot => vec![Flow::new(
			ring,
			consumer,
			format!("take slot {}", before.slot(before.head)),
		)],
		StoreHead => vec![Flow::new(consumer, ring, format!("store head {}", before.head + 1))],
	}
}

fn run(request: &Request, driver: &Driver<'_>) -> String {
	let producers = request.number("producers");
	let init = Ring {
		fixed: request.fixed,
		tail: 0,
		head: 0,
		slots: vec![None; request.number("capacity").into()],
		producers: vec![Producer { at: Idle, pushed: 0 }; producers.into()],
		popping: false,
	};
	let mut search = klaw::checker(init).max_states(MAX_STATES).on_progress(driver.watch());
	if request.fixed {
		search = search
			.cover_step("a compare-and-swap fails", |ring, event, _| loses_race(ring, event))
			.cover("the ring fills up", Ring::full)
			.cover_step("a push wraps around", |ring, event, _| {
				matches!(*event, WriteSlot(p) if matches!(ring.producers[p].at, Reserved(tail) if usize::from(tail) == ring.slots.len()))
			})
			.cover_quiet("every item is popped", Ring::drained);
	}
	if cfg!(test) {
		search = search.audit();
	}
	let result = search.check();
	driver
		.finish(
			stats(&result, |report| report.stats),
			&result,
			"lock-free ring buffer",
			"exact",
		)
		.actors((0..producers).map(|p| format!("producer {p}")))
		.actors(["ring", "consumer"])
		.with_flow(flow)
		.to_json()
}
