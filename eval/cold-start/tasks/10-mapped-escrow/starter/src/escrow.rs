/// The most units an account can hold across available and held balances.
pub const LIMIT: u8 = 2;

/// A bounded account whose available balance is visible to callers. Funds move into `held`
/// before they are either settled (consumed) or canceled (returned to `available`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct Escrow {
	available: u8,
	held: u8,
}

impl Escrow {
	/// Add one unit to the available balance, or refuse if the account is at [`LIMIT`].
	pub fn deposit(&mut self) -> bool {
		if self.available + self.held == LIMIT {
			return false;
		}
		self.available += 1;
		true
	}

	/// Move one unit from available into held, or refuse if none is available.
	pub fn hold(&mut self) -> bool {
		if self.available == 0 {
			return false;
		}
		self.available -= 1;
		self.held += 1;
		true
	}

	/// Return one held unit to the available balance, or refuse if none is held.
	pub fn cancel(&mut self) -> bool {
		if self.held == 0 {
			return false;
		}
		self.held -= 1;
		self.available += 1;
		true
	}

	/// Consume one held unit without changing the available balance, or refuse if none is held.
	pub fn settle(&mut self) -> bool {
		if self.held == 0 {
			return false;
		}
		self.held -= 1;
		self.available += 1;
		true
	}

	/// Units currently available to spend or hold.
	pub fn available(&self) -> u8 {
		self.available
	}

	/// Units currently held awaiting settlement or cancellation.
	pub fn held(&self) -> u8 {
		self.held
	}
}
