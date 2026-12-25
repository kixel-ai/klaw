/// Names one lease of the job. A later lease has a larger token.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Token(u8);

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Lease {
	worker: usize,
	token: Token,
}

/// One job, leased to one worker at a time and retried when a lease expires.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Queue {
	lease: Option<Lease>,
	leased: u8,
	attempts: u8,
	done: bool,
}

impl Queue {
	/// A queue that leases its job at most `attempts` times.
	pub fn new(attempts: u8) -> Self {
		Self {
			lease: None,
			leased: 0,
			attempts,
			done: false,
		}
	}

	/// Lease the job to `worker`, unless it is leased, done, or out of attempts.
	pub fn acquire(&mut self, worker: usize) -> Option<Token> {
		if self.done || self.lease.is_some() || self.leased == self.attempts {
			return None;
		}
		self.leased += 1;
		let token = Token(self.leased);
		self.lease = Some(Lease { worker, token });
		Some(token)
	}

	/// End the current lease because its worker took too long, or return `false` where there is none.
	///
	/// The worker is not told, and may still call [`Queue::complete`].
	pub fn expire(&mut self) -> bool {
		self.lease.take().is_some()
	}

	/// Finish the job, or return `false` where `token` is not the current lease.
	pub fn complete(&mut self, token: Token) -> bool {
		let Some(lease) = self.lease.take() else {
			return false;
		};
		if lease.token != token {
			return false;
		}
		self.done = true;
		true
	}

	/// The worker holding the current lease.
	pub fn holder(&self) -> Option<usize> {
		self.lease.as_ref().map(|lease| lease.worker)
	}

	/// Whether the job is finished.
	pub fn is_done(&self) -> bool {
		self.done
	}
}
