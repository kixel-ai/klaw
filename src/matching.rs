//! How a search tells visited states apart: by a 128-bit fingerprint of each, or of its key.

use std::borrow::Cow;
use std::hash::Hash;

use crate::builder::{Identity, Quotient, Symmetry};
use crate::hash::{Engine, Fingerprint};

mod dense;
mod prefix;
pub(crate) use prefix::{Compact, Prefix, Probe, SHALLOW};

use dense::Dense;
pub(crate) use dense::Index;

/// Maximum candidates batched together in serial sharded BFS (`<= 32` to fit in a `u32` hit mask).
pub(crate) const SERIAL_BATCH: usize = if cfg!(miri) { 8 } else { 32 };

/// Empty slot sentinel inside flat 64-byte fingerprint buckets.
/// The actual `[0, 0]` fingerprint is tracked out-of-band so all `2^128` patterns stay lossless.
pub(crate) const EMPTY: Fingerprint = [0, 0];

/// Map a 64-bit uniform hash into `0..len` in a single widening multiply (Lemire's fast range).
#[inline(always)]
pub(crate) fn fast_range(hash: u64, len: usize) -> usize {
	((u128::from(hash) * u128::from(len as u64)) >> 64) as usize
}

/// Geometric bucket growth: double while small (`< 256` buckets per shard), step by `3/2` and
/// `4/3` through `4096` (avoiding 2x memory cliffs on medium/large models like `abp` and
/// `credit-four`), then step by `5/4`, `6/5`, `4/3` (`2^k`, `5*2^{k-2}`, `3*2^{k-1}`) above
/// `4096` so 20M–100M+ state tables stay `64 KiB`-aligned without 2x cliffs.
#[inline]
pub(crate) fn next_buckets(current: usize) -> usize {
	if current == 0 {
		if cfg!(miri) { 2 } else { 8 }
	} else if current < 256 {
		current * 2
	} else if current < 4096 {
		if current.is_power_of_two() {
			current + (current >> 1)
		} else {
			(current / 3) * 4
		}
	} else {
		let odd = current >> current.trailing_zeros();
		match odd {
			1 => current + (current >> 2), // 2^k -> 5 * 2^{k-2}
			5 => (current / 5) * 6,        // 5 * 2^{k-2} -> 3 * 2^{k-1}
			_ => (current / 3) * 4,        // 3 * 2^{k-1} -> 2^{k+1}
		}
	}
}

/// Initial bucket count sized to hold `entries` at `7/8` load (`SLOTS` per 64-byte bucket).
#[inline]
pub(crate) fn buckets_for<const SLOTS: usize>(entries: usize) -> usize {
	if entries == 0 {
		return 0;
	}
	// Need `buckets * SLOTS * 7 / 8 >= entries` and strictly `< buckets * SLOTS`.
	let needed_slots = (entries * 8).div_ceil(7).max(entries + 1);
	let needed_buckets = needed_slots.div_ceil(SLOTS).max(2);
	if needed_buckets <= 256 {
		needed_buckets.next_power_of_two()
	} else {
		let mut b = 256;
		while b < needed_buckets {
			b = next_buckets(b);
		}
		b
	}
}

/// Maximum entries before a shard of `buckets` grows (`7/8` load, strictly `< buckets * SLOTS`).
#[inline]
pub(crate) fn bucket_limit<const SLOTS: usize>(buckets: usize) -> u32 {
	if buckets == 0 {
		return 0;
	}
	let slots = buckets * SLOTS;
	let limit = ((slots * 7) / 8).min(slots - 1);
	u32::try_from(limit).expect("shard fits in u32")
}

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
#[inline(always)]
pub(crate) fn shard(print: Fingerprint) -> usize {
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
	/// Touch all primary cache lines for `prints` (up to [`SERIAL_BATCH`]) and insert new entries
	/// in one pass, returning a bitmask of newly admitted entries (`1` = new, `0` = already seen
	/// or duplicate of an earlier entry in `prints`) and filling `ids[i]` for numbered tables.
	fn note_serial_batch(tables: &mut Shards<Self::Set>, prints: &[Fingerprint], next_id: u32, ids: &mut [u32]) -> u32;
	/// Batched bin lookup and insertion for a parallel worker partition (up to 64 prints).
	/// Returns a bitmask of newly admitted entries and fills `edges[i].1` for numbered tables.
	fn note_bin(
		tables: &mut Shards<Self::Set>,
		prints: &[Fingerprint],
		worker: usize,
		next: usize,
		edges: &mut [(usize, Number)],
	) -> u64;
	/// Issue concurrent read-only primary-bucket cache-line loads for a chunk of fingerprints.
	fn touch_bin(tables: &Shards<Self::Set>, prints: &[Fingerprint]);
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
		for (chunk_idx, chunk) in prints.chunks(SERIAL_BATCH).enumerate() {
			tables.touch_primary(chunk);
			let base = chunk_idx * SERIAL_BATCH;
			for (offset, &print) in chunk.iter().enumerate() {
				tables.note(print, ()).map_err(|()| base + offset)?;
			}
		}
		Ok(())
	}

	#[inline(never)]
	fn find(tables: &Shards<Fingerprints>, print: Fingerprint) -> Option<()> {
		tables.find(print)
	}

	#[inline(never)]
	fn note_serial_batch(tables: &mut Shards<Fingerprints>, prints: &[Fingerprint], _: u32, _: &mut [u32]) -> u32 {
		debug_assert!(prints.len() <= 32);
		tables.touch_primary(prints);
		let mut new_mask = 0u32;
		for (i, &print) in prints.iter().enumerate() {
			if tables.note(print, ()).is_ok() {
				new_mask |= 1u32 << i;
			}
		}
		new_mask
	}

	#[inline(never)]
	fn note_bin(
		tables: &mut Shards<Fingerprints>,
		prints: &[Fingerprint],
		_: usize,
		_: usize,
		_: &mut [(usize, Number)],
	) -> u64 {
		debug_assert!(prints.len() <= 64);
		let mut new = 0u64;
		// Issue primary cache-line loads in chunks of 32 so all loads fit inside the core ROB/MABs.
		for (chunk_idx, chunk) in prints.chunks(32).enumerate() {
			tables.touch_primary(chunk);
			let base = chunk_idx * 32;
			for (offset, &print) in chunk.iter().enumerate() {
				if tables.note(print, ()).is_ok() {
					new |= 1u64 << (base + offset);
				}
			}
		}
		new
	}
	#[inline(never)]
	fn touch_bin(tables: &Shards<Fingerprints>, prints: &[Fingerprint]) {
		tables.touch_primary(prints);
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
		for (chunk_idx, chunk) in prints.chunks(SERIAL_BATCH).enumerate() {
			tables.touch_primary(chunk);
			let base = chunk_idx * SERIAL_BATCH;
			for (offset, &print) in chunk.iter().enumerate() {
				tables
					.note(print, Self::new(0, base + offset))
					.map_err(|_| base + offset)?;
			}
		}
		Ok(())
	}

	#[inline(never)]
	fn find(tables: &Shards<Dense>, print: Fingerprint) -> Option<Self> {
		tables.find(print)
	}

	#[inline(never)]
	fn note_serial_batch(tables: &mut Shards<Dense>, prints: &[Fingerprint], mut next_id: u32, ids: &mut [u32]) -> u32 {
		debug_assert!(prints.len() <= 32);
		tables.touch_primary(prints);
		let mut new_mask = 0u32;
		for (i, &print) in prints.iter().enumerate() {
			match tables.note(print, Self::new(0, next_id as usize)) {
				Ok(()) => {
					ids[i] = next_id;
					next_id += 1;
					new_mask |= 1u32 << i;
				}
				Err(found) => {
					ids[i] = found.index;
				}
			}
		}
		new_mask
	}

	#[inline(never)]
	fn note_bin(
		tables: &mut Shards<Dense>,
		prints: &[Fingerprint],
		worker: usize,
		mut next: usize,
		edges: &mut [(usize, Number)],
	) -> u64 {
		debug_assert!(prints.len() <= 64);
		let mut new = 0u64;
		for (chunk_idx, chunk) in prints.chunks(32).enumerate() {
			tables.touch_primary(chunk);
			let base = chunk_idx * 32;
			for (offset, &print) in chunk.iter().enumerate() {
				let i = base + offset;
				let number = Self::new(worker, next);
				let to = match tables.note(print, number) {
					Ok(()) => {
						new |= 1u64 << i;
						next += 1;
						number
					}
					Err(existing) => existing,
				};
				edges[i].1 = to;
			}
		}
		new
	}
	#[inline(never)]
	fn touch_bin(tables: &Shards<Dense>, prints: &[Fingerprint]) {
		tables.touch_primary(prints);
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

	/// Read one word of `print`'s primary 64-byte cache line so the CPU can overlap DRAM fills.
	fn touch(&self, print: Fingerprint) -> u64;

	/// Whether this shard is large enough that the whole table likely exceeds L2/L3 cache.
	fn needs_touch(&self) -> bool;

	/// Resolve the newly appended suffix, if the table numbers states.
	fn resolve(&mut self, before: usize, offsets: &[u32]);
}

/// Four 128-bit fingerprints packed into one 64-byte cache line.
#[repr(align(64))]
#[derive(Clone, Copy, Default)]
struct Bucket([Fingerprint; 4]);

const _: () = assert!(size_of::<Bucket>() == 64 && align_of::<Bucket>() == 64);

/// Top bit of `Fingerprints::len_and_zero` records the `[0, 0]` sentinel fingerprint losslessly.
const ZERO_BIT: u32 = 1 << 31;
const LEN_MASK: u32 = !ZERO_BIT;

/// Lossless 128-bit fingerprint set backed by 64-byte cache-line buckets (`24 B` inline header).
#[derive(Default)]
pub(crate) struct Fingerprints {
	buckets: Box<[Bucket]>,
	len_and_zero: u32,
	limit: u32,
}

const _: () = assert!(size_of::<Fingerprints>() == 2 * size_of::<usize>() + 8);

impl Fingerprints {
	#[inline(always)]
	fn bucket_len(&self) -> u32 {
		self.len_and_zero & LEN_MASK
	}

	#[inline(always)]
	fn has_zero(&self) -> bool {
		self.len_and_zero & ZERO_BIT != 0
	}

	#[cold]
	#[inline(never)]
	fn grow(&mut self) {
		let new_n = next_buckets(self.buckets.len());
		let mut next = vec![Bucket::default(); new_n].into_boxed_slice();
		for bucket in &self.buckets {
			for &fp in &bucket.0 {
				if fp == EMPTY {
					break;
				}
				let mut idx = fast_range(fp[0], new_n);
				loop {
					let dst = &mut next[idx].0;
					if dst[3] == EMPTY {
						let slot = if dst[0] == EMPTY {
							0
						} else if dst[1] == EMPTY {
							1
						} else if dst[2] == EMPTY {
							2
						} else {
							3
						};
						dst[slot] = fp;
						break;
					}
					idx += 1;
					if idx == new_n {
						idx = 0;
					}
				}
			}
		}
		self.buckets = next;
		self.limit = bucket_limit::<4>(new_n);
	}

	#[cold]
	#[inline(never)]
	fn grow_and_insert(&mut self, print: Fingerprint) {
		self.grow();
		let n = self.buckets.len();
		let mut idx = fast_range(print[0], n);
		loop {
			let b = &mut self.buckets[idx].0;
			if b[3] == EMPTY {
				let slot = if b[0] == EMPTY {
					0
				} else if b[1] == EMPTY {
					1
				} else if b[2] == EMPTY {
					2
				} else {
					3
				};
				b[slot] = print;
				self.len_and_zero += 1;
				return;
			}
			idx += 1;
			if idx == n {
				idx = 0;
			}
		}
	}
}

impl Set for Fingerprints {
	type Note = ();

	fn with_capacity(capacity: usize) -> Self {
		let buckets = buckets_for::<4>(capacity);
		if buckets == 0 {
			Self::default()
		} else {
			Self {
				buckets: vec![Bucket::default(); buckets].into_boxed_slice(),
				len_and_zero: 0,
				limit: bucket_limit::<4>(buckets),
			}
		}
	}

	#[inline]
	fn note(&mut self, print: Fingerprint, (): ()) -> Result<(), ()> {
		if print == EMPTY {
			if self.has_zero() {
				return Err(());
			}
			self.len_and_zero |= ZERO_BIT;
			return Ok(());
		}
		let n = self.buckets.len();
		if n == 0 {
			self.grow_and_insert(print);
			return Ok(());
		}
		let p0 = print[0];
		let mut idx = fast_range(p0, n);
		loop {
			let b = &self.buckets[idx].0;
			if ((b[0][0] == p0) | (b[1][0] == p0) | (b[2][0] == p0) | (b[3][0] == p0))
				&& ((b[0] == print) | (b[1] == print) | (b[2] == print) | (b[3] == print))
			{
				return Err(());
			}
			// Buckets fill strictly in slot order 0..4 with no deletions, so `b[3] == EMPTY`
			// uniquely determines whether the bucket has an empty slot.
			if b[3] == EMPTY {
				if self.bucket_len() >= self.limit {
					self.grow_and_insert(print);
					return Ok(());
				}
				let slot = if b[0] == EMPTY {
					0
				} else if b[1] == EMPTY {
					1
				} else if b[2] == EMPTY {
					2
				} else {
					3
				};
				self.buckets[idx].0[slot] = print;
				self.len_and_zero += 1;
				return Ok(());
			}
			idx += 1;
			if idx == n {
				idx = 0;
			}
		}
	}

	#[inline]
	fn find(&self, print: Fingerprint) -> Option<()> {
		if print == EMPTY {
			return self.has_zero().then_some(());
		}
		let n = self.buckets.len();
		if n == 0 {
			return None;
		}
		let p0 = print[0];
		let mut idx = fast_range(p0, n);
		loop {
			let b = &self.buckets[idx].0;
			if ((b[0][0] == p0) | (b[1][0] == p0) | (b[2][0] == p0) | (b[3][0] == p0))
				&& ((b[0] == print) | (b[1] == print) | (b[2] == print) | (b[3] == print))
			{
				return Some(());
			}
			if b[3] == EMPTY {
				return None;
			}
			idx += 1;
			if idx == n {
				idx = 0;
			}
		}
	}

	#[inline(always)]
	fn touch(&self, print: Fingerprint) -> u64 {
		let n = self.buckets.len();
		if n != 0 {
			self.buckets[fast_range(print[0], n)].0[0][0]
		} else {
			0
		}
	}

	#[inline(always)]
	fn needs_touch(&self) -> bool {
		// >= 256 buckets/shard * 64 B * 1024 shards = 16 MiB (exceeds L2 and begins spilling L3).
		self.buckets.len() >= 256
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
	/// Empty shards allocate nothing, so keeping them inline avoids an `Option` branch on every
	/// lookup while keeping all 1,024 24-byte headers inside L1d.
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

	/// Look up and admit a parallel worker's bin of up to 64 fingerprints in one batched call.
	pub(crate) fn note_bin(
		&mut self,
		prints: &[Fingerprint],
		worker: usize,
		next: usize,
		edges: &mut [(usize, Number)],
	) -> u64 {
		N::note_bin(&mut self.0, prints, worker, next, edges)
	}

	/// Touch primary cache lines for a chunk of bin fingerprints before stepping through them
	/// with per-entry validation (used when an edge observer or liveness recorder needs locks held).
	pub(crate) fn touch_bin(&self, prints: &[Fingerprint]) {
		N::touch_bin(&self.0, prints);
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

	/// Issue independent read-only primary-bucket cache-line loads for every fingerprint in `prints`
	/// when the table exceeds on-chip L2/L3 cache so the CPU overlaps DRAM fills without `unsafe`.
	#[inline]
	fn touch_primary(&self, prints: &[Fingerprint]) {
		if self.tables.is_empty() || !self.tables[0].needs_touch() {
			return;
		}
		let mut acc = 0u64;
		for &print in prints {
			acc ^= self.get(shard(print)).touch(print);
		}
		std::hint::black_box(acc);
	}
}

fn split_shard_capacity(expected: usize) -> usize {
	if expected >= SHARDS * 4 {
		// Splitting at `SPLIT` already fills `SPLIT / SHARDS` (16) entries per shard.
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

	fn note_serial_batch(&mut self, prints: &[Fingerprint], next_id: u32, ids: &mut [u32]) -> u32 {
		N::note_serial_batch(&mut self.0, prints, next_id, ids)
	}

	#[inline]
	fn wants_batch(&self) -> bool {
		cfg!(test) || self.0.tables.first().is_some_and(Set::needs_touch)
	}
}

impl Compact for Index {
	fn with_expected(expected: usize) -> Self {
		Self::with_shard_capacity(split_shard_capacity(expected))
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

	fn note_serial_batch(&mut self, prints: &[Fingerprint], next_id: u32, ids: &mut [u32]) -> u32 {
		debug_assert_eq!(self.len(), next_id as usize);
		self.note_serial_batch(prints, ids)
	}

	#[inline]
	fn wants_batch(&self) -> bool {
		cfg!(test) || self.wants_batch()
	}
}

#[cfg(test)]
mod test;
