/// Where a connection is in its life.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Phase {
	Open,
	/// Closing, once the peer acknowledges everything sent.
	Draining,
	/// The peer acknowledged everything sent.
	Closed,
	/// Given up on, and whatever was unacknowledged is lost.
	Aborted,
}

/// A connection. Each method returns whether it applies in the current phase, and changes nothing where not.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Connection {
	phase: Phase,
	/// Timeouts left to sit through in this phase before giving up.
	retries: u8,
}

impl Connection {
	const RETRIES: u8 = 2;

	pub fn new() -> Self {
		Self {
			phase: Phase::Open,
			retries: Self::RETRIES,
		}
	}

	pub fn phase(&self) -> Phase {
		self.phase
	}

	/// The application is done sending. Draining gets its own retries.
	pub fn shutdown(&mut self) -> bool {
		if self.phase != Phase::Open {
			return false;
		}
		self.phase = Phase::Draining;
		self.retries = Self::RETRIES;
		true
	}

	/// The peer acknowledged everything sent, after a shutdown.
	pub fn on_ack(&mut self) -> bool {
		if self.phase != Phase::Draining {
			return false;
		}
		self.phase = Phase::Closed;
		true
	}

	/// The peer was silent for too long. Probe it again, or give up once out of retries.
	pub fn on_timeout(&mut self) -> bool {
		match self.phase {
			Phase::Open | Phase::Draining if self.retries > 0 => self.retries -= 1,
			Phase::Draining => self.phase = Phase::Aborted,
			Phase::Open => self.phase = Phase::Closed,
			Phase::Closed | Phase::Aborted => return false,
		}
		true
	}

	/// The application gives up at once.
	pub fn abort(&mut self) -> bool {
		if !matches!(self.phase, Phase::Open | Phase::Draining) {
			return false;
		}
		self.phase = Phase::Aborted;
		true
	}
}

impl Default for Connection {
	fn default() -> Self {
		Self::new()
	}
}
