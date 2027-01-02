//! How a search tells visited states apart: by a 128-bit fingerprint of each, or of its key.

use std::borrow::Cow;
use std::hash::Hash;

use hashbrown::HashTable;
use hashbrown::hash_table::Entry;

use crate::builder::{Identity, Quotient, Symmetry};
use crate::hash::{Engine, Fingerprint};

mod dense;
mod prefix;
pub(crate) use prefix::{Compact, Prefix, Probe, SHALLOW};

use dense::Dense;
pub(crate) use dense::Index;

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

	/// An identity key also holds the queued state during the exact prefix.
	fn state(_key: Self::Key) -> M {
		unreachable!("a reduced search keeps its own queue")
	}

	/// View an identity key as its concrete state without cloning.
	fn as_state(_key: &Self::Key) -> &M {
		unreachable!("a reduced search keeps its own queue")
	}

	/// Expose an identity state slot so the shallow prefix can move it directly without cloning.
	fn take_state_key<'a>(&self, _spare: &'a mut Option<M>) -> Option<&'a mut Option<Self::Key>> {
		None
	}
}

/// A matching that can merge unequal states by key.
pub trait Reduced {}

impl<F> Reduced for Symmetry<F> {}
impl<F> Reduced for Quotient<F> {}

/// What a graph-property search may match a state by.
pub trait GraphCanonical<M>: Canonical<M> {}

/// What a liveness search may match a state by: a key that renames no fairness class.
pub trait FairCanonical<M>: GraphCanonical<M> {}

impl<M: Clone + Eq + Hash> GraphCanonical<M> for Identity {}
impl<M: Clone + Eq + Hash> FairCanonical<M> for Identity {}

impl<M, K: Clone + Eq + Hash, F: Fn(&M) -> K> GraphCanonical<M> for Quotient<F> {}
impl<M, K: Clone + Eq + Hash, F: Fn(&M) -> K> FairCanonical<M> for Quotient<F> {}
impl<M, K: Clone + Eq + Hash, F: Fn(&M) -> K> GraphCanonical<M> for Symmetry<F> {}

impl<M: Clone + Eq + Hash> Canonical<M> for Identity {
	const REDUCED: bool = false;
	const BISIMILAR: bool = true;
	type Key = M;

	fn key<'a>(&self, state: &'a M) -> Cow<'a, M> {
		Cow::Borrowed(state)
	}

	fn state(key: M) -> M {
		key
	}

	#[inline(always)]
	fn as_state(key: &M) -> &M {
		key
	}

	#[inline(always)]
	fn take_state_key<'a>(&self, spare: &'a mut Option<M>) -> Option<&'a mut Option<M>> {
		Some(spare)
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

/// The fingerprint of what `canonical` matches `state` by.
#[inline]
pub(crate) fn fingerprint<M, C: Canonical<M>>(canonical: &C, engine: Engine, state: &M) -> Fingerprint {
	engine.digest(&*canonical.key(state))
}

/// How many shards the visited states of a large search split into, as a power of two. Miri takes seconds to set up 1,024
/// of them, which each search on several threads does.
const SHARD_BITS: u32 = if cfg!(miri) { 4 } else { 10 };
pub(crate) const SHARDS: usize = 1 << SHARD_BITS;

/// Which of [`Shards`] holds `print`, by the top bits of the half its shard does not place it by.
fn shard(print: Fingerprint) -> usize {
	(print[1] >> (64 - SHARD_BITS)) as usize
}

/// A graph node. During one level, worker i numbers its discoveries from the
/// previous state count. Its share of the prefix sum is added once at the barrier.
/// Worker zero's offset is always zero, including for all finalized numbers.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Number {
	pub(crate) index: u32,
	pub(crate) worker: u32,
}

impl Number {
	pub(crate) fn resolve(self, offsets: &[u32]) -> u32 {
		self.index + offsets[self.worker as usize]
	}
}

/// What a [`Visited`] keeps beside each fingerprint. Plain searches need no target numbers.
///
/// The table operations are here so that each is a concrete function, never inlined. They are
/// then compiled once inside this crate, at its own `opt-level`, instead of in each crate that
/// checks a model.
pub(crate) trait Note: Copy + Default + Send {
	const NUMBERED: bool;
	/// One shard of a large search.
	type Set: Set<Note = Self>;

	fn new(worker: usize, index: usize) -> Self;
	fn number(self) -> Number;

	/// [`Visited::note`].
	fn note(tables: &mut Shards<Self::Set>, print: Fingerprint, note: Self) -> Result<(), Self>;
	/// Insert a batch of sequential fingerprints from a prefix split, returning the colliding index.
	fn note_batch(tables: &mut Shards<Self::Set>, prints: &[Fingerprint]) -> Result<(), usize>;
	/// [`Visited::find`].
	fn find(tables: &Shards<Self::Set>, print: Fingerprint) -> Option<Self>;
}

impl Note for () {
	const NUMBERED: bool = false;
	type Set = Fingerprints;

	fn new(_: usize, _: usize) {}
	fn number(self) -> Number {
		Number::default()
	}

	#[inline(never)]
	fn note(tables: &mut Shards<Fingerprints>, print: Fingerprint, (): ()) -> Result<(), ()> {
		tables.note(print, ())
	}

	#[inline(never)]
	fn note_batch(tables: &mut Shards<Fingerprints>, prints: &[Fingerprint]) -> Result<(), usize> {
		for (i, &print) in prints.iter().enumerate() {
			tables.note(print, ()).map_err(|()| i)?;
		}
		Ok(())
	}

	#[inline(never)]
	fn find(tables: &Shards<Fingerprints>, print: Fingerprint) -> Option<()> {
		tables.find(print)
	}
}

impl Note for Number {
	const NUMBERED: bool = true;
	type Set = Dense;

	fn new(worker: usize, index: usize) -> Self {
		Self {
			worker: worker as u32,
			index: u32::try_from(index).expect("more than 2^32 states"),
		}
	}
	fn number(self) -> Self {
		self
	}

	#[inline(never)]
	fn note(tables: &mut Shards<Dense>, print: Fingerprint, note: Self) -> Result<(), Self> {
		tables.note(print, note)
	}

	#[inline(never)]
	fn note_batch(tables: &mut Shards<Dense>, prints: &[Fingerprint]) -> Result<(), usize> {
		for (i, &print) in prints.iter().enumerate() {
			tables.note(print, Self::new(0, i)).map_err(|_| i)?;
		}
		Ok(())
	}

	#[inline(never)]
	fn find(tables: &Shards<Dense>, print: Fingerprint) -> Option<Self> {
		tables.find(print)
	}
}

/// Visited fingerprints, each with its note.
pub(crate) trait Set: Default + Send {
	type Note: Note;

	/// A shard sized for `capacity` entries, or empty when zero.
	fn with_capacity(capacity: usize) -> Self;

	/// Mark `print` visited, keeping `note` of it if it is new, or else returning, as `Err`, what
	/// was kept.
	fn note(&mut self, print: Fingerprint, note: Self::Note) -> Result<(), Self::Note>;

	/// What was kept of `print` if it was visited, marking nothing.
	fn find(&self, print: Fingerprint) -> Option<Self::Note>;

	/// Resolve the newly appended suffix, if the table numbers states.
	fn resolve(&mut self, before: usize, offsets: &[u32]);
}

/// Fingerprints alone.
#[derive(Default)]
pub(crate) struct Fingerprints(HashTable<Fingerprint>);

impl Set for Fingerprints {
	type Note = ();

	fn with_capacity(capacity: usize) -> Self {
		if capacity == 0 {
			Self::default()
		} else {
			Self(HashTable::with_capacity(capacity))
		}
	}

	#[inline]
	fn note(&mut self, print: Fingerprint, (): ()) -> Result<(), ()> {
		match self.0.entry(print[0], |kept| *kept == print, |kept| kept[0]) {
			Entry::Occupied(_) => Err(()),
			Entry::Vacant(entry) => {
				entry.insert(print);
				Ok(())
			}
		}
	}

	#[inline]
	fn find(&self, print: Fingerprint) -> Option<()> {
		self.0.find(print[0], |kept| *kept == print).map(|_| ())
	}

	fn resolve(&mut self, _: usize, _: &[u32]) {}
}

impl Visited<Number> {
	/// Free the slots, keeping only the fingerprint and final node number for replay.
	pub(crate) fn into_chunks(self) -> Vec<Vec<(Fingerprint, Number)>> {
		self.0.tables.into_iter().flat_map(Dense::into_chunks).collect()
	}
}

/// Which of the `parts` a [`Visited`] splits into holds `print`.
pub(crate) fn part(print: Fingerprint, parts: usize) -> usize {
	// The last run starting at or before the shard, inverting `first`.
	((shard(print) + 1) * parts - 1) / SHARDS
}

/// The first shard of the `i`th of `parts` consecutive runs of shards.
fn first(i: usize, parts: usize) -> usize {
	i * SHARDS / parts
}

/// Tables split by [`shard`], each growing on its own, so a growing set holds two copies of one
/// shard rather than of the whole.
pub(crate) struct Shards<T> {
	/// The index of the first shard held, 0 unless this is a part.
	first: usize,
	/// Empty `HashTable`s allocate nothing, so keeping shards inline avoids an `Option` branch on
	/// every lookup.
	tables: Vec<T>,
}

impl<T> Shards<T> {
	#[cfg(test)]
	fn new() -> Self
	where
		T: Default,
	{
		Self {
			first: 0,
			tables: (0..SHARDS).map(|_| T::default()).collect(),
		}
	}

	fn with_each(mut make: impl FnMut() -> T) -> Self {
		Self {
			first: 0,
			tables: (0..SHARDS).map(|_| make()).collect(),
		}
	}

	#[inline]
	fn get(&self, shard: usize) -> &T {
		&self.tables[shard - self.first]
	}

	#[inline]
	fn get_mut(&mut self, shard: usize) -> &mut T {
		&mut self.tables[shard - self.first]
	}
}

/// How many exact keys fit before the first miss needs shards.
pub(crate) const SPLIT: usize = if cfg!(miri) { 1 << 6 } else { 1 << 14 };

/// The visited states of a search, or a part of them.
pub(crate) struct Visited<N: Note = ()>(Shards<N::Set>);

impl<N: Note> Visited<N> {
	/// A worker owns no shards until the prefix splits or a deal assigns
	/// it a partition. This placeholder cannot be probed or inserted into.
	pub(crate) fn undealt() -> Self {
		Self(Shards {
			first: 0,
			tables: Vec::new(),
		})
	}

	pub(crate) fn take(&mut self) -> Self {
		std::mem::replace(self, Self::undealt())
	}

	/// Mark `print` visited, keeping `note` of it if it is new, or else returning, as `Err`, what
	/// was kept.
	pub(crate) fn note(&mut self, print: Fingerprint, note: N) -> Result<(), N> {
		N::note(&mut self.0, print, note)
	}

	/// What was kept of `print` if it was visited, marking nothing.
	pub(crate) fn find(&self, print: Fingerprint) -> Option<N> {
		N::find(&self.0, print)
	}

	pub(crate) fn resolve(&mut self, before: usize, offsets: &[u32]) {
		for table in &mut self.0.tables {
			table.resolve(before, offsets);
		}
	}

	/// Split into `count` parts, each holding the fingerprints of that [`part`].
	pub(crate) fn split(self, count: usize) -> Vec<Self> {
		if count == 1 {
			return vec![self];
		}
		let mut tables = self.0.tables;
		assert_eq!(tables.len(), SHARDS, "split a part");
		let mut parts: Vec<_> = (0..count)
			.rev()
			.map(|i| {
				let first = first(i, count);
				let tables = tables.split_off(first);
				Self(Shards { first, tables })
			})
			.collect();
		parts.reverse();
		parts
	}

	/// Undo a [`split`](Visited::split), given every part in order.
	pub(crate) fn join(parts: impl IntoIterator<Item = Self>) -> Self {
		let mut parts = parts.into_iter();
		let mut whole = parts.next().expect("a part").0;
		for Self(mut part) in parts {
			assert_eq!(part.first, whole.tables.len(), "joined parts out of order");
			whole.tables.append(&mut part.tables);
		}
		assert_eq!((whole.first, whole.tables.len()), (0, SHARDS), "joined some parts");
		Self(whole)
	}
}

impl<T: Set> Shards<T> {
	#[inline]
	fn note(&mut self, print: Fingerprint, note: T::Note) -> Result<(), T::Note> {
		self.get_mut(shard(print)).note(print, note)
	}

	#[inline]
	fn find(&self, print: Fingerprint) -> Option<T::Note> {
		self.get(shard(print)).find(print)
	}
}

fn split_shard_capacity(expected: usize) -> usize {
	if expected >= SHARDS * 4 {
		// Splitting at `SPLIT` already fills `SPLIT / SHARDS` (16) entries per
		// shard, which hashbrown rounds to 32 buckets (capacity 28), avoiding
		// all four small-table resizes during split without raising peak heap.
		expected / SHARDS
	} else {
		0
	}
}

impl<N: Note> Compact for Visited<N> {
	fn with_expected(expected: usize) -> Self {
		let per_shard = split_shard_capacity(expected);
		Self(Shards::with_each(|| N::Set::with_capacity(per_shard)))
	}

	fn insert(&mut self, print: Fingerprint, index: u32) -> Result<(), u32> {
		self.note(print, N::new(0, index as usize))
			.map_err(|note| note.number().index)
	}

	fn insert_batch(&mut self, prints: &[Fingerprint]) -> Result<(), usize> {
		N::note_batch(&mut self.0, prints)
	}

	fn find(&self, print: Fingerprint) -> Option<u32> {
		self.find(print).map(|note| note.number().index)
	}
}

impl Compact for Index {
	fn with_expected(expected: usize) -> Self {
		// `Slots` stores 4-byte `u32` indices (344 KiB across 1,024 64-bucket
		// shards), and rehashing it chases `self.keys` per entry; doubling the
		// initial per-shard capacity avoids the 32->64 rehash at 1.000x peak heap.
		Self::with_shard_capacity(split_shard_capacity(expected) * 2)
	}

	fn insert(&mut self, print: Fingerprint, index: u32) -> Result<(), u32> {
		let new = self.insert(print)?;
		debug_assert_eq!(new, index);
		Ok(())
	}

	fn insert_batch(&mut self, prints: &[Fingerprint]) -> Result<(), usize> {
		self.insert_batch(prints)
	}

	fn find(&self, print: Fingerprint) -> Option<u32> {
		self.find(print)
	}
}

#[cfg(test)]
mod test;
