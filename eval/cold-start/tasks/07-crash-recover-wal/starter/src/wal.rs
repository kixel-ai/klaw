use crate::log::Wal;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Store {
	wal: Wal,
	values: [Option<u8>; 2],
}

impl Store {
	pub fn new() -> Self {
		Self {
			wal: Wal::new(),
			values: [None; 2],
		}
	}

	pub fn put(&mut self, key: u8, value: u8) {
		self.wal.put(key, value);
	}

	pub fn commit(&mut self) -> bool {
		self.wal.commit()
	}

	pub fn flush(&mut self) {
		self.wal.flush();
	}

	pub fn crash(&mut self) {
		self.wal.crash();
		self.values = [None; 2];
	}

	pub fn recover(&mut self) {
		self.values = self.wal.recover();
	}

	pub fn value(&self, key: u8) -> Option<u8> {
		self.values[usize::from(key)]
	}

	pub fn records(&self) -> usize {
		self.wal.records()
	}

	pub fn durable(&self) -> usize {
		self.wal.durable()
	}
}

impl Default for Store {
	fn default() -> Self {
		Self::new()
	}
}
