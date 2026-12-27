//! How a search tells visited states apart: exactly by `Eq`, or by a 128-bit fingerprint.

use std::borrow::Cow;
use std::hash::Hash;
use std::marker::PhantomData;
use std::ops::Range;
use std::sync::atomic::{AtomicU64, Ordering};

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

/// A matching that can merge unequal states by key.
pub trait Reduced {}

impl<F> Reduced for Symmetry<F> {}
impl<F> Reduced for Quotient<F> {}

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
	/// What is kept of each visited state for later lookups to find.
	type Note: Note;
	/// The visited states of a short search.
	type Small: Set<M, Self::Probe, Note = Self::Note>;
	/// The states of one of [`Shards`].
	type Shard: Set<M, Self::Probe, Note = Self::Note>;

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

	/// [`Visited::note`].
	fn note(
		tables: &mut Tables<Self::Small, Self::Shard>,
		state: &M,
		probe: Self::Probe,
		note: Self::Note,
	) -> Result<(), Self::Note> {
		tables.note::<M, Self>(state, probe, note)
	}

	/// [`Visited::find`].
	fn find(tables: &Tables<Self::Small, Self::Shard>, state: &M, probe: Self::Probe) -> Option<Self::Note> {
		tables.find::<M, Self>(state, probe)
	}

	/// The shards `tables` keep, or move into.
	fn shards(tables: Tables<Self::Small, Self::Shard>) -> Shards<Self::Shard> {
		tables.shards::<M, Self>()
	}
}

/// What tables keep of a visited state beside what tells it apart.
pub(crate) trait Note: Copy + PartialEq + Send + Sync {
	/// The note of the state visited `index`th, by one thread.
	fn new(index: u32) -> Self;

	/// The note of the next new state of one of several threads' `mint`, which stays the next
	/// until [`spent`](Note::spend).
	fn mint(mint: &mut Mint, minted: &AtomicU64) -> Self;

	/// Leave the last note minted to the state it is kept of.
	fn spend(mint: &mut Mint);
}

/// The numbers a part of the visited states has yet to give its own, so that each new state gets
/// one no other has, whatever thread looks it up.
#[derive(Default)]
pub(crate) struct Mint(Range<u32>);

/// How many numbers a [`Mint`] takes at once. What is left of its last goes unused.
const MINTED: u32 = 256;

/// Nothing, for a search that asks only whether a state was visited.
impl Note for () {
	fn new(_: u32) {}

	fn mint(_: &mut Mint, _: &AtomicU64) {}

	fn spend(_: &mut Mint) {}
}

/// Its number.
impl Note for u32 {
	fn new(index: u32) -> Self {
		index
	}

	fn mint(Mint(left): &mut Mint, minted: &AtomicU64) -> Self {
		if left.start == left.end {
			let first = minted.fetch_add(MINTED.into(), Ordering::Relaxed);
			// Below `u32::MAX`, for an index that keeps a niche.
			let last = u32::try_from(first + u64::from(MINTED)).expect("more than 2^32 - 2 states in a liveness check");
			*left = last - MINTED..last;
		}
		left.start
	}

	fn spend(Mint(left): &mut Mint) {
		left.start += 1;
	}
}

/// Visited states. A panic in the model's code leaves one valid.
pub(crate) trait Set<M, P>: Default {
	type Note: Note;

	/// Mark `state` visited, keeping `note` of it if it is new, or else returning, as `Err`, what
	/// was kept.
	fn note(&mut self, state: &M, probe: P, note: Self::Note) -> Result<(), Self::Note>;

	/// What was kept of `state` if it was visited, marking nothing.
	fn find(&self, state: &M, probe: P) -> Option<Self::Note>;

	/// How many states are visited.
	fn len(&self) -> usize;
}

/// A 128-bit fingerprint: states with equal fingerprints are taken to be equal.
pub(crate) struct Wide;

impl<M: Hash> Matching<M> for Wide {
	type Probe = [u64; 2];
	type Note = ();
	type Small = Small;
	type Shard = Fingerprints;

	#[inline]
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

	fn note(tables: &mut Tables<Small, Fingerprints>, _: &M, probe: [u64; 2], (): ()) -> Result<(), ()> {
		wide::note(tables, probe)
	}

	fn find(tables: &Tables<Small, Fingerprints>, _: &M, probe: [u64; 2]) -> Option<()> {
		wide::find(tables, probe)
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
	pub(super) fn note(tables: &mut Tables<Small, Fingerprints>, probe: [u64; 2]) -> Result<(), ()> {
		tables.note::<(), Wide>(&(), probe, ())
	}

	#[inline(never)]
	pub(super) fn find(tables: &Tables<Small, Fingerprints>, probe: [u64; 2]) -> Option<()> {
		tables.find::<(), Wide>(&(), probe)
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
	type Note = ();

	fn note(&mut self, _: &M, probe: [u64; 2], (): ()) -> Result<(), ()> {
		if self.insert(probe) { Ok(()) } else { Err(()) }
	}

	fn find(&self, _: &M, probe: [u64; 2]) -> Option<()> {
		self.contains(probe).then_some(())
	}

	fn len(&self) -> usize {
		self.0.len()
	}
}

impl<M> Set<M, [u64; 2]> for Fingerprints {
	type Note = ();

	fn note(&mut self, _: &M, probe: [u64; 2], (): ()) -> Result<(), ()> {
		if self.insert(probe) { Ok(()) } else { Err(()) }
	}

	fn find(&self, _: &M, probe: [u64; 2]) -> Option<()> {
		self.contains(probe).then_some(())
	}

	fn len(&self) -> usize {
		self.len()
	}
}

/// Exact matching: a table keeps a clone of each state and compares by `Eq`.
pub(crate) struct Exact;

impl<M: Clone + Eq + Hash> Matching<M> for Exact {
	type Probe = u64;
	type Note = ();
	type Small = Dense<M>;
	type Shard = Dense<M>;

	#[inline]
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
		for (state, ()) in small.into_states() {
			let probe = Self::probe(engine, &state);
			shards.shard_mut::<M, Self>(probe).insert_unique(state, probe, ());
		}
	}
}

impl<M: Clone + Eq, N: Note> Set<M, u64> for Dense<M, N> {
	type Note = N;

	fn note(&mut self, state: &M, probe: u64, note: N) -> Result<(), N> {
		self.insert(state, probe, note)
	}

	fn find(&self, state: &M, probe: u64) -> Option<N> {
		self.find(state, probe)
	}

	fn len(&self) -> usize {
		self.len()
	}
}

/// Matching as `K` does, keeping a number of each visited state.
pub(crate) struct Numbered<K>(PhantomData<K>);

impl<M: Hash> Matching<M> for Numbered<Wide> {
	type Probe = [u64; 2];
	type Note = u32;
	type Small = Numbers;
	type Shard = Numbers;

	#[inline]
	fn probe(engine: Engine, state: &M) -> [u64; 2] {
		<Wide as Matching<M>>::probe(engine, state)
	}

	fn shard(probe: [u64; 2]) -> u64 {
		<Wide as Matching<M>>::shard(probe)
	}

	fn split(small: Numbers, shards: &mut Shards<Numbers>) {
		for kept in small.0 {
			let _ = shards.shard_mut::<M, Self>(kept.probe).insert(kept.probe, kept.number);
		}
	}

	fn same(a: (&M, [u64; 2]), b: (&M, [u64; 2])) -> bool {
		Wide::same(a, b)
	}

	fn hash(probe: [u64; 2]) -> u64 {
		<Wide as Matching<M>>::hash(probe)
	}
}

/// Fingerprints, each with its number, for a search that frees them before anything else grows.
#[derive(Default)]
pub(crate) struct Numbers(HashTable<Kept>);

/// Packed, as its padding would take a sixth more.
#[derive(Clone, Copy)]
#[repr(C, packed(4))]
struct Kept {
	probe: [u64; 2],
	number: u32,
}

impl Numbers {
	// Free of the state type and never inlined, as `wide`'s are.
	#[inline(never)]
	fn insert(&mut self, probe: [u64; 2], number: u32) -> Result<(), u32> {
		match self
			.0
			.entry(probe[0], |kept| { kept.probe } == probe, |kept| { kept.probe }[0])
		{
			Entry::Occupied(entry) => Err(entry.get().number),
			Entry::Vacant(entry) => {
				entry.insert(Kept { probe, number });
				Ok(())
			}
		}
	}

	#[inline(never)]
	fn number(&self, probe: [u64; 2]) -> Option<u32> {
		let kept = self.0.find(probe[0], |kept| { kept.probe } == probe)?;
		Some(kept.number)
	}
}

impl<M> Set<M, [u64; 2]> for Numbers {
	type Note = u32;

	fn note(&mut self, _: &M, probe: [u64; 2], number: u32) -> Result<(), u32> {
		self.insert(probe, number)
	}

	fn find(&self, _: &M, probe: [u64; 2]) -> Option<u32> {
		self.number(probe)
	}

	fn len(&self) -> usize {
		self.0.len()
	}
}

impl<M: Clone + Eq + Hash> Matching<M> for Numbered<Exact> {
	type Probe = u64;
	type Note = u32;
	type Small = Dense<M, u32>;
	type Shard = Dense<M, u32>;

	#[inline]
	fn probe(engine: Engine, state: &M) -> u64 {
		Exact::probe(engine, state)
	}

	fn shard(probe: u64) -> u64 {
		<Exact as Matching<M>>::shard(probe)
	}

	fn same(a: (&M, u64), b: (&M, u64)) -> bool {
		Exact::same(a, b)
	}

	fn hash(probe: u64) -> u64 {
		<Exact as Matching<M>>::hash(probe)
	}

	fn split(small: Dense<M, u32>, shards: &mut Shards<Dense<M, u32>>) {
		let engine = Engine::detect();
		for (state, number) in small.into_states() {
			let probe = Exact::probe(engine, &state);
			shards.shard_mut::<M, Self>(probe).insert_unique(state, probe, number);
		}
	}
}

impl<M: Clone + Eq + Hash> Visited<M, Numbered<Exact>> {
	/// Every state with its number, in no order, in chunks.
	pub(crate) fn into_chunks(self) -> Vec<Vec<(M, u32)>> {
		let tables = match self.0 {
			Tables::One(table) => vec![Some(table)],
			Tables::Sharded(shards) => shards.tables,
		};
		tables.into_iter().flatten().flat_map(Dense::into_chunks).collect()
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
	/// Mark `state` visited, keeping `note` of it if it is new, or else returning, as `Err`, what
	/// was kept.
	pub(crate) fn note(&mut self, state: &M, probe: K::Probe, note: K::Note) -> Result<(), K::Note> {
		K::note(&mut self.0, state, probe, note)
	}

	/// What was kept of `state` if it was visited, marking nothing.
	pub(crate) fn find(&self, state: &M, probe: K::Probe) -> Option<K::Note> {
		K::find(&self.0, state, probe)
	}

	/// Mark `state` visited, returning whether it is new, where nothing reads its note.
	pub(crate) fn insert(&mut self, state: &M, probe: K::Probe) -> bool {
		self.note(state, probe, K::Note::new(0)).is_ok()
	}

	/// Whether `state` was visited, marking nothing.
	pub(crate) fn contains(&self, state: &M, probe: K::Probe) -> bool {
		self.find(state, probe).is_some()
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
	fn note<M, K: Matching<M, Small = S, Shard = T>>(
		&mut self,
		state: &M,
		probe: K::Probe,
		note: K::Note,
	) -> Result<(), K::Note>
	where
		S: Set<M, K::Probe, Note = K::Note>,
		T: Set<M, K::Probe, Note = K::Note>,
	{
		match self {
			Self::One(table) if table.len() == SPLIT => {
				*self = Self::Sharded(Self::One(std::mem::take(table)).shards::<M, K>());
				self.note::<M, K>(state, probe, note)
			}
			Self::One(table) => table.note(state, probe, note),
			Self::Sharded(shards) => shards.shard_mut::<M, K>(probe).note(state, probe, note),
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

	fn find<M, K: Matching<M, Small = S, Shard = T>>(&self, state: &M, probe: K::Probe) -> Option<K::Note>
	where
		S: Set<M, K::Probe, Note = K::Note>,
		T: Set<M, K::Probe, Note = K::Note>,
	{
		match self {
			Self::One(table) => table.find(state, probe),
			Self::Sharded(shards) => shards.shard::<M, K>(probe)?.find(state, probe),
		}
	}
}

#[cfg(test)]
mod test;
