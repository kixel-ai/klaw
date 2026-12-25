/// Sends one message, numbering each try, until the peer acknowledges it.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Sender {
	/// The number of the next try, which only grows.
	next: u64,
	acked: bool,
}

impl Sender {
	pub fn new() -> Self {
		Self { next: 0, acked: false }
	}

	/// Send the message again, or for the first time, returning the try's number. `None` once it is acknowledged.
	pub fn send(&mut self) -> Option<u64> {
		if self.acked {
			return None;
		}
		let number = self.next;
		self.next += 1;
		Some(number)
	}

	/// The peer acknowledged the try numbered `number`. Every try carries the same message.
	pub fn on_ack(&mut self, number: u64) {
		if number + 1 == self.next {
			self.acked = true;
		}
	}

	/// The number the next try gets.
	pub fn next(&self) -> u64 {
		self.next
	}

	/// Whether the message is known to have arrived.
	pub fn is_acked(&self) -> bool {
		self.acked
	}
}

impl Default for Sender {
	fn default() -> Self {
		Self::new()
	}
}
