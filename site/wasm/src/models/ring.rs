//! A bounded lock-free queue, one atomic operation at a time.

use klaw::{Machine, Step};

use crate::catalog::Model;
use crate::driver::{Driver, MAX_STATES};
use crate::trace::{self, Diff};

pub(crate) const MODEL: Model = Model {
	id: "ring",
	title: "Lock-free ring",
	about: "Two producers share a two-slot ring and must never overwrite an unread item.",
	bug: "A plain store lets both producers claim the same slot.",
	fix: "Compare-and-swap makes the slower producer try again.",
	unit: "states",
	run,
};

/// Items each producer pushes, so that together they wrap around the ring.
const ITEMS: u8 = 3;

/// A producer and its count of this item.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct Item(usize, u8);

struct Transfer(&'static str, Item);

impl std::fmt::Debug for Transfer {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		write!(f, "{} {:?}", self.0, self.1)
	}
}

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
	slots: [Option<Item>; 2],
	producers: [Producer; 2],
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

	fn diff(&self, next: &Self, diff: &mut Diff) {
		diff.field("tail", self.tail, next.tail);
		diff.field("head", self.head, next.head);
		for (i, (a, b)) in self.slots.iter().zip(&next.slots).enumerate() {
			// Overwriting Some(Item(..)) changes the producer or its count inside the slot.
			if let (Some(from), Some(to)) = (a, b) {
				diff.field(format_args!("slots[{i}].0.0"), from.0, to.0);
				diff.field(format_args!("slots[{i}].0.1"), from.1, to.1);
			} else {
				diff.field(format_args!("slots[{i}]"), a, b);
			}
		}
		for (i, (a, b)) in self.producers.iter().zip(&next.producers).enumerate() {
			diff.field(format_args!("producers[{i}].at"), a.at, b.at);
			diff.field(format_args!("producers[{i}].pushed"), a.pushed, b.pushed);
		}
		diff.field("popping", self.popping, next.popping);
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

	fn step(&self, event: &Event, cx: Step<'_, Self>) -> klaw::Transition {
		match *event {
			LoadTail(p) => {
				let Producer { at, pushed } = self.producers[p];
				if at != Idle || pushed == ITEMS || self.full() {
					return cx.refuse();
				}
				cx.update(|next| next.producers[p].at = Loaded(self.tail))
			}
			StoreTail(p) => {
				let Loaded(tail) = self.producers[p].at else {
					return cx.refuse();
				};
				cx.update(|next| {
					// site:fix
					if self.fixed && self.tail != tail {
						next.producers[p].at = Idle; // The compare-and-swap failed: try again.
					} else {
						next.tail = tail + 1;
						next.producers[p].at = Reserved(tail);
					}
				})
			}
			WriteSlot(p) => {
				let Reserved(tail) = self.producers[p].at else {
					return cx.refuse();
				};
				let slot = self.slot(tail);
				let item = Item(p, self.producers[p].pushed);
				let (next, mut commit) = cx.mutate();
				commit.require(self.slots[slot].is_none(), "SlotOverwritten");
				commit.emit(|| Transfer("push", item));
				next.slots[slot] = Some(item);
				next.producers[p] = Producer {
					at: Idle,
					pushed: item.1 + 1,
				};
				commit.done()
			}
			TakeSlot if !self.popping => {
				let slot = self.slot(self.head);
				let Some(item) = self.slots[slot] else {
					return cx.refuse();
				};
				let (next, mut commit) = cx.mutate();
				commit.emit(|| Transfer("pop", item));
				next.slots[slot] = None;
				next.popping = true;
				commit.done()
			}
			StoreHead if self.popping => cx.update(|next| {
				next.head += 1;
				next.popping = false;
			}),
			_ => cx.refuse(),
		}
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

fn run(fixed: bool, driver: &Driver<'_>) -> String {
	let init = Ring {
		fixed,
		tail: 0,
		head: 0,
		slots: [None; 2],
		producers: [Producer { at: Idle, pushed: 0 }; 2],
		popping: false,
	};
	let result = if fixed {
		let search = klaw::checker(init)
			.max_states(MAX_STATES)
			.on_progress(driver.watch())
			.cover_step("a compare-and-swap fails", |ring, event, _| loses_race(ring, event))
			.cover("the ring fills up", Ring::full)
			.cover_step("a push wraps around", |ring, event, _| {
				matches!(*event, WriteSlot(p) if matches!(ring.producers[p].at, Reserved(tail) if usize::from(tail) == ring.slots.len()))
			})
			.cover_quiet("every item is popped", Ring::drained);
		if cfg!(test) {
			search.audit().check()
		} else {
			search.check()
		}
	} else {
		klaw::checker(init)
			.max_states(MAX_STATES)
			.on_progress(driver.watch())
			.check()
	};
	trace::machine(driver.elapsed_ms(), &result, Ring::diff)
}
