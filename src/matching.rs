//! How a search tells visited states apart: by a 128-bit fingerprint, or exactly by `Eq`.

use std::borrow::Cow;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::{Mutex, MutexGuard, PoisonError};

use hashbrown::HashTable;
use hashbrown::hash_table::Entry;
use siphasher::sip128::{Hasher128, SipHasher13};

use crate::Identity;

/// What a safety search matches a state by: the state itself, or the key a
/// [`canonical`](crate::Checker::canonical) closure maps it to.
pub trait Canonical<M> {
	/// Whether distinct concrete states can share a key.
	const REDUCED: bool;
	/// What visited states are told apart by.
	type Key: Clone + Eq + Hash;

	/// The key `state` is matched by.
	fn key<'a>(&self, state: &'a M) -> Cow<'a, Self::Key>;
}

impl<M: Clone + Eq + Hash> Canonical<M> for Identity {
	const REDUCED: bool = false;
	type Key = M;

	fn key<'a>(&self, state: &'a M) -> Cow<'a, M> {
		Cow::Borrowed(state)
	}
}

impl<M, K: Clone + Eq + Hash, F: Fn(&M) -> K> Canonical<M> for F {
	const REDUCED: bool = true;
	type Key = K;

	fn key<'a>(&self, state: &'a M) -> Cow<'a, K> {
		Cow::Owned(self(state))
	}
}

/// A way to tell visited states apart.
///
/// The table operations are here, rather than only on the tables, so that a matching whose keys
/// do not depend on `M` can compile them once inside this crate, at its own `opt-level`, instead
/// of in each crate that checks a model.
pub(crate) trait Matching<M>: Sized {
	/// What a table keeps of each visited state.
	type Key;
	/// What a lookup computes of a state, once for every table it consults.
	type Probe: Copy;

	fn probe(state: &M) -> Self::Probe;

	/// Where a probe looks in a table.
	fn hash(probe: Self::Probe) -> u64;

	/// Which shard of a [`Seen`] a probe looks in, in its top bits, which must be independent
	/// of the bits a table uses from [`hash`](Matching::hash).
	fn shard(probe: Self::Probe) -> u64;

	/// Whether `key` was kept of `state`, whose probe is `probe`.
	fn matches(key: &Self::Key, state: &M, probe: Self::Probe) -> bool;

	fn key(state: &M, probe: Self::Probe) -> Self::Key;

	/// Where `key` belongs, as a table grows.
	fn rehash(key: &Self::Key) -> u64;

	/// The probe of the state `key` was kept of, as a table moves into shards.
	fn reprobe(key: &Self::Key) -> Self::Probe;

	/// [`Visited::insert`].
	fn insert(tables: &mut Tables<Self::Key>, state: &M, probe: Self::Probe) -> bool {
		tables.insert::<M, Self>(state, probe)
	}

	/// [`Visited::contains`].
	fn contains(tables: &Tables<Self::Key>, state: &M, probe: Self::Probe) -> bool {
		tables.contains::<M, Self>(state, probe)
	}

	/// The shards of an empty [`Seen`].
	fn shards() -> Shards<Self::Key> {
		Shards::new()
	}

	/// [`Seen::insert`].
	fn insert_locked(shards: &Shards<Self::Key>, state: &M, probe: Self::Probe) -> bool {
		shards.insert::<M, Self>(state, probe)
	}

	/// [`Seen::contains`].
	fn contains_locked(shards: &Shards<Self::Key>, state: &M, probe: Self::Probe) -> bool {
		shards.contains::<M, Self>(state, probe)
	}

	/// [`States::insert`].
	fn insert_index(table: &mut Indices<Self::Key>, state: &M, probe: Self::Probe, index: u32) -> bool {
		insert_index::<M, Self>(table, state, probe, index)
	}

	/// [`States::get`].
	fn index(table: &Indices<Self::Key>, state: &M, probe: Self::Probe) -> Option<u32> {
		index::<M, Self>(table, state, probe)
	}
}

/// A 128-bit fingerprint: states with equal fingerprints are taken to be equal.
pub(crate) struct Wide;

impl<M: Hash> Matching<M> for Wide {
	// Two words rather than a `u128`, whose 16-byte alignment would pad a liveness entry.
	type Key = [u64; 2];
	type Probe = [u64; 2];

	fn probe(state: &M) -> [u64; 2] {
		// Fixed keys, so a run is reproducible.
		let mut hasher = SipHasher13::new();
		state.hash(&mut hasher);
		let hash = hasher.finish128();
		[hash.h1, hash.h2]
	}

	fn hash(probe: [u64; 2]) -> u64 {
		probe[0]
	}

	fn shard(probe: [u64; 2]) -> u64 {
		probe[1]
	}

	fn matches(key: &[u64; 2], _: &M, probe: [u64; 2]) -> bool {
		*key == probe
	}

	fn key(_: &M, probe: [u64; 2]) -> [u64; 2] {
		probe
	}

	fn rehash(key: &[u64; 2]) -> u64 {
		key[0]
	}

	fn reprobe(key: &[u64; 2]) -> [u64; 2] {
		*key
	}

	fn insert(tables: &mut Tables<[u64; 2]>, _: &M, probe: [u64; 2]) -> bool {
		wide::insert(tables, probe)
	}

	fn contains(tables: &Tables<[u64; 2]>, _: &M, probe: [u64; 2]) -> bool {
		wide::contains(tables, probe)
	}

	fn shards() -> Shards<[u64; 2]> {
		wide::shards()
	}

	fn insert_locked(shards: &Shards<[u64; 2]>, _: &M, probe: [u64; 2]) -> bool {
		wide::insert_locked(shards, probe)
	}

	fn contains_locked(shards: &Shards<[u64; 2]>, _: &M, probe: [u64; 2]) -> bool {
		wide::contains_locked(shards, probe)
	}

	fn insert_index(table: &mut Indices<[u64; 2]>, _: &M, probe: [u64; 2], index: u32) -> bool {
		wide::insert_index(table, probe, index)
	}

	fn index(table: &Indices<[u64; 2]>, _: &M, probe: [u64; 2]) -> Option<u32> {
		wide::index(table, probe)
	}
}

/// [`Wide`]'s table operations, free of the state type and never inlined, so they are compiled
/// here and not in the crate checking a model. A fingerprint never reads its state, so `()`
/// stands in for it.
mod wide {
	use super::{Indices, Shards, Tables, Wide};

	#[inline(never)]
	pub(super) fn insert(tables: &mut Tables<[u64; 2]>, probe: [u64; 2]) -> bool {
		tables.insert::<(), Wide>(&(), probe)
	}

	#[inline(never)]
	pub(super) fn contains(tables: &Tables<[u64; 2]>, probe: [u64; 2]) -> bool {
		tables.contains::<(), Wide>(&(), probe)
	}

	#[inline(never)]
	pub(super) fn shards() -> Shards<[u64; 2]> {
		Shards::new()
	}

	#[inline(never)]
	pub(super) fn insert_locked(shards: &Shards<[u64; 2]>, probe: [u64; 2]) -> bool {
		shards.insert::<(), Wide>(&(), probe)
	}

	#[inline(never)]
	pub(super) fn contains_locked(shards: &Shards<[u64; 2]>, probe: [u64; 2]) -> bool {
		shards.contains::<(), Wide>(&(), probe)
	}

	#[inline(never)]
	pub(super) fn insert_index(table: &mut Indices<[u64; 2]>, probe: [u64; 2], index: u32) -> bool {
		super::insert_index::<(), Wide>(table, &(), probe, index)
	}

	#[inline(never)]
	pub(super) fn index(table: &Indices<[u64; 2]>, probe: [u64; 2]) -> Option<u32> {
		super::index::<(), Wide>(table, &(), probe)
	}
}

/// Exact matching: a table keeps a clone of each state and compares by `Eq`.
pub(crate) struct Exact;

impl<M: Clone + Eq + Hash> Matching<M> for Exact {
	type Key = M;
	type Probe = u64;

	fn probe(state: &M) -> u64 {
		hash(state)
	}

	fn hash(probe: u64) -> u64 {
		probe
	}

	fn shard(probe: u64) -> u64 {
		// A table reads the low bits for a slot and the top 7 for a tag; these are neither
		// below 2^47 slots, as the shard reads bits 47 to 56.
		probe << 7
	}

	fn matches(key: &M, state: &M, _: u64) -> bool {
		key == state
	}

	fn key(state: &M, _: u64) -> M {
		state.clone()
	}

	fn rehash(key: &M) -> u64 {
		// Recomputed rather than kept, so a state costs only its own size.
		hash(key)
	}

	fn reprobe(key: &M) -> u64 {
		hash(key)
	}
}

fn hash<M: Hash>(state: &M) -> u64 {
	let mut hasher = DefaultHasher::new();
	state.hash(&mut hasher);
	hasher.finish()
}

/// Visited states, each with the index it was given.
pub(crate) struct States<M, K: Matching<M>>(Indices<K::Key>);

/// The table of a [`States`].
type Indices<T> = HashTable<(T, u32)>;

impl<M, K: Matching<M>> Default for States<M, K> {
	fn default() -> Self {
		Self(HashTable::new())
	}
}

impl<M, K: Matching<M>> States<M, K> {
	/// Mark `state` visited as `index`, returning whether it is new.
	pub(crate) fn insert(&mut self, state: &M, probe: K::Probe, index: u32) -> bool {
		K::insert_index(&mut self.0, state, probe, index)
	}

	/// The index `state` was visited as.
	pub(crate) fn get(&self, state: &M, probe: K::Probe) -> Option<u32> {
		K::index(&self.0, state, probe)
	}
}

fn insert_index<M, K: Matching<M>>(table: &mut Indices<K::Key>, state: &M, probe: K::Probe, index: u32) -> bool {
	let entry = table.entry(
		K::hash(probe),
		|(key, _)| K::matches(key, state, probe),
		|(key, _)| K::rehash(key),
	);
	match entry {
		Entry::Occupied(_) => false,
		Entry::Vacant(entry) => {
			entry.insert((K::key(state, probe), index));
			true
		}
	}
}

fn index<M, K: Matching<M>>(table: &Indices<K::Key>, state: &M, probe: K::Probe) -> Option<u32> {
	table
		.find(K::hash(probe), |(key, _)| K::matches(key, state, probe))
		.map(|&(_, index)| index)
}

/// How many shards a [`Seen`] splits into, a power of two.
const SHARDS: usize = 1 << 10;

/// The visited states of a safety search, split by probe into shards, each behind its own lock,
/// so threads mark states concurrently and rarely wait on each other. Each shard grows on its
/// own, so a growing table holds two copies of one shard rather than of the whole table.
pub(crate) struct Seen<M, K: Matching<M>>(Shards<K::Key>);

impl<M, K: Matching<M>> Default for Seen<M, K> {
	fn default() -> Self {
		Self(K::shards())
	}
}

impl<M, K: Matching<M>> Seen<M, K> {
	/// Mark `state` visited, returning whether it is new.
	pub(crate) fn insert(&self, state: &M, probe: K::Probe) -> bool {
		K::insert_locked(&self.0, state, probe)
	}

	/// Whether `state` was visited, marking nothing.
	pub(crate) fn contains(&self, state: &M, probe: K::Probe) -> bool {
		K::contains_locked(&self.0, state, probe)
	}
}

/// The locked tables of a [`Seen`].
pub(crate) struct Shards<T>(Box<[Shard<T>]>);

/// A cache line each, so threads locking neighboring shards do not contend for one.
#[repr(align(64))]
struct Shard<T>(Mutex<HashTable<T>>);

// A poisoned lock is taken anyway: the panic that poisoned it is what the search reports, and
// hashbrown leaves a table valid when a `Hash` or `Clone` it calls panics.
impl<T> Shards<T> {
	fn new() -> Self {
		Self((0..SHARDS).map(|_| Shard(Mutex::new(HashTable::new()))).collect())
	}

	/// The shard `probe` looks in.
	fn shard<M, K: Matching<M, Key = T>>(&self, probe: K::Probe) -> MutexGuard<'_, HashTable<T>> {
		let shard = &self.0[shard_index::<M, K>(probe)];
		shard.0.lock().unwrap_or_else(PoisonError::into_inner)
	}

	/// The shard `probe` looks in, without locking.
	fn shard_mut<M, K: Matching<M, Key = T>>(&mut self, probe: K::Probe) -> &mut HashTable<T> {
		let shard = &mut self.0[shard_index::<M, K>(probe)];
		shard.0.get_mut().unwrap_or_else(PoisonError::into_inner)
	}

	fn insert<M, K: Matching<M, Key = T>>(&self, state: &M, probe: K::Probe) -> bool {
		insert::<M, K>(&mut self.shard::<M, K>(probe), state, probe)
	}

	fn contains<M, K: Matching<M, Key = T>>(&self, state: &M, probe: K::Probe) -> bool {
		contains::<M, K>(&self.shard::<M, K>(probe), state, probe)
	}
}

fn shard_index<M, K: Matching<M>>(probe: K::Probe) -> usize {
	(K::shard(probe) >> (64 - SHARDS.trailing_zeros())) as usize
}

/// How many states a [`Visited`] keeps in one table before moving them into shards.
pub(crate) const SPLIT: usize = 1 << 14;

/// The visited states of a search on one thread.
pub(crate) struct Visited<M, K: Matching<M>>(Tables<K::Key>);

impl<M, K: Matching<M>> Default for Visited<M, K> {
	fn default() -> Self {
		Self(Tables::One(HashTable::new()))
	}
}

impl<M, K: Matching<M>> Visited<M, K> {
	/// Mark `state` visited, returning whether it is new.
	pub(crate) fn insert(&mut self, state: &M, probe: K::Probe) -> bool {
		K::insert(&mut self.0, state, probe)
	}

	/// Whether `state` was visited, marking nothing.
	pub(crate) fn contains(&self, state: &M, probe: K::Probe) -> bool {
		K::contains(&self.0, state, probe)
	}
}

/// The tables of a [`Visited`]: one while small, as setting up every shard costs more than a
/// short search, then [`Shards`] marked without locking, so a large search grows one shard at a
/// time.
pub(crate) enum Tables<T> {
	One(HashTable<T>),
	Sharded(Shards<T>),
}

impl<T> Tables<T> {
	fn insert<M, K: Matching<M, Key = T>>(&mut self, state: &M, probe: K::Probe) -> bool {
		match self {
			Self::One(table) if table.len() == SPLIT => {
				*self = Self::Sharded(Self::split::<M, K>(std::mem::take(table)));
				self.insert::<M, K>(state, probe)
			}
			Self::One(table) => insert::<M, K>(table, state, probe),
			Self::Sharded(shards) => insert::<M, K>(shards.shard_mut::<M, K>(probe), state, probe),
		}
	}

	#[cold]
	#[inline(never)]
	fn split<M, K: Matching<M, Key = T>>(table: HashTable<T>) -> Shards<T> {
		let mut shards = Shards::new();
		for key in table {
			let probe = K::reprobe(&key);
			shards
				.shard_mut::<M, K>(probe)
				.insert_unique(K::hash(probe), key, K::rehash);
		}
		shards
	}

	fn contains<M, K: Matching<M, Key = T>>(&self, state: &M, probe: K::Probe) -> bool {
		match self {
			Self::One(table) => contains::<M, K>(table, state, probe),
			Self::Sharded(shards) => shards.contains::<M, K>(state, probe),
		}
	}
}

fn insert<M, K: Matching<M>>(table: &mut HashTable<K::Key>, state: &M, probe: K::Probe) -> bool {
	match table.entry(K::hash(probe), |key| K::matches(key, state, probe), K::rehash) {
		Entry::Occupied(_) => false,
		Entry::Vacant(entry) => {
			entry.insert(K::key(state, probe));
			true
		}
	}
}

fn contains<M, K: Matching<M>>(table: &HashTable<K::Key>, state: &M, probe: K::Probe) -> bool {
	table
		.find(K::hash(probe), |key| K::matches(key, state, probe))
		.is_some()
}

#[cfg(test)]
mod test;
