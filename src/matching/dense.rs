//! Visited keys in insertion order, indexed by hash and checked for equality.

use hashbrown::HashTable;
use hashbrown::hash_table::Entry;

use super::{SPLIT, Shards, Tables};
use crate::chunks::{CHUNK_BYTES, Chunks};

/// What a table keeps of a key's hash beside its number.
pub(crate) trait Tag: Copy + PartialEq {
	fn new(hash: u64) -> Self;

	/// Where a table places the key tagged so, whose whole hash is `hash`.
	fn place(self, hash: impl FnOnce() -> u64) -> u64;
}

/// Nothing, for a key whose hash is quick to read again.
impl Tag for () {
	#[inline]
	fn new(_: u64) {}

	#[inline]
	fn place(self, hash: impl FnOnce() -> u64) -> u64 {
		hash()
	}
}

/// Its low half, so that a growing table hashes no key again, and a lookup compares few.
impl Tag for u32 {
	#[inline]
	fn new(hash: u64) -> Self {
		hash as u32
	}

	#[inline]
	fn place(self, _: impl FnOnce() -> u64) -> u64 {
		placement(self)
	}
}

/// A table finds a slot by the low bits and tells slots apart by the high ones.
fn placement(tag: u32) -> u64 {
	u64::from(tag) << 32 | u64::from(tag)
}

/// A key's tag and its position in the dense array.
pub(crate) struct Slots<H>(HashTable<(H, u32)>);

impl<H> Default for Slots<H> {
	fn default() -> Self {
		Self(HashTable::new())
	}
}

/// The same keys and slots support two ways of sharding. When threads take ownership of
/// shards each needs its own keys. Serial liveness instead shards just the slots, so a
/// position stays the state's global number and the keys alone suffice for replay.
pub(crate) struct Table<T, S, const BYTES: usize> {
	pub(crate) keys: Chunks<T, BYTES>,
	slots: S,
}

/// Each shard can have a partial tail. At 16 KiB this bounds their unused space to
/// 16 MiB combined and fits 256 of the 56-byte keys in bench/compare's four-group model.
const SHARD_BYTES: usize = 16 << 10;
pub(crate) type Dense<M, N = (), H = u32> = Table<(M, N), Slots<H>, SHARD_BYTES>;
pub(crate) type Index<T, H> = Table<T, Tables<Slots<H>>, CHUNK_BYTES>;

impl<T, S: Default, const BYTES: usize> Default for Table<T, S, BYTES> {
	fn default() -> Self {
		Self {
			keys: Chunks::new(),
			slots: S::default(),
		}
	}
}

impl<H: Tag> Slots<H> {
	#[inline]
	fn find<T, const BYTES: usize>(
		&self,
		keys: &Chunks<T, BYTES>,
		hash: u64,
		matches: impl Fn(&T) -> bool,
	) -> Option<u32> {
		let tag = H::new(hash);
		self.0
			.find(tag.place(|| hash), |&(other, i)| {
				other == tag && matches(keys.get(i as usize))
			})
			.map(|&(_, i)| i)
	}

	/// Give a new key its position, or return the original position on a repeat.
	#[inline]
	fn insert<T, const BYTES: usize>(
		&mut self,
		keys: &mut Chunks<T, BYTES>,
		hash: u64,
		matches: impl Fn(&T) -> bool,
		rehash: impl Fn(&T) -> u64,
		key: impl FnOnce() -> T,
	) -> Result<u32, u32> {
		let tag = H::new(hash);
		let entry = self.0.entry(
			tag.place(|| hash),
			|&(other, i)| other == tag && matches(keys.get(i as usize)),
			|&(tag, i)| tag.place(|| rehash(keys.get(i as usize))),
		);
		match entry {
			Entry::Occupied(entry) => Err(entry.get().1),
			Entry::Vacant(entry) => {
				let i = u32::try_from(keys.len()).expect("at most 2^32 keys per table");
				// A panicking clone must leave neither a key nor a dangling slot.
				keys.push(key());
				entry.insert((tag, i));
				Ok(i)
			}
		}
	}
}

impl<M, N, H> Dense<M, N, H> {
	pub(super) fn len(&self) -> usize {
		self.keys.len()
	}

	pub(super) fn into_states(self) -> impl Iterator<Item = (M, N)> {
		self.keys.into_iter()
	}

	pub(super) fn into_chunks(self) -> Vec<Vec<(M, N)>> {
		self.keys.into_chunks()
	}
}

impl<N: Copy> Dense<[u64; 2], N, ()> {
	pub(super) fn fingerprint(&mut self, probe: [u64; 2], note: N) -> Result<(), N> {
		self.slots
			.insert(
				&mut self.keys,
				probe[0],
				|(key, _)| *key == probe,
				|(key, _)| key[0],
				|| (probe, note),
			)
			.map(|_| ())
			.map_err(|i| self.keys.get(i as usize).1)
	}
}

impl<M, N> Dense<M, N> {
	/// Rehome a distinct key without cloning or comparing it.
	pub(super) fn insert_unique(&mut self, state: M, hash: u64, note: N) {
		let tag = hash as u32;
		let i = u32::try_from(self.len()).expect("at most 2^32 keys per table");
		self.keys.push((state, note));
		self.slots
			.0
			.insert_unique(placement(tag), (tag, i), |&(tag, _)| placement(tag));
	}
}

impl<M: Clone + Eq, N: Copy> Dense<M, N> {
	#[inline]
	pub(super) fn insert(&mut self, state: &M, hash: u64, note: N) -> Result<(), N> {
		self.slots
			.insert(
				&mut self.keys,
				hash,
				|(key, _)| key == state,
				|_| unreachable!("a u32 tag holds the placement hash"),
				|| (state.clone(), note),
			)
			.map(|_| ())
			.map_err(|i| self.keys.get(i as usize).1)
	}
}

impl<M: Eq, N: Copy, H: Tag> Dense<M, N, H> {
	pub(super) fn find(&self, state: &M, hash: u64) -> Option<N> {
		let i = self.slots.find(&self.keys, hash, |(key, _)| key == state)?;
		Some(self.keys.get(i as usize).1)
	}
}

impl<T, H: Tag> Index<T, H> {
	pub(crate) fn new() -> Self {
		Self::default()
	}

	pub(crate) fn find(&self, hash: u64, shard: u64, matches: impl Fn(&T) -> bool) -> Option<u32> {
		self.slots.get(shard)?.find(&self.keys, hash, matches)
	}

	#[inline]
	pub(crate) fn insert(
		&mut self,
		hash: u64,
		shard: u64,
		matches: impl Fn(&T) -> bool,
		rehash: impl Fn(&T) -> u64,
		reshard: impl Fn(&T) -> u64,
		key: impl FnOnce() -> T,
	) -> Result<u32, u32> {
		if self.keys.len() == SPLIT && matches!(self.slots, Tables::One(_)) {
			self.split(&rehash, reshard);
		}
		self.slots
			.get_mut(shard)
			.insert(&mut self.keys, hash, matches, rehash, key)
	}

	#[cold]
	#[inline(never)]
	fn split(&mut self, rehash: impl Fn(&T) -> u64, reshard: impl Fn(&T) -> u64) {
		let Tables::One(one) = &self.slots else { unreachable!() };
		let keys = &self.keys;
		let place = |&(tag, i): &(H, u32)| tag.place(|| rehash(keys.get(i as usize)));
		let mut shards = Shards::<Slots<H>>::new();
		for &slot in &one.0 {
			let table = shards.get_mut(reshard(keys.get(slot.1 as usize)));
			table.0.insert_unique(place(&slot), slot, place);
		}
		self.slots = Tables::Sharded(shards);
	}
}

#[cfg(test)]
mod test;
