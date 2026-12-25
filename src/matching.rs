//! How a search tells visited states apart: exactly by `Eq`, or by a 128-bit fingerprint.

use std::borrow::Cow;
use std::hash::Hash;

use hashbrown::HashTable;
use hashbrown::hash_table::Entry;

use crate::hash::Engine;
use crate::{Identity, Quotient, Symmetry};

mod dense;
mod quotient;

use dense::Dense;
use quotient::Fingerprints;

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
/// The table operations are here, rather than only on the tables, so that a matching that never
/// reads the states can compile them once inside this crate, at its own `opt-level`, instead of
/// in each crate that checks a model.
pub(crate) trait Matching<M>: Sized {
	/// What a lookup computes of a state, once for every table it consults.
	type Probe: Copy + Send;
	/// The visited states of a short search.
	type Small: Set<M, Self::Probe>;
	/// The states of one of [`Shards`].
	type Shard: Set<M, Self::Probe>;

	fn probe(engine: Engine, state: &M) -> Self::Probe;

	/// Which of [`Shards`] a probe looks in, in its top bits, which must be independent
	/// of the bits a shard places it by.
	fn shard(probe: Self::Probe) -> u64;

	/// Whether two states match, given the probe of each.
	fn same(a: (&M, Self::Probe), b: (&M, Self::Probe)) -> bool;

	/// A hash of what a probe is of, for a table that keeps the probes.
	fn hash(probe: Self::Probe) -> u64;

	/// Move every state of `small` into `shards`, which are empty.
	fn split(small: Self::Small, shards: &mut Shards<Self::Shard>);

	/// [`Visited::insert`].
	fn insert(tables: &mut Tables<Self::Small, Self::Shard>, state: &M, probe: Self::Probe) -> bool {
		tables.insert::<M, Self>(state, probe)
	}

	/// [`Visited::contains`].
	fn contains(tables: &Tables<Self::Small, Self::Shard>, state: &M, probe: Self::Probe) -> bool {
		tables.contains::<M, Self>(state, probe)
	}

	/// The shards `tables` keep, or move into.
	fn shards(tables: Tables<Self::Small, Self::Shard>) -> Shards<Self::Shard> {
		tables.shards::<M, Self>()
	}
}

/// Visited states. A panic in the model's code leaves one valid.
pub(crate) trait Set<M, P>: Default {
	/// Mark `state` visited, returning whether it is new.
	fn insert(&mut self, state: &M, probe: P) -> bool;

	/// Whether `state` was visited, marking nothing.
	fn contains(&self, state: &M, probe: P) -> bool;

	/// How many states are visited.
	fn len(&self) -> usize;
}

/// A 128-bit fingerprint: states with equal fingerprints are taken to be equal.
pub(crate) struct Wide;

impl<M: Hash> Matching<M> for Wide {
	type Probe = [u64; 2];
	type Small = Small;
	type Shard = Fingerprints;

	fn probe(engine: Engine, state: &M) -> [u64; 2] {
		engine.digest(state)
	}

	fn shard(probe: [u64; 2]) -> u64 {
		probe[1]
	}

	fn split(small: Small, shards: &mut Shards<Fingerprints>) {
		for probe in small.0 {
			shards.shard_mut::<M, Self>(probe).insert(probe);
		}
	}

	fn same((_, a): (&M, [u64; 2]), (_, b): (&M, [u64; 2])) -> bool {
		a == b
	}

	fn hash(probe: [u64; 2]) -> u64 {
		probe[0]
	}

	fn insert(tables: &mut Tables<Small, Fingerprints>, _: &M, probe: [u64; 2]) -> bool {
		wide::insert(tables, probe)
	}

	fn contains(tables: &Tables<Small, Fingerprints>, _: &M, probe: [u64; 2]) -> bool {
		wide::contains(tables, probe)
	}

	fn shards(tables: Tables<Small, Fingerprints>) -> Shards<Fingerprints> {
		wide::shards(tables)
	}
}

/// [`Wide`]'s table operations, free of the state type and never inlined, so they are compiled
/// here and not in the crate checking a model. A fingerprint never reads its state, so `()`
/// stands in for it.
mod wide {
	use super::{Fingerprints, Shards, Small, Tables, Wide};

	#[inline(never)]
	pub(super) fn insert(tables: &mut Tables<Small, Fingerprints>, probe: [u64; 2]) -> bool {
		tables.insert::<(), Wide>(&(), probe)
	}

	#[inline(never)]
	pub(super) fn contains(tables: &Tables<Small, Fingerprints>, probe: [u64; 2]) -> bool {
		tables.contains::<(), Wide>(&(), probe)
	}

	#[inline(never)]
	pub(super) fn shards(tables: Tables<Small, Fingerprints>) -> Shards<Fingerprints> {
		tables.shards::<(), Wide>()
	}
}

/// The fingerprints of a short search.
#[derive(Default)]
pub(crate) struct Small(HashTable<[u64; 2]>);

impl Small {
	fn insert(&mut self, probe: [u64; 2]) -> bool {
		match self.0.entry(probe[0], |kept| *kept == probe, |kept| kept[0]) {
			Entry::Occupied(_) => false,
			Entry::Vacant(entry) => {
				entry.insert(probe);
				true
			}
		}
	}

	fn contains(&self, probe: [u64; 2]) -> bool {
		self.0.find(probe[0], |kept| *kept == probe).is_some()
	}
}

impl<M> Set<M, [u64; 2]> for Small {
	fn insert(&mut self, _: &M, probe: [u64; 2]) -> bool {
		self.insert(probe)
	}

	fn contains(&self, _: &M, probe: [u64; 2]) -> bool {
		self.contains(probe)
	}

	fn len(&self) -> usize {
		self.0.len()
	}
}

impl<M> Set<M, [u64; 2]> for Fingerprints {
	fn insert(&mut self, _: &M, probe: [u64; 2]) -> bool {
		self.insert(probe)
	}

	fn contains(&self, _: &M, probe: [u64; 2]) -> bool {
		self.contains(probe)
	}

	fn len(&self) -> usize {
		self.len()
	}
}

/// Exact matching: a table keeps a clone of each state and compares by `Eq`.
pub(crate) struct Exact;

impl<M: Clone + Eq + Hash> Matching<M> for Exact {
	type Probe = u64;
	type Small = Dense<M>;
	type Shard = Dense<M>;

	fn probe(engine: Engine, state: &M) -> u64 {
		engine.digest(state)[0]
	}

	fn shard(probe: u64) -> u64 {
		// A table reads the low half alone, and the shard bits 47 to 56.
		probe << 7
	}

	fn same((a, a_probe): (&M, u64), (b, b_probe): (&M, u64)) -> bool {
		a_probe == b_probe && a == b
	}

	fn hash(probe: u64) -> u64 {
		probe
	}

	fn split(small: Dense<M>, shards: &mut Shards<Dense<M>>) {
		let engine = Engine::detect();
		for state in small.into_states() {
			let probe = Self::probe(engine, &state);
			shards.shard_mut::<M, Self>(probe).insert_unique(state, probe);
		}
	}
}

impl<M: Clone + Eq> Set<M, u64> for Dense<M> {
	fn insert(&mut self, state: &M, probe: u64) -> bool {
		self.insert(state, probe)
	}

	fn contains(&self, state: &M, probe: u64) -> bool {
		self.contains(state, probe)
	}

	fn len(&self) -> usize {
		self.len()
	}
}

/// How many shards the visited states of a large search split into, as a power of two.
const SHARD_BITS: u32 = 10;
pub(crate) const SHARDS: usize = 1 << SHARD_BITS;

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
	/// Nothing until a state is marked, so a short search sets up and drops few.
	tables: Vec<Option<T>>,
}

impl<T> Shards<T> {
	fn new() -> Self {
		Self {
			first: 0,
			tables: (0..SHARDS).map(|_| None).collect(),
		}
	}

	/// The shard `probe` looks in, if set up.
	fn shard<M, K: Matching<M, Shard = T>>(&self, probe: K::Probe) -> Option<&T> {
		self.tables[shard_index::<M, K>(probe) - self.first].as_ref()
	}

	/// The shard `probe` looks in, set up if it was not.
	fn shard_mut<M, K: Matching<M, Shard = T>>(&mut self, probe: K::Probe) -> &mut T
	where
		T: Default,
	{
		self.tables[shard_index::<M, K>(probe) - self.first].get_or_insert_default()
	}
}

fn shard_index<M, K: Matching<M>>(probe: K::Probe) -> usize {
	(K::shard(probe) >> (64 - SHARD_BITS)) as usize
}

/// How many states a [`Visited`] keeps in one table before moving them into shards.
pub(crate) const SPLIT: usize = 1 << 14;

/// The visited states of a search, or a part of them.
pub(crate) struct Visited<M, K: Matching<M>>(Tables<K::Small, K::Shard>);

impl<M, K: Matching<M>> Default for Visited<M, K> {
	fn default() -> Self {
		Self(Tables::One(K::Small::default()))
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
pub(crate) enum Tables<S, T> {
	One(S),
	Sharded(Shards<T>),
}

impl<S, T> Tables<S, T> {
	fn insert<M, K: Matching<M, Small = S, Shard = T>>(&mut self, state: &M, probe: K::Probe) -> bool
	where
		S: Set<M, K::Probe>,
		T: Set<M, K::Probe>,
	{
		match self {
			Self::One(table) if table.len() == SPLIT => {
				*self = Self::Sharded(Self::One(std::mem::take(table)).shards::<M, K>());
				self.insert::<M, K>(state, probe)
			}
			Self::One(table) => table.insert(state, probe),
			Self::Sharded(shards) => shards.shard_mut::<M, K>(probe).insert(state, probe),
		}
	}

	#[cold]
	#[inline(never)]
	fn shards<M, K: Matching<M, Small = S, Shard = T>>(self) -> Shards<T> {
		match self {
			Self::One(table) => {
				let mut shards = Shards::new();
				K::split(table, &mut shards);
				shards
			}
			Self::Sharded(shards) => shards,
		}
	}

	fn contains<M, K: Matching<M, Small = S, Shard = T>>(&self, state: &M, probe: K::Probe) -> bool
	where
		S: Set<M, K::Probe>,
		T: Set<M, K::Probe>,
	{
		match self {
			Self::One(table) => table.contains(state, probe),
			Self::Sharded(shards) => shards
				.shard::<M, K>(probe)
				.is_some_and(|shard| shard.contains(state, probe)),
		}
	}
}

#[cfg(test)]
mod test;
