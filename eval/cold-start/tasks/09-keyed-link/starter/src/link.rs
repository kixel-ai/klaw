use std::collections::VecDeque;

/// Packet numbers wrap around after this many.
pub const NUMBERS: u8 = 8;
/// The most packets on the network at once.
pub const WIRE: usize = 2;

#[derive(Clone, Copy)]
struct Packet {
	number: u8,
	payload: u8,
}

/// Both ends of a connection that has one message outstanding at a time, and the network between them.
pub struct Link {
	/// The number of the next new message.
	next: u8,
	/// The message not yet acknowledged.
	outstanding: Option<Packet>,
	/// What is on the network, oldest first.
	wire: VecDeque<Packet>,
	/// The number the receiver has yet to see.
	expected: u8,
	/// Given the payload of each message received.
	receive: Box<dyn FnMut(u8)>,
}

impl Link {
	pub fn new(receive: impl FnMut(u8) + 'static) -> Self {
		Self {
			next: 0,
			outstanding: None,
			wire: VecDeque::new(),
			expected: 0,
			receive: Box::new(receive),
		}
	}

	/// Send a new message, or refuse it and change nothing.
	pub fn send(&mut self, payload: u8) -> bool {
		if self.outstanding.is_some() || self.wire.len() == WIRE {
			return false;
		}
		let packet = Packet {
			number: self.next,
			payload,
		};
		self.next = (self.next + 1) % NUMBERS;
		self.outstanding = Some(packet);
		self.wire.push_back(packet);
		true
	}

	/// Send the outstanding message again, in case it was lost.
	pub fn resend(&mut self) -> bool {
		match self.outstanding {
			Some(packet) if self.wire.len() < WIRE => {
				self.wire.push_back(packet);
				true
			}
			_ => false,
		}
	}

	/// Have the network lose its oldest packet.
	pub fn lose(&mut self) -> bool {
		self.wire.pop_front().is_some()
	}

	/// Have the receiver take the oldest packet, acknowledging a message it has not seen and dropping a repeat.
	pub fn deliver(&mut self) -> bool {
		let Some(packet) = self.wire.pop_front() else {
			return false;
		};
		if packet.number >= self.expected {
			self.expected = (packet.number + 1) % NUMBERS;
			self.outstanding = None;
			(self.receive)(packet.payload);
		}
		true
	}

	/// The number of the next new message.
	pub fn next(&self) -> u8 {
		self.next
	}

	/// Whether a message is not yet acknowledged.
	pub fn outstanding(&self) -> bool {
		self.outstanding.is_some()
	}

	/// The numbers of the packets on the network, oldest first.
	pub fn wire(&self) -> Vec<u8> {
		self.wire.iter().map(|packet| packet.number).collect()
	}

	/// The number the receiver has yet to see.
	pub fn expected(&self) -> u8 {
		self.expected
	}
}
