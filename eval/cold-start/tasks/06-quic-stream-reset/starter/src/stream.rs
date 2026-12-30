use crate::flow::FlowControl;

/// A tiny send-side stream window. Reset is terminal, but acknowledgements already in flight may arrive.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Stream {
	flow: FlowControl,
	reset: bool,
}

impl Stream {
	pub fn new(credit: usize) -> Self {
		Self {
			flow: FlowControl::new(credit),
			reset: false,
		}
	}

	/// Queue bytes while credit is available. A reset stream must refuse new data.
	pub fn send(&mut self, bytes: usize) -> bool {
		self.flow.queue(bytes, self.reset)
	}

	/// Release bytes that were already queued, including after a reset.
	pub fn ack(&mut self, bytes: usize) -> bool {
		self.flow.ack(bytes)
	}

	/// Reset the stream. Bytes already queued may still be acknowledged.
	pub fn reset(&mut self) -> bool {
		if self.reset {
			return false;
		}
		self.reset = true;
		true
	}

	pub fn queued(&self) -> usize {
		self.flow.queued()
	}
	pub fn is_reset(&self) -> bool {
		self.reset
	}
}
