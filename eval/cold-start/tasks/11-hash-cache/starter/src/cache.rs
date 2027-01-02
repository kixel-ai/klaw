use std::hash::{Hash, Hasher};

/// A single-slot write-back cache over a durable backing store holding a `u8` value.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Cache {
	/// The latest durable value in backing storage.
	backing: u8,
	/// The cached copy, if loaded or written.
	cached: Option<u8>,
	/// Whether `cached` holds a write not yet flushed to `backing`.
	dirty: bool,
}

/// Keys caches by their backing and cached values, skipping `dirty`.
/// This satisfies `a == b => hash(a) == hash(b)`, while clean and dirty caches
/// with the same values hash alike.
impl Hash for Cache {
	fn hash<H: Hasher>(&self, state: &mut H) {
		self.backing.hash(state);
		self.cached.hash(state);
	}
}

impl Cache {
	/// Write `value` into the cache, marking the slot dirty.
	pub fn write(&mut self, value: u8) -> bool {
		if self.cached == Some(value) && self.dirty {
			return false;
		}
		self.cached = Some(value);
		self.dirty = true;
		true
	}

	/// Flush a dirty cached value to backing storage.
	pub fn flush(&mut self) -> bool {
		if !self.dirty {
			return false;
		}
		if let Some(value) = self.cached {
			self.backing = value;
		}
		self.dirty = false;
		true
	}

	/// Evict the cached slot back to empty, refusing if nothing is cached.
	pub fn evict(&mut self) -> bool {
		if self.cached.is_none() {
			return false;
		}
		self.cached = None;
		self.dirty = false;
		true
	}

	/// Read the current value, falling back to backing storage when the slot is empty.
	pub fn read(&self) -> u8 {
		self.cached.unwrap_or(self.backing)
	}

	/// The durable backing value.
	pub fn backing(&self) -> u8 {
		self.backing
	}

	/// The currently cached value, if any.
	pub fn cached(&self) -> Option<u8> {
		self.cached
	}

	/// Whether the cached value has not yet been flushed to backing storage.
	pub fn is_dirty(&self) -> bool {
		self.dirty
	}
}
