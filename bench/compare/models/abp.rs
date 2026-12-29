//! Independent links each running the alternating bit protocol over two lossy, bounded FIFO
//! channels: a cyclic workload, whose links interleave into a product state space.
//!
//! Each link's sender repeats its current message until the receiver's acknowledgment carries
//! the same bit, then sends the next. The environment may lose any message or acknowledgment
//! in flight, so receiving is only strongly fair: losses can disable it infinitely often, and
//! with weakly fair receives the receiver can starve. To check that the receiver keeps
//! advancing, klaw removes states enabling a starved strong class and splits any nonempty
//! remainder. The channels live on the heap, as a production machine's queues do, so cloning
//! a state allocates.

use klaw::{Disabled, Fair, Fairness, Machine};

/// How many messages the sender cycles through.
const DATA: u8 = 3;

/// A FIFO channel holding at most `C` items, on the heap.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Channel<T, const C: usize> {
	items: Vec<T>,
}

impl<T: Copy, const C: usize> Channel<T, C> {
	fn new() -> Self {
		Self { items: Vec::new() }
	}

	fn full(&self) -> bool {
		self.items.len() == C
	}
}

/// Both ends of one link and the channels between them, each holding up to `C` items.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Link<const C: usize> {
	/// The message the sender repeats, and its bit.
	sending: u8,
	send_bit: bool,
	/// The message the receiver waits for, and its bit.
	expect: u8,
	expect_bit: bool,
	/// Messages in flight: bit and data.
	messages: Channel<(bool, u8), C>,
	/// Acknowledgments in flight: the bit of the last message received.
	acks: Channel<bool, C>,
}

impl<const C: usize> Link<C> {
	fn new() -> Self {
		Self {
			sending: 0,
			send_bit: false,
			expect: 0,
			expect_bit: false,
			messages: Channel::new(),
			acks: Channel::new(),
		}
	}
}

/// `N` links, each channel holding up to `C` items.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Abp<const N: usize, const C: usize> {
	links: [Link<C>; N],
}

impl<const N: usize, const C: usize> Abp<N, C> {
	pub fn new() -> Self {
		Self {
			links: std::array::from_fn(|_| Link::new()),
		}
	}
}

/// An event on one link, by its index.
pub type Event = (usize, Step);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Step {
	Send,
	Receive,
	Ack,
	ReceiveAck,
	LoseMessage(usize),
	LoseAck(usize),
}

impl<const N: usize, const C: usize> Abp<N, C> {
	/// Take an event in the copy `next` gives, asked for only once the event is enabled, and
	/// return the rule it breaks, if any. Every checker compared steps through here.
	pub fn take<'a>(
		&'a self,
		(link, step): Event,
		next: impl FnOnce() -> &'a mut Self,
	) -> Result<Result<(), &'static str>, Disabled> {
		let from = &self.links[link];
		if !from.enables(step) {
			return Err(Disabled);
		}
		Ok(match next().links[link].take(step) {
			Some(data) if data != from.expect => Err("InOrder"),
			_ => Ok(()),
		})
	}
}

impl<const C: usize> Link<C> {
	fn enables(&self, step: Step) -> bool {
		match step {
			Step::Send => !self.messages.full(),
			Step::Receive => !self.messages.items.is_empty(),
			Step::Ack => !self.acks.full(),
			Step::ReceiveAck => !self.acks.items.is_empty(),
			Step::LoseMessage(index) => index < self.messages.items.len(),
			Step::LoseAck(index) => index < self.acks.items.len(),
		}
	}

	/// Take an enabled step, returning the message the receiver delivers, if any.
	fn take(&mut self, step: Step) -> Option<u8> {
		match step {
			Step::Send => self.messages.items.push((self.send_bit, self.sending)),
			Step::Receive => {
				let (bit, data) = self.messages.items.remove(0);
				if bit == self.expect_bit {
					self.expect = (self.expect + 1) % DATA;
					self.expect_bit = !bit;
					return Some(data);
				}
			}
			Step::Ack => self.acks.items.push(!self.expect_bit),
			Step::ReceiveAck => {
				if self.acks.items.remove(0) == self.send_bit {
					self.sending = (self.sending + 1) % DATA;
					self.send_bit = !self.send_bit;
				}
			}
			Step::LoseMessage(index) => {
				self.messages.items.remove(index);
			}
			Step::LoseAck(index) => {
				self.acks.items.remove(index);
			}
		}
		None
	}
}

impl<const N: usize, const C: usize> Machine for Abp<N, C> {
	type Event = Event;

	fn events(&self, out: &mut Vec<Event>) {
		for link in 0..N {
			// Every loss at every slot, most refused, as the channels are rarely full.
			let steps = [Step::Send, Step::Receive, Step::Ack, Step::ReceiveAck]
				.into_iter()
				.chain((0..C).flat_map(|i| [Step::LoseMessage(i), Step::LoseAck(i)]));
			out.extend(steps.map(|step| (link, step)));
		}
	}

	fn step(&self, event: &Event, cx: klaw::Step<'_, Self>) -> klaw::Transition {
		let mut next = None;
		let Ok(rule) = self.take(*event, || next.insert(self.clone())) else {
			return cx.refuse();
		};
		let mut commit = cx.replace(next.take().expect("an accepted event has a next state"));
		commit.rule(rule);
		commit.done()
	}
}

/// A class of events fairness covers, on the link it names.
pub type Class = (usize, Kind);

/// What a class of a link's events does.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
	Send,
	Ack,
	Receive,
	ReceiveAck,
}

impl<const N: usize, const C: usize> Fair for Abp<N, C> {
	type Class = Class;

	fn fairness(&self, &(link, step): &Event, _: &Self, out: &mut Vec<Fairness<Class>>) {
		out.push(match step {
			Step::Send => Fairness::Weak((link, Kind::Send)),
			Step::Ack => Fairness::Weak((link, Kind::Ack)),
			// Losses can disable a receive infinitely often, so only strong fairness makes it happen.
			Step::Receive => Fairness::Strong((link, Kind::Receive)),
			Step::ReceiveAck => Fairness::Strong((link, Kind::ReceiveAck)),
			Step::LoseMessage(_) | Step::LoseAck(_) => Fairness::Unfair,
		});
	}
}

/// The first link's receiver keeps advancing: each time it waits for the first message, it
/// gets it.
pub fn progress<const N: usize, const C: usize>() -> klaw::Property<'static, Abp<N, C>> {
	let expect = |s: &Abp<N, C>| s.links[0].expect;
	klaw::Property::leads_to("Progress", move |s| expect(s) == 0, move |s| expect(s) == 1)
}
