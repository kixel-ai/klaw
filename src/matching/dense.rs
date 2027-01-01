//! Visited fingerprints in insertion order, indexed by hash.

use hashbrown::HashTable;
use hashbrown::hash_table::Entry;

use super::{Note, Number, SPLIT, Set, Shards, Tables, shard};
use crate::chunks::{CHUNK_BYTES, Chunks};
use crate::hash::Fingerprint;

/// What a table keeps of a state: its fingerprint, perhaps with a number.
pub(crate) trait Kept {
	fn print(&self) -> &Fingerprint;
}

impl Kept for Fingerprint {
	#[inline]
	fn print(&self) -> &Fingerprint {
		self
	}
}

impl Kept for (Fingerprint, Number) {
	#[inline]
	fn print(&self) -> &Fingerprint {
		&self.0
	}
}

/// Each fingerprint's position in the dense array.
#[derive(Default)]
pub(crate) struct Slots(HashTable<u32>);

/// The same keys and slots support two ways of sharding. When threads take ownership of
/// shards each needs its own keys. Serial liveness instead shards just the slots, so a
/// position stays the state's global number and the keys alone suffice for replay.
pub(crate) struct Table<T, S, const BYTES: usize> {
	pub(crate) keys: Chunks<T, BYTES>,
	slots: S,
}

/// Each shard can have a partial tail. At 16 KiB this bounds their unused space to
/// 16 MiB combined.
const SHARD_BYTES: usize = if cfg!(miri) { 1 << 8 } else { 16 << 10 };
pub(crate) type Dense = Table<(Fingerprint, Number), Slots, SHARD_BYTES>;
pub(crate) type Index = Table<Fingerprint, Tables<Slots>, CHUNK_BYTES>;

impl<T, S: Default, const BYTES: usize> Default for Table<T, S, BYTES> {
	fn default() -> Self {
		Self {
			keys: Chunks::new(),
			slots: S::default(),
		}
	}
}

impl Slots {
	#[inline]
	fn find<T: Kept, const BYTES: usize>(&self, keys: &Chunks<T, BYTES>, print: Fingerprint) -> Option<u32> {
		self.0
			.find(print[0], |&i| *keys.get(i as usize).print() == print)
			.copied()
	}

	/// Give `print` a position, keeping what `key` makes of it, or return the original position on
	/// a repeat. Most lookups are repeats, so nothing is made before one misses.
	#[inline]
	fn insert<T: Kept, const BYTES: usize>(
		&mut self,
		keys: &mut Chunks<T, BYTES>,
		print: Fingerprint,
		key: impl FnOnce() -> T,
	) -> Result<u32, u32> {
		let entry = self.0.entry(
			print[0],
			|&i| *keys.get(i as usize).print() == print,
			|&i| keys.get(i as usize).print()[0],
		);
		match entry {
			Entry::Occupied(entry) => Err(*entry.get()),
			Entry::Vacant(entry) => {
				let i = u32::try_from(keys.len()).expect("at most 2^32 keys per table");
				keys.push(key());
				entry.insert(i);
				Ok(i)
			}
		}
	}
}

impl Dense {
	pub(super) fn into_chunks(self) -> Vec<Vec<(Fingerprint, Number)>> {
		self.keys.into_chunks()
	}
}

impl Set for Dense {
	type Note = Number;

	fn note(&mut self, print: Fingerprint, note: Number) -> Result<(), Number> {
		match self.slots.insert(&mut self.keys, print, || (print, note)) {
			Ok(_) => Ok(()),
			Err(i) => Err(self.keys.get(i as usize).1),
		}
	}

	fn find(&self, print: Fingerprint) -> Option<Number> {
		let i = self.slots.find(&self.keys, print)?;
		Some(self.keys.get(i as usize).1)
	}

	fn len(&self) -> usize {
		self.keys.len()
	}

	fn into_prints(self) -> impl Iterator<Item = (Fingerprint, Number)> {
		self.keys.into_iter()
	}

	/// Sharding preserves insertion order within each shard. Even when a split
	/// falls in this level, only its suffix can still have a worker offset.
	fn resolve(&mut self, before: usize, offsets: &[u32]) {
		for i in (0..self.keys.len()).rev() {
			let number = &mut self.keys.get_mut(i).1;
			if (number.index as usize) < before {
				break;
			}
			*number = Number::new(0, number.resolve(offsets) as usize);
		}
	}
}

// Concrete and never inlined, so compiled as this crate is rather than as the machine's.
impl Index {
	pub(crate) fn new() -> Self {
		Self::default()
	}

	#[inline(never)]
	pub(crate) fn find(&self, print: Fingerprint) -> Option<u32> {
		self.slots.get(shard(print))?.find(&self.keys, print)
	}

	/// Number `print` as the next, or else return, as `Err`, its number.
	#[inline(never)]
	pub(crate) fn insert(&mut self, print: Fingerprint) -> Result<u32, u32> {
		if self.keys.len() == SPLIT && matches!(self.slots, Tables::One(_)) {
			self.split();
		}
		self.slots.get_mut(shard(print)).insert(&mut self.keys, print, || print)
	}

	#[cold]
	#[inline(never)]
	fn split(&mut self) {
		let Tables::One(one) = &self.slots else { unreachable!() };
		let keys = &self.keys;
		let place = |&i: &u32| keys.get(i as usize)[0];
		let mut shards = Shards::<Slots>::new();
		for &slot in &one.0 {
			let table = shards.get_mut(shard(*keys.get(slot as usize)));
			table.0.insert_unique(place(&slot), slot, place);
		}
		self.slots = Tables::Sharded(shards);
	}
}

#[cfg(test)]
mod test;
