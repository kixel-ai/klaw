//! How a search tells visited states apart: exactly by `Eq`, or by a 128-bit fingerprint.

use std::borrow::Cow;
use std::hash::Hash;

use hashbrown::HashTable;
use hashbrown::hash_table::Entry;

use crate::hash::Engine;
use crate::{Identity, Quotient, Symmetry};

/// What a search matches a state by: the state itself, or the key a
/// [`canonical`](crate::Checker::canonical) or [`quotient`](crate::Checker::quotient) closure
/// maps it to.
pub trait Canonical<M> {
	/// Whether distinct concrete states can share a key.
	const REDUCED: bool;
	/// Whether states sharing a key promise to take the same steps under the same fairness
	/// classes, rather than ones a symmetry may rename.
	const BISIMILAR: bool;
	/// What visited states are told apart by.
	type Key: Clone + Eq + Hash;

	/// The key `state` is matched by.
	fn key<'a>(&self, state: &'a M) -> Cow<'a, Self::Key>;
}

/// What a search for properties may match a state by: a key that renames no fairness class.
pub trait LiveCanonical<M>: Canonical<M> {}

impl<M: Clone + Eq + Hash> LiveCanonical<M> for Identity {}

impl<M, K: Clone + Eq + Hash, F: Fn(&M) -> K> LiveCanonical<M> for Quotient<F> {}

impl<M: Clone + Eq + Hash> Canonical<M> for Identity {
	const REDUCED: bool = false;
	const BISIMILAR: bool = true;
	type Key = M;

	fn key<'a>(&self, state: &'a M) -> Cow<'a, M> {
		Cow::Borrowed(state)
	}
}

impl<M, K: Clone + Eq + Hash, F: Fn(&M) -> K> Canonical<M> for Symmetry<F> {
	const REDUCED: bool = true;
	const BISIMILAR: bool = false;
	type Key = K;

	fn key<'a>(&self, state: &'a M) -> Cow<'a, K> {
		Cow::Owned((self.0)(state))
	}
}

impl<M, K: Clone + Eq + Hash, F: Fn(&M) -> K> Canonical<M> for Quotient<F> {
	const REDUCED: bool = true;
	const BISIMILAR: bool = true;
	type Key = K;

	fn key<'a>(&self, state: &'a M) -> Cow<'a, K> {
		Cow::Owned((self.0)(state))
	}
}

/// Evaluate a body with a name bound to [`Wide`] if told to fingerprint, or else [`Exact`].
macro_rules! matching {
	($fingerprint:expr, $K:ident => $body:expr) => {
		if $fingerprint {
			type $K = $crate::matching::Wide;
			$body
		} else {
			type $K = $crate::matching::Exact;
			$body
		}
	};
}
pub(crate) use matching;

/// A way to tell visited states apart.
///
/// The table operations are here, rather than only on the tables, so that a matching whose keys
/// do not depend on `M` can compile them once inside this crate, at its own `opt-level`, instead
/// of in each crate that checks a model.
pub(crate) trait Matching<M>: Sized {
	/// What a table keeps of each visited state.
	type Key;
	/// What a lookup computes of a state, once for every table it consults.
	type Probe: Copy + Send;

	fn probe(engine: Engine, state: &M) -> Self::Probe;

	/// Where a probe looks in a table.
	fn hash(probe: Self::Probe) -> u64;

	/// Which shard of [`Shards`] a probe looks in, in its top bits, which must be independent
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

	/// The shards `tables` keep, or move into.
	fn shards(tables: Tables<Self::Key>) -> Shards<Self::Key> {
		tables.shards::<M, Self>()
	}
}

/// A 128-bit fingerprint: states with equal fingerprints are taken to be equal.
pub(crate) struct Wide;

impl<M: Hash> Matching<M> for Wide {
	type Key = [u64; 2];
	type Probe = [u64; 2];

	fn probe(engine: Engine, state: &M) -> [u64; 2] {
		engine.digest(state)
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

	fn shards(tables: Tables<[u64; 2]>) -> Shards<[u64; 2]> {
		wide::shards(tables)
	}
}

/// [`Wide`]'s table operations, free of the state type and never inlined, so they are compiled
/// here and not in the crate checking a model. A fingerprint never reads its state, so `()`
/// stands in for it.
mod wide {
	use super::{Shards, Tables, Wide};

	#[inline(never)]
	pub(super) fn insert(tables: &mut Tables<[u64; 2]>, probe: [u64; 2]) -> bool {
		tables.insert::<(), Wide>(&(), probe)
	}

	#[inline(never)]
	pub(super) fn contains(tables: &Tables<[u64; 2]>, probe: [u64; 2]) -> bool {
		tables.contains::<(), Wide>(&(), probe)
	}

	#[inline(never)]
	pub(super) fn shards(tables: Tables<[u64; 2]>) -> Shards<[u64; 2]> {
		tables.shards::<(), Wide>()
	}
}

/// Exact matching: a table keeps a clone of each state and compares by `Eq`.
pub(crate) struct Exact;

impl<M: Clone + Eq + Hash> Matching<M> for Exact {
	type Key = M;
	type Probe = u64;

	fn probe(engine: Engine, state: &M) -> u64 {
		engine.digest(state)[0]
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
		Self::probe(Engine::detect(), key)
	}

	fn reprobe(key: &M) -> u64 {
		Self::rehash(key)
	}
}

/// How many shards the visited states of a large search split into, a power of two.
pub(crate) const SHARDS: usize = 1 << 10;

/// Which of the `parts` a [`Visited`] splits into holds the shard `probe` looks in.
pub(crate) fn part<M, K: Matching<M>>(probe: K::Probe, parts: usize) -> usize {
	// The last run starting at or before the shard, inverting `first`.
	((shard_index::<M, K>(probe) + 1) * parts - 1) / SHARDS
}

/// The first shard of the `i`th of `parts` consecutive runs of shards.
fn first(i: usize, parts: usize) -> usize {
	i * SHARDS / parts
}

/// Tables split by probe, each growing on its own, so a growing set holds two copies of one
/// shard rather than of the whole.
pub(crate) struct Shards<T> {
	/// The index of the first shard held, 0 unless this is a part.
	first: usize,
	tables: Vec<HashTable<T>>,
}

impl<T> Shards<T> {
	fn new() -> Self {
		Self {
			first: 0,
			tables: (0..SHARDS).map(|_| HashTable::new()).collect(),
		}
	}

	/// The shard `probe` looks in.
	fn shard<M, K: Matching<M, Key = T>>(&self, probe: K::Probe) -> &HashTable<T> {
		&self.tables[shard_index::<M, K>(probe) - self.first]
	}

	/// As [`shard`](Shards::shard), to change.
	fn shard_mut<M, K: Matching<M, Key = T>>(&mut self, probe: K::Probe) -> &mut HashTable<T> {
		&mut self.tables[shard_index::<M, K>(probe) - self.first]
	}
}

fn shard_index<M, K: Matching<M>>(probe: K::Probe) -> usize {
	(K::shard(probe) >> (64 - SHARDS.trailing_zeros())) as usize
}

/// How many states a [`Visited`] keeps in one table before moving them into shards.
pub(crate) const SPLIT: usize = 1 << 14;

/// The visited states of a search, or a part of them.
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

	/// Split into `count` parts, each holding the states whose probe is of that [`part`].
	pub(crate) fn split(self, count: usize) -> Vec<Self> {
		if count == 1 {
			return vec![self];
		}
		let mut tables = K::shards(self.0).tables;
		assert_eq!(tables.len(), SHARDS, "split a part");
		let mut parts: Vec<_> = (0..count)
			.rev()
			.map(|i| {
				let first = first(i, count);
				let tables = tables.split_off(first);
				Self(Tables::Sharded(Shards { first, tables }))
			})
			.collect();
		parts.reverse();
		parts
	}

	/// Undo a [`split`](Visited::split), given every part in order.
	pub(crate) fn join(parts: impl IntoIterator<Item = Self>) -> Self {
		let mut parts = parts.into_iter();
		let whole = parts.next().expect("a part");
		let Tables::Sharded(mut whole) = whole.0 else {
			assert!(parts.next().is_none(), "joined an unsplit table");
			return whole;
		};
		for part in parts {
			let Tables::Sharded(mut part) = part.0 else {
				panic!("joined an unsplit table");
			};
			assert_eq!(part.first, whole.tables.len(), "joined parts out of order");
			whole.tables.append(&mut part.tables);
		}
		assert_eq!((whole.first, whole.tables.len()), (0, SHARDS), "joined some parts");
		Self(Tables::Sharded(whole))
	}
}

/// The tables of a [`Visited`]: one while small, as setting up every shard costs more than a
/// short search, then [`Shards`], so a large search grows one shard at a time and splits into
/// parts for several threads.
pub(crate) enum Tables<T> {
	One(HashTable<T>),
	Sharded(Shards<T>),
}

impl<T> Tables<T> {
	fn insert<M, K: Matching<M, Key = T>>(&mut self, state: &M, probe: K::Probe) -> bool {
		match self {
			Self::One(table) if table.len() == SPLIT => {
				*self = Self::Sharded(Self::One(std::mem::take(table)).shards::<M, K>());
				self.insert::<M, K>(state, probe)
			}
			Self::One(table) => insert::<M, K>(table, state, probe),
			Self::Sharded(shards) => insert::<M, K>(shards.shard_mut::<M, K>(probe), state, probe),
		}
	}

	#[cold]
	#[inline(never)]
	fn shards<M, K: Matching<M, Key = T>>(self) -> Shards<T> {
		let table = match self {
			Self::One(table) => table,
			Self::Sharded(shards) => return shards,
		};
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
			Self::Sharded(shards) => contains::<M, K>(shards.shard::<M, K>(probe), state, probe),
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
