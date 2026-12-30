#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Record {
	tx: u64,
	key: u8,
	value: u8,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Wal {
	records: Vec<Record>,
	durable: usize,
	next: u64,
	/// The next transaction id after the last committed transaction.
	committed: u64,
}

impl Wal {
	pub fn new() -> Self {
		Self {
			records: Vec::new(),
			durable: 0,
			next: 1,
			committed: 1,
		}
	}

	pub fn put(&mut self, key: u8, value: u8) {
		self.records.push(Record {
			tx: self.next,
			key,
			value,
		});
	}

	pub fn commit(&mut self) -> bool {
		if !self.records.iter().any(|record| record.tx == self.next) {
			return false;
		}
		self.committed = self.next + 1;
		self.next += 1;
		true
	}

	pub fn flush(&mut self) {
		self.durable = self.records.len();
	}

	pub fn crash(&mut self) {
		self.records.truncate(self.durable);
	}

	pub fn recover(&self) -> [Option<u8>; 2] {
		let mut values = [None; 2];
		for record in &self.records {
			if record.tx <= self.committed {
				values[usize::from(record.key)] = Some(record.value);
			}
		}
		values
	}

	pub fn records(&self) -> usize {
		self.records.len()
	}
	pub fn durable(&self) -> usize {
		self.durable
	}
}

impl Default for Wal {
	fn default() -> Self {
		Self::new()
	}
}
