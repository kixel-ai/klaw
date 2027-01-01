/// The most values a reader can be behind.
pub const SLOTS: usize = 2;

/// A first-in, first-out queue of at most [`SLOTS`] values. A writer stores a value, then publishes it, and a reader sees
/// only what is published.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct Ring {
	slots: [u8; SLOTS],
	/// The next slot to read and to write, counted modulo twice the slots to tell a full ring from an empty one.
	head: usize,
	tail: usize,
	/// Whether the slot at `tail` holds a value not yet published.
	staged: bool,
}

impl Ring {
	/// Store `value` without showing it to readers, or refuse it and change nothing.
	pub fn write(&mut self, value: u8) -> bool {
		if self.staged {
			return false;
		}
		self.slots[self.tail % SLOTS] = value;
		self.staged = true;
		true
	}

	/// Show readers the stored value, or refuse and change nothing.
	pub fn publish(&mut self) -> bool {
		if !self.staged || self.len() == SLOTS {
			return false;
		}
		self.tail = (self.tail + 1) % (2 * SLOTS);
		self.staged = false;
		true
	}

	/// Take the oldest published value.
	pub fn read(&mut self) -> Option<u8> {
		if self.len() == 0 {
			return None;
		}
		let value = self.slots[self.head % SLOTS];
		self.head = (self.head + 1) % (2 * SLOTS);
		Some(value)
	}

	/// The published values, oldest first.
	pub fn published(&self) -> Vec<u8> {
		(0..self.len()).map(|i| self.slots[(self.head + i) % SLOTS]).collect()
	}

	fn len(&self) -> usize {
		(self.tail + 2 * SLOTS - self.head) % (2 * SLOTS)
	}
}
