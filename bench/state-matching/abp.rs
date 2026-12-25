//! Independent links each running the alternating bit protocol over two lossy, bounded FIFO
//! channels: a cyclic workload, whose links interleave into a product state space.
//!
//! Each link's sender repeats its current message until the receiver's acknowledgment carries
//! the same bit, then sends the next. The environment may lose any message or acknowledgment
//! in flight, so receiving is only strongly fair: losses can disable it infinitely often, and
//! with weakly fair receives the receiver can starve. Checking that the receiver keeps
//! advancing removes the states enabling a starved class and splits what remains, 20 times
//! before the property holds. The channels live on the heap, as a production machine's queues
//! do, so cloning a state allocates.

use klaw::{Disabled, Explore, Fair, Fairness, Machine};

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

	fn push(&mut self, item: T) -> Result<(), Disabled> {
		if self.items.len() == C {
			return Err(Disabled);
		}
		self.items.push(item);
		Ok(())
	}

	fn remove(&mut self, index: usize) -> Result<T, Disabled> {
		if index >= self.items.len() {
			return Err(Disabled);
		}
		Ok(self.items.remove(index))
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

impl<const N: usize, const C: usize> Machine for Abp<N, C> {
	type Event = Event;
	/// Each message a receiver delivers.
	type Output = u8;

	fn step(&mut self, (link, step): Event, out: &mut Vec<u8>) -> Result<(), Disabled> {
		self.links[link].step(step, out)
	}
}

impl<const C: usize> Link<C> {
	fn step(&mut self, step: Step, out: &mut Vec<u8>) -> Result<(), Disabled> {
		match step {
			Step::Send => self.messages.push((self.send_bit, self.sending))?,
			Step::Receive => {
				let (bit, data) = self.messages.remove(0)?;
				if bit == self.expect_bit {
					out.push(data);
					self.expect = (self.expect + 1) % DATA;
					self.expect_bit = !bit;
				}
			}
			Step::Ack => self.acks.push(!self.expect_bit)?,
			Step::ReceiveAck => {
				if self.acks.remove(0)? == self.send_bit {
					self.sending = (self.sending + 1) % DATA;
					self.send_bit = !self.send_bit;
				}
			}
			Step::LoseMessage(index) => {
				self.messages.remove(index)?;
			}
			Step::LoseAck(index) => {
				self.acks.remove(index)?;
			}
		}
		Ok(())
	}
}

impl<const N: usize, const C: usize> Explore for Abp<N, C> {
	fn events(&self, out: &mut Vec<Event>) {
		for link in 0..N {
			// Every loss at every slot, most refused, as the channels are rarely full.
			let steps = [Step::Send, Step::Receive, Step::Ack, Step::ReceiveAck]
				.into_iter()
				.chain((0..C).flat_map(|i| [Step::LoseMessage(i), Step::LoseAck(i)]));
			out.extend(steps.map(|step| (link, step)));
		}
	}

	fn transition(&self, &(link, _): &Event, _: &Self, out: &[u8]) -> Result<(), &'static str> {
		if out.iter().all(|&data| data == self.links[link].expect) {
			Ok(())
		} else {
			Err("InOrder")
		}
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

	fn fairness(&self, &(link, step): &Event) -> Fairness<Class> {
		match step {
			Step::Send => Fairness::Weak((link, Kind::Send)),
			Step::Ack => Fairness::Weak((link, Kind::Ack)),
			// Losses can disable a receive infinitely often, so only strong fairness makes it happen.
			Step::Receive => Fairness::Strong((link, Kind::Receive)),
			Step::ReceiveAck => Fairness::Strong((link, Kind::ReceiveAck)),
			Step::LoseMessage(_) | Step::LoseAck(_) => Fairness::Unfair,
		}
	}
}

/// The first link's receiver keeps advancing: each time it waits for the first message, it
/// gets it.
pub fn progress<const N: usize, const C: usize>() -> klaw::Property<'static, Abp<N, C>> {
	let expect = |s: &Abp<N, C>| s.links[0].expect;
	klaw::Property::leads_to("Progress", move |s| expect(s) == 0, move |s| expect(s) == 1)
}
