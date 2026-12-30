#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct FlowControl {
	credit: usize,
	queued: usize,
}

impl FlowControl {
	pub fn new(credit: usize) -> Self {
		Self { credit, queued: 0 }
	}

	pub fn queue(&mut self, bytes: usize, reset: bool) -> bool {
		if (reset && self.credit == 0) || self.credit < bytes {
			return false;
		}
		self.credit -= bytes;
		self.queued += bytes;
		true
	}

	pub fn ack(&mut self, bytes: usize) -> bool {
		if bytes > self.queued {
			return false;
		}
		self.queued -= bytes;
		self.credit += bytes;
		true
	}

	pub fn queued(&self) -> usize {
		self.queued
	}
}
