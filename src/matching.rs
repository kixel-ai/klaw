//! How a search tells visited states apart: by a 128-bit fingerprint of each, or of its key.

use std::borrow::Cow;
use std::hash::Hash;

use hashbrown::HashTable;
use hashbrown::hash_table::Entry;

use crate::builder::{Identity, Quotient, Symmetry};
use crate::hash::{Engine, Fingerprint};

mod dense;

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
	/// A whole short search or one shard of a large one.
	type Set: Set<Note = Self>;

	fn new(worker: usize, index: usize) -> Self;
	fn number(self) -> Number;

	/// [`Visited::note`].
	fn note(tables: &mut Tables<Self::Set>, print: Fingerprint, note: Self) -> Result<(), Self>;
	/// [`Visited::find`].
	fn find(tables: &Tables<Self::Set>, print: Fingerprint) -> Option<Self>;
	/// The shards `tables` keep, or move into.
	fn shards(tables: Tables<Self::Set>) -> Shards<Self::Set>;
}

impl Note for () {
	const NUMBERED: bool = false;
	type Set = Fingerprints;

	fn new(_: usize, _: usize) {}
	fn number(self) -> Number {
		Number::default()
	}

	#[inline(never)]
	fn note(tables: &mut Tables<Fingerprints>, print: Fingerprint, (): ()) -> Result<(), ()> {
		tables.note(print, ())
	}

	#[inline(never)]
	fn find(tables: &Tables<Fingerprints>, print: Fingerprint) -> Option<()> {
		tables.find(print)
	}

	#[inline(never)]
	fn shards(tables: Tables<Fingerprints>) -> Shards<Fingerprints> {
		tables.shards()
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
	fn note(tables: &mut Tables<Dense>, print: Fingerprint, note: Self) -> Result<(), Self> {
		tables.note(print, note)
	}

	#[inline(never)]
	fn find(tables: &Tables<Dense>, print: Fingerprint) -> Option<Self> {
		tables.find(print)
	}

	#[inline(never)]
	fn shards(tables: Tables<Dense>) -> Shards<Dense> {
		tables.shards()
	}
}

/// Visited fingerprints, each with its note.
pub(crate) trait Set: Default + Send {
	type Note: Note;

	/// Mark `print` visited, keeping `note` of it if it is new, or else returning, as `Err`, what
	/// was kept.
	fn note(&mut self, print: Fingerprint, note: Self::Note) -> Result<(), Self::Note>;

	/// What was kept of `print` if it was visited, marking nothing.
	fn find(&self, print: Fingerprint) -> Option<Self::Note>;

	/// How many states are visited.
	fn len(&self) -> usize;

	/// Every fingerprint visited.
	fn into_prints(self) -> impl Iterator<Item = (Fingerprint, Self::Note)>;

	/// Resolve the newly appended suffix, if the table numbers states.
	fn resolve(&mut self, before: usize, offsets: &[u32]);
}

/// Fingerprints alone.
#[derive(Default)]
pub(crate) struct Fingerprints(HashTable<Fingerprint>);

impl Set for Fingerprints {
	type Note = ();

	fn note(&mut self, print: Fingerprint, (): ()) -> Result<(), ()> {
		match self.0.entry(print[0], |kept| *kept == print, |kept| kept[0]) {
			Entry::Occupied(_) => Err(()),
			Entry::Vacant(entry) => {
				entry.insert(print);
				Ok(())
			}
		}
	}

	fn find(&self, print: Fingerprint) -> Option<()> {
		self.0.find(print[0], |kept| *kept == print).map(|_| ())
	}

	fn len(&self) -> usize {
		self.0.len()
	}

	fn into_prints(self) -> impl Iterator<Item = (Fingerprint, ())> {
		self.0.into_iter().map(|print| (print, ()))
	}

	fn resolve(&mut self, _: usize, _: &[u32]) {}
}

impl Visited<Number> {
	/// Free the slots, keeping only the fingerprint and final node number for replay.
	pub(crate) fn into_chunks(self) -> Vec<Vec<(Fingerprint, Number)>> {
		let tables = match self.0 {
			Tables::One(table) => vec![Some(table)],
			Tables::Sharded(shards) => shards.tables,
		};
		tables.into_iter().flatten().flat_map(Dense::into_chunks).collect()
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

	fn get(&self, shard: usize) -> Option<&T> {
		self.tables[shard - self.first].as_ref()
	}

	fn get_mut(&mut self, shard: usize) -> &mut T
	where
		T: Default,
	{
		self.tables[shard - self.first].get_or_insert_default()
	}
}

/// How many states a [`Visited`] keeps in one table before moving them into shards.
pub(crate) const SPLIT: usize = if cfg!(miri) { 1 << 6 } else { 1 << 14 };

/// The visited states of a search, or a part of them.
pub(crate) struct Visited<N: Note = ()>(Tables<N::Set>);

impl<N: Note> Default for Visited<N> {
	fn default() -> Self {
		Self(Tables::default())
	}
}

impl<N: Note> Visited<N> {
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
		match &mut self.0 {
			Tables::One(table) => table.resolve(before, offsets),
			Tables::Sharded(shards) => {
				for table in shards.tables.iter_mut().flatten() {
					table.resolve(before, offsets);
				}
			}
		}
	}

	/// Split into `count` parts, each holding the fingerprints of that [`part`].
	pub(crate) fn split(self, count: usize) -> Vec<Self> {
		if count == 1 {
			return vec![self];
		}
		let mut tables = N::shards(self.0).tables;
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
	One(T),
	Sharded(Shards<T>),
}

impl<T: Default> Default for Tables<T> {
	fn default() -> Self {
		Self::One(T::default())
	}
}

impl<T: Default> Tables<T> {
	fn get(&self, shard: usize) -> Option<&T> {
		match self {
			Self::One(table) => Some(table),
			Self::Sharded(shards) => shards.get(shard),
		}
	}

	fn get_mut(&mut self, shard: usize) -> &mut T {
		match self {
			Self::One(table) => table,
			Self::Sharded(shards) => shards.get_mut(shard),
		}
	}
}

impl<T: Set> Tables<T> {
	fn note(&mut self, print: Fingerprint, note: T::Note) -> Result<(), T::Note> {
		if let Self::One(table) = self
			&& table.len() == SPLIT
		{
			*self = Self::Sharded(std::mem::take(self).shards());
		}
		self.get_mut(shard(print)).note(print, note)
	}

	#[cold]
	#[inline(never)]
	fn shards(self) -> Shards<T> {
		match self {
			Self::One(table) => {
				let mut shards = Shards::<T>::new();
				for (print, note) in table.into_prints() {
					let new = shards.get_mut(shard(print)).note(print, note).is_ok();
					debug_assert!(new, "distinct fingerprints");
				}
				shards
			}
			Self::Sharded(shards) => shards,
		}
	}

	fn find(&self, print: Fingerprint) -> Option<T::Note> {
		self.get(shard(print))?.find(print)
	}
}

#[cfg(test)]
mod test;
