//! The caller owns every exact key, including in a parallel search. A projected
//! key need not be Send. Only fingerprints ever cross a worker boundary.

use std::borrow::Cow;
use std::collections::VecDeque;
use std::hash::Hash;

use super::{SPLIT, bucket_limit};
use crate::hash::{Digest, Engine, Fingerprint};
use crate::search::{At, Node};

/// The result of probing the unsharded prefix.
pub(crate) enum Probe {
	Hit(u32),
	New,
	/// A miss with no room. The caller either reports a bound or splits.
	Miss,
}

/// Eight packed `u64` tag+index slots in a single 64-byte cache line.
/// `0` marks an empty slot; occupied slots store `tag(print) | (index + 1)`.
#[repr(align(64))]
#[derive(Clone, Copy, Default)]
struct PrefixBucket([u64; 8]);

const _: () = assert!(size_of::<PrefixBucket>() == 64 && align_of::<PrefixBucket>() == 64);

/// Low bits hold `index + 1` in `1..=SPLIT` so `0` stays strictly reserved for empty slots.
const INDEX_BITS: u32 = SPLIT.trailing_zeros() + 1;
const INDEX_MASK: u64 = (1u64 << INDEX_BITS) - 1;
const TAG_MASK: u64 = !INDEX_MASK;

#[inline(always)]
fn tag(print: Fingerprint) -> u64 {
	print[0] & TAG_MASK
}

#[inline(always)]
fn pack_slot(print: Fingerprint, index: usize) -> u64 {
	tag(print) | (index as u64 + 1)
}

/// Coordinates of an empty slot found during a read-only probe, written only after
/// user `Clone`/`Drop` succeeds so unwinding leaves [`Slots`] untouched.
struct VacantSlot {
	bucket: usize,
	slot: usize,
}

/// Each slot packs `index + 1` in its low 15 bits (7 under Miri) and a 49-bit fingerprint
/// tag (57-bit under Miri) in its high bits. On a tag match, comparing `*kept == *key`
/// directly avoids re-hashing on every hit; only an unequal contender re-hashes
/// to distinguish a rare tag collision from a 128-bit hash collision. Every shallow
/// key is also re-hashed once on `split` against `digest` to catch unstable `Hash`.
#[derive(Default)]
struct Slots {
	buckets: Box<[PrefixBucket]>,
	len: usize,
	limit: usize,
}

#[inline(always)]
fn bucket_index(tag: u64, mask: usize) -> usize {
	((tag >> INDEX_BITS) as usize) & mask
}

impl Slots {
	#[inline(always)]
	fn len(&self) -> usize {
		self.len
	}

	#[inline(always)]
	fn limit(&self) -> usize {
		self.limit
	}

	#[cfg_attr(not(debug_assertions), inline)]
	#[cfg_attr(debug_assertions, inline(never))]
	fn find_tag(&self, print: Fingerprint) -> Option<u32> {
		let n = self.buckets.len();
		if n == 0 {
			return None;
		}
		let mask = n - 1;
		let tag = tag(print);
		let mut idx = bucket_index(tag, mask);
		loop {
			let b = &self.buckets[idx].0;
			for &s in b {
				if s == 0 {
					return None;
				}
				if (s & TAG_MASK) == tag {
					return Some(((s & INDEX_MASK) - 1) as u32);
				}
			}
			idx = (idx + 1) & mask;
		}
	}

	#[cfg_attr(not(debug_assertions), inline)]
	#[cfg_attr(debug_assertions, inline(never))]
	fn entry_or_tag(&self, print: Fingerprint) -> Result<VacantSlot, u32> {
		let n = self.buckets.len();
		debug_assert!(n > 0 && self.len < self.limit);
		let mask = n - 1;
		let tag = tag(print);
		let mut idx = bucket_index(tag, mask);
		loop {
			let b = &self.buckets[idx].0;
			for (slot, &s) in b.iter().enumerate() {
				if s == 0 {
					return Ok(VacantSlot { bucket: idx, slot });
				}
				if (s & TAG_MASK) == tag {
					return Err(((s & INDEX_MASK) - 1) as u32);
				}
			}
			idx = (idx + 1) & mask;
		}
	}

	#[inline(always)]
	fn insert_vacant(&mut self, vacant: VacantSlot, print: Fingerprint, index: usize) {
		debug_assert_eq!(self.buckets[vacant.bucket].0[vacant.slot], 0);
		self.buckets[vacant.bucket].0[vacant.slot] = pack_slot(print, index);
		self.len += 1;
	}

	#[cold]
	#[inline(never)]
	fn find_collision(&self, print: Fingerprint, skip: u32, matches: &mut dyn FnMut(usize) -> bool) -> Option<u32> {
		let n = self.buckets.len();
		if n == 0 {
			return None;
		}
		let mask = n - 1;
		let tag = tag(print);
		let mut idx = bucket_index(tag, mask);
		loop {
			let b = &self.buckets[idx].0;
			for &s in b {
				if s == 0 {
					return None;
				}
				if (s & TAG_MASK) == tag {
					let entry = ((s & INDEX_MASK) - 1) as u32;
					if entry != skip && matches(entry as usize) {
						return Some(entry);
					}
				}
			}
			idx = (idx + 1) & mask;
		}
	}

	#[cold]
	#[inline(never)]
	fn grow(&mut self) {
		let old_n = self.buckets.len();
		// Power-of-two bucket counts keep probing to a 1-cycle bitmask; grow fourfold through the
		// first block to stay within short-search allocation budgets, then double (`2048 -> 4096`).
		let new_n = if old_n == 0 {
			4
		} else if old_n * 8 < BLOCK {
			old_n * 4
		} else {
			old_n * 2
		};
		let mask = new_n - 1;
		let mut next = vec![PrefixBucket::default(); new_n].into_boxed_slice();
		for bucket in &self.buckets {
			for &s in &bucket.0 {
				if s == 0 {
					break;
				}
				let mut idx = bucket_index(s & TAG_MASK, mask);
				loop {
					let dst = &mut next[idx].0;
					if dst[7] == 0 {
						let mut slot = 0;
						while dst[slot] != 0 {
							slot += 1;
						}
						dst[slot] = s;
						break;
					}
					idx = (idx + 1) & mask;
				}
			}
		}
		self.buckets = next;
		self.limit = bucket_limit::<8>(new_n) as usize;
	}

	#[cold]
	#[inline(never)]
	fn insert(&mut self, print: Fingerprint, index: usize) {
		if self.len >= self.limit {
			self.grow();
		}
		let mask = self.buckets.len() - 1;
		let packed = pack_slot(print, index);
		let mut idx = bucket_index(packed & TAG_MASK, mask);
		loop {
			let b = &mut self.buckets[idx].0;
			if b[7] == 0 {
				let mut slot = 0;
				while b[slot] != 0 {
					slot += 1;
				}
				b[slot] = packed;
				self.len += 1;
				return;
			}
			idx = (idx + 1) & mask;
		}
	}
}

/// A key passed to [`Prefix::probe_inner`], either borrowed/owned or movable out of an `Option`
/// only if admitted as a new shallow key.
enum Key<'a, K> {
	Borrowed(&'a K),
	Owned(K),
	Take(&'a mut Option<K>),
}

impl<'a, K: Clone> From<Cow<'a, K>> for Key<'a, K> {
	#[inline(always)]
	fn from(key: Cow<'a, K>) -> Self {
		match key {
			Cow::Borrowed(k) => Self::Borrowed(k),
			Cow::Owned(k) => Self::Owned(k),
		}
	}
}

impl<K: Clone> Key<'_, K> {
	#[inline(always)]
	fn as_ref(&self) -> &K {
		match self {
			Self::Borrowed(k) => k,
			Self::Owned(k) => k,
			Self::Take(slot) => slot.as_ref().expect("key"),
		}
	}

	#[inline(always)]
	fn into_owned(self) -> K {
		match self {
			Self::Borrowed(k) => k.clone(),
			Self::Owned(k) => k,
			Self::Take(slot) => slot.take().expect("key"),
		}
	}
}

/// Four blocks cover the prefix without a whole-array reallocation at the
/// last doubling. Grow the first block on demand for short searches.
const BLOCK: usize = SPLIT / 4;

/// Storing a growing log every few levels still holds a quadratic sum of
/// logs. On a chain, keeping at most 16 checkpoints per doubling of
/// depth bounds that sum by a geometric series linear in the final length.
/// The largest gap is 512 levels in the second half of the prefix.
/// Keep the last 16 keys directly for short back edges, plus a bounded LRU
/// of restored deep keys for repeated back edges to older states.
pub(crate) const SHALLOW: usize = SPLIT.isqrt() / 2;
const RECENT: usize = if cfg!(miri) { 4 } else { 16 };
const RESTORED: usize = if cfg!(miri) { 2 } else { 16 };

fn spacing(depth: usize) -> usize {
	((1 << depth.ilog2()) / 16).max(SHALLOW)
}

const COLLISION: &str = "Hash collision for unequal states or keys: `Hash` must feed every field `Eq` compares and each collection's length";

struct Frame<M> {
	print: Fingerprint,
	via: Node,
	checkpoint: Option<Box<M>>,
}

pub(crate) struct Prefix<K, M> {
	slots: Slots,
	digest: Digest,
	keys: [Vec<K>; 4],
	/// Only for keys that may own allocations. Parents are global indices
	/// even in a bare parallel check, since only worker zero owns a prefix.
	deep: Vec<Frame<M>>,
	recent: VecDeque<K>,
	/// Bounded LRU cache of restored deep keys keyed by global index.
	restored: VecDeque<(usize, K)>,
}

impl<K: Clone + Eq + Hash, M: Clone> Prefix<K, M> {
	pub(crate) fn new() -> Self {
		Self {
			slots: Slots::default(),
			digest: Digest::default(),
			keys: std::array::from_fn(|_| Vec::new()),
			deep: Vec::new(),
			recent: VecDeque::new(),
			restored: VecDeque::new(),
		}
	}

	pub(crate) fn len(&self) -> usize {
		self.slots.len()
	}

	pub(crate) fn is_shallow(&self) -> bool {
		self.deep.is_empty()
	}

	#[inline]
	pub(crate) fn key(&self, index: usize) -> &K {
		&self.keys[index / BLOCK][index % BLOCK]
	}

	#[expect(clippy::too_many_arguments, reason = "hot-path probe with optional blame and replay")]
	#[inline]
	pub(crate) fn probe<'a>(
		&mut self,
		key: Cow<'_, K>,
		print: Fingerprint,
		engine: Engine,
		admit: bool,
		at: Option<&At>,
		via: impl FnOnce() -> (usize, Node, &'a M),
		replay: impl Fn(u32, u32, &M, &[(u32, u32)]) -> K,
	) -> Probe
	where
		M: 'a,
	{
		self.probe_inner::<false>(Key::from(key), print, engine, admit, at, via, replay)
	}

	/// Probe while the prefix is guaranteed shallow, moving the key out of `slot`
	/// without cloning only when admitted as a new state.
	#[inline]
	pub(crate) fn probe_owned(
		&mut self,
		slot: &mut Option<K>,
		print: Fingerprint,
		engine: Engine,
		admit: bool,
	) -> Probe {
		debug_assert!(self.deep.is_empty(), "probe_owned called with deep frames");
		self.probe_inner::<true>(
			Key::Take(slot),
			print,
			engine,
			admit,
			None,
			|| unreachable!("shallow probe never records a deep checkpoint"),
			|_, _, _, _| unreachable!("shallow probe never replays a deep key"),
		)
	}

	#[expect(clippy::too_many_arguments, reason = "hot-path probe with optional blame and replay")]
	#[inline]
	fn probe_inner<'a, const SHALLOW_ONLY: bool>(
		&mut self,
		key: Key<'_, K>,
		print: Fingerprint,
		engine: Engine,
		admit: bool,
		at: Option<&At>,
		via: impl FnOnce() -> (usize, Node, &'a M),
		replay: impl Fn(u32, u32, &M, &[(u32, u32)]) -> K,
	) -> Probe
	where
		M: 'a,
	{
		let len = self.slots.len();
		// Single-probe path: when the table already has spare capacity, a vacant
		// slot lets us insert without probing a second time, and unwinding in
		// `store_key` leaves `slots` untouched.
		let hit = if admit && len < SPLIT && len < self.slots.limit() {
			let Self {
				slots,
				digest,
				keys,
				deep,
				recent,
				..
			} = self;
			match slots.entry_or_tag(print) {
				Ok(vacant) => {
					store_key::<SHALLOW_ONLY, _, _>(keys, deep, recent, len, key, print, via);
					slots.insert_vacant(vacant, print, len);
					digest.add(print);
					return Probe::New;
				}
				Err(i) => Some(i),
			}
		} else {
			self.slots.find_tag(print)
		};
		if let Some(i) = hit {
			let idx = (i as usize) & (SPLIT - 1);
			let key_ref = key.as_ref();
			// Inline the shallow hit check now that `explore` and `explore_sharded`
			// have separate frames; deep replay and tag/hash collisions stay cold.
			if (SHALLOW_ONLY || !std::mem::needs_drop::<K>() || idx < len - self.deep.len())
				&& self.keys[idx / BLOCK][idx % BLOCK] == *key_ref
			{
				return Probe::Hit(i);
			}
			if let Some(found) = self.resolve_hit(i, key_ref, print, engine, at, &replay) {
				return Probe::Hit(found);
			}
		}
		if !admit || len == SPLIT {
			return Probe::Miss;
		}
		let Self {
			slots,
			digest,
			keys,
			deep,
			recent,
			..
		} = self;
		store_key::<SHALLOW_ONLY, _, _>(keys, deep, recent, len, key, print, via);
		slots.insert(print, len);
		digest.add(print);
		Probe::New
	}

	/// Cold path for a tag hit that was not an immediate shallow `Eq` match:
	/// handles deep replay, 128-bit hash collisions, and 49-bit tag collisions.
	#[cold]
	#[inline(never)]
	fn resolve_hit(
		&mut self,
		first: u32,
		key: &K,
		print: Fingerprint,
		engine: Engine,
		at: Option<&At>,
		replay: &impl Fn(u32, u32, &M, &[(u32, u32)]) -> K,
	) -> Option<u32> {
		let len = self.slots.len();
		let Self {
			slots,
			keys,
			deep,
			recent,
			restored,
			..
		} = self;
		let copied = len - deep.len();
		let idx = (first as usize) & (SPLIT - 1);
		if std::mem::needs_drop::<K>() && idx >= copied {
			if check_deep(len, copied, deep, recent, restored, idx, key, print, engine, at, replay) {
				return Some(first);
			}
		} else {
			assert!(engine.digest(&keys[idx / BLOCK][idx % BLOCK]) != print, "{COLLISION}");
		}
		slots.find_collision(print, first, &mut |j| {
			if std::mem::needs_drop::<K>() && j >= copied {
				check_deep(len, copied, deep, recent, restored, j, key, print, engine, at, replay)
			} else {
				let kept = &keys[j / BLOCK][j % BLOCK];
				if *kept == *key {
					true
				} else {
					assert!(engine.digest(kept) != print, "{COLLISION}");
					false
				}
			}
		})
	}

	/// Dismantle the index and free all key blocks before allocating the sharded
	/// replacement so key blocks and pre-sized shards never overlap at peak heap.
	/// Only the serial identity search needs the unexpanded tail.
	/// Hash and Drop may unwind. Nothing is shared until the move succeeds.
	#[cold]
	#[inline(never)]
	pub(crate) fn split<T: Compact>(self, engine: Engine, mut take: impl FnMut(usize, K)) -> T {
		let total = self.len();
		let copied = total - self.deep.len();
		drop(self.slots);
		drop(self.recent);
		drop(self.restored);
		let mut prints = Vec::with_capacity(total);
		let mut digest = Digest::default();
		for (i, key) in self.keys.into_iter().flatten().enumerate() {
			let print = engine.digest(&key);
			digest.add(print);
			prints.push(print);
			take(i, key);
		}
		for Frame { print, .. } in self.deep {
			digest.add(print);
			prints.push(print);
		}
		let mut table = T::with_expected(total);
		if let Err(at) = table.insert_batch(&prints) {
			if at < copied {
				panic!("Hash collision while sharding unequal keys");
			}
			panic!("Hash collision while sharding replay paths");
		}
		assert_eq!(digest, self.digest, "Hash changed before sharding");
		table
	}
}

/// Finish all user calls before publishing either the key or its slot.
#[inline]
fn store_key<'a, const SHALLOW_ONLY: bool, K: Clone, M: Clone + 'a>(
	keys: &mut [Vec<K>; 4],
	deep: &mut Vec<Frame<M>>,
	recent: &mut VecDeque<K>,
	i: usize,
	key: Key<'_, K>,
	print: Fingerprint,
	via: impl FnOnce() -> (usize, Node, &'a M),
) {
	if !SHALLOW_ONLY && std::mem::needs_drop::<K>() {
		let (depth, via, state) = via();
		if depth >= SHALLOW {
			let key = key.into_owned();
			let checkpoint = depth.is_multiple_of(spacing(depth)).then(|| Box::new(state.clone()));
			if recent.len() == RECENT {
				// The evicted key already has a complete replay path. Even
				// if Drop panics the remaining cache is still a valid suffix.
				drop(recent.pop_front());
			}
			deep.push(Frame { print, via, checkpoint });
			recent.push_back(key);
			return;
		}
		debug_assert!(deep.is_empty(), "levels are in breadth-first order");
	}
	push_shallow(keys, i, key.into_owned());
}

#[inline]
fn push_shallow<K>(keys: &mut [Vec<K>; 4], i: usize, key: K) {
	let block = &mut keys[i / BLOCK];
	if block.len() == block.capacity() {
		grow_block(block, i);
	}
	block.push(key);
}

#[cold]
#[inline(never)]
fn grow_block<K>(block: &mut Vec<K>, i: usize) {
	block.reserve_exact(if i < BLOCK {
		(3 * block.len()).clamp(4, BLOCK)
	} else {
		BLOCK
	});
}

#[expect(clippy::too_many_arguments, reason = "deep checkpoint replay and LRU lookup")]
#[inline(never)]
fn check_deep<K: Clone + Eq + Hash, M>(
	len: usize,
	copied: usize,
	deep: &[Frame<M>],
	recent: &VecDeque<K>,
	restored: &mut VecDeque<(usize, K)>,
	i: usize,
	key: &K,
	print: Fingerprint,
	engine: Engine,
	at: Option<&At>,
	replay: &impl Fn(u32, u32, &M, &[(u32, u32)]) -> K,
) -> bool {
	if deep[i - copied].print != print {
		return false;
	}
	let start = len - recent.len();
	if i >= start {
		assert!(recent[i - start] == *key, "{COLLISION}");
		return true;
	}
	if let Some(pos) = restored.iter().position(|(idx, _)| *idx == i) {
		assert!(restored[pos].1 == *key, "{COLLISION}");
		if pos + 1 != restored.len() {
			let entry = restored.remove(pos).expect("cached entry");
			restored.push_back(entry);
		}
		return true;
	}
	let mut steps = Vec::new();
	let mut at_index = i;
	let mut frame = &deep[at_index - copied];
	while frame.checkpoint.is_none() {
		steps.push((frame.via.parent, frame.via.event));
		at_index = frame.via.parent as usize;
		frame = &deep[at_index - copied];
	}
	debug_assert!(steps.len() < spacing(SPLIT - 1));
	let checkpoint = frame.checkpoint.as_deref().expect("checkpoint");
	let value = replay(i as u32, at_index as u32, checkpoint, &steps);
	if let Some(at) = at {
		let saved = at.save();
		at.state(i as u32, None);
		let replayed = engine.digest(&value);
		if replayed != print {
			at.clear_depth();
			panic!("Hash changed on prefix replay");
		}
		at.restore(saved);
	} else {
		assert_eq!(engine.digest(&value), print, "Hash changed on prefix replay");
	}
	assert!(value == *key, "{COLLISION}");
	if restored.len() == RESTORED {
		// Evict before pushing so a panicking Drop still leaves a valid cache.
		drop(restored.pop_front());
	}
	restored.push_back((i, value));
	true
}

/// A compact visited table. Safety does not read the index on a hit.
pub(crate) trait Compact: Sized {
	fn with_expected(expected: usize) -> Self;
	#[cfg(test)]
	fn new() -> Self {
		Self::with_expected(0)
	}
	fn insert(&mut self, print: Fingerprint, index: u32) -> Result<(), u32>;
	fn insert_batch(&mut self, prints: &[Fingerprint]) -> Result<(), usize>;
	fn find(&self, print: Fingerprint) -> Option<u32>;
	/// Touch primary cache lines for up to 32 fingerprints and insert new ones in a single pass,
	/// returning a bitmask of newly inserted entries (`1` = new) and recording each entry's index
	/// in `ids[i]` for numbered tables.
	fn note_serial_batch(&mut self, prints: &[Fingerprint], next_id: u32, ids: &mut [u32]) -> u32;
	/// Whether this table is large enough to benefit from batched DRAM MLP lookups.
	fn wants_batch(&self) -> bool;
}
