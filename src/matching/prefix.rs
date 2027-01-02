//! The caller owns every exact key, including in a parallel search. A projected
//! key need not be Send. Only fingerprints ever cross a worker boundary.

use std::borrow::Cow;
use std::collections::VecDeque;
use std::hash::Hash;

use hashbrown::HashTable;

use super::SPLIT;
use crate::hash::{Digest, Engine, Fingerprint};
use crate::search::Node;

/// The result of probing the unsharded prefix.
pub(crate) enum Probe {
	Hit(u32),
	New,
	/// A miss with no room. The caller either reports a bound or splits.
	Miss,
}

/// The slot packs the insertion index and a filter on the fingerprint. A filter
/// match alone never identifies a state. Rehash contenders to check
/// all 128 bits, and rehash every exact key when switching to fingerprints.
/// This avoids retaining both representations of the entire prefix.
#[derive(Default)]
struct Slots(HashTable<u32>);

const MASK: u32 = SPLIT as u32 - 1;

fn tag(print: Fingerprint) -> u32 {
	(print[0] as u32) & !MASK
}

fn place(slot: u32) -> u64 {
	// The same filter supplies both the high tag bits and low bucket bits.
	u64::from(slot >> MASK.count_ones()).wrapping_mul(0x9e37_79b9_7f4a_7c15)
}

impl Slots {
	#[inline(never)]
	fn find(&self, print: Fingerprint, matches: &dyn Fn(usize) -> bool) -> Option<u32> {
		let tag = tag(print);
		self.0
			.find(place(tag), |&slot| {
				slot & !MASK == tag && matches((slot & MASK) as usize)
			})
			.map(|slot| slot & MASK)
	}

	#[inline(never)]
	fn insert(&mut self, print: Fingerprint, index: usize) {
		// Grow both arrays geometrically. Fourfold growth up through the
		// first block keeps allocations within the short-search budget.
		if index == self.0.capacity() && index < BLOCK {
			self.0.reserve((3 * index).max(16), |&s| place(s));
		}
		let slot = tag(print) | index as u32;
		self.0.insert_unique(place(slot), slot, |&s| place(s));
	}
}

/// Four blocks cover the prefix without a whole-array reallocation at the
/// last doubling. Grow the first block on demand for short searches.
const BLOCK: usize = SPLIT / 4;

/// Storing a growing log every few levels still holds a quadratic sum of
/// logs. On a chain, keeping at most 16 checkpoints per doubling of
/// depth bounds that sum by a geometric series linear in the final length.
/// The largest gap is 512 levels in the second half of the prefix.
/// Keep the last 16 keys directly for short back edges.
const SHALLOW: usize = SPLIT.isqrt() / 2;
const RECENT: usize = if cfg!(miri) { 4 } else { 16 };

fn spacing(depth: usize) -> usize {
	((1 << depth.ilog2()) / 16).max(SHALLOW)
}

struct Frame<M> {
	print: Fingerprint,
	via: Node,
	checkpoint: Option<Box<M>>,
}

pub(crate) struct Prefix<K, M> {
	slots: Slots,
	digest: Digest,
	keys: Vec<Vec<K>>,
	/// Only for keys that may own allocations. Parents are global indices
	/// even in a bare parallel check, since only worker zero owns a prefix.
	deep: Vec<Frame<M>>,
	recent: VecDeque<K>,
}

impl<K: Clone + Eq + Hash, M: Clone> Prefix<K, M> {
	pub(crate) fn new() -> Self {
		Self {
			slots: Slots::default(),
			digest: Digest::default(),
			keys: Vec::new(),
			deep: Vec::new(),
			recent: VecDeque::new(),
		}
	}

	pub(crate) fn len(&self) -> usize {
		self.slots.0.len()
	}

	pub(crate) fn key(&self, index: usize) -> &K {
		&self.keys[index / BLOCK][index % BLOCK]
	}

	pub(crate) fn probe<'a>(
		&mut self,
		key: Cow<'_, K>,
		print: Fingerprint,
		engine: Engine,
		admit: bool,
		via: impl FnOnce() -> (usize, Node, &'a M),
		replay: impl Fn(&M, &[u32]) -> K,
	) -> Probe
	where
		M: 'a,
	{
		if let Some(i) = self.slots.find(print, &|i| {
			let copied = self.len() - self.deep.len();
			let restored;
			let kept = if std::mem::needs_drop::<K>() && i >= copied {
				if self.deep[i - copied].print != print {
					return false;
				}
				let start = self.len() - self.recent.len();
				if i >= start {
					&self.recent[i - start]
				} else {
					let mut positions = Vec::new();
					let mut frame = &self.deep[i - copied];
					while frame.checkpoint.is_none() {
						positions.push(frame.via.event);
						frame = &self.deep[frame.via.parent as usize - copied];
					}
					debug_assert!(positions.len() < spacing(SPLIT - 1));
					restored = replay(frame.checkpoint.as_deref().expect("checkpoint"), &positions);
					assert_eq!(engine.digest(&restored), print, "Hash changed on prefix replay");
					&restored
				}
			} else {
				let kept = self.key(i);
				if engine.digest(kept) != print {
					return false;
				}
				kept
			};
			assert!(
				*kept == *key,
				"Hash collision for unequal states or keys: `Hash` must feed every field `Eq` compares and each collection's length"
			);
			true
		}) {
			return Probe::Hit(i);
		}
		let i = self.len();
		if !admit || i == SPLIT {
			return Probe::Miss;
		}
		// Finish all user calls before publishing either the key or its slot.
		if std::mem::needs_drop::<K>() {
			let (depth, via, state) = via();
			if depth >= SHALLOW {
				let key = key.into_owned();
				let checkpoint = depth.is_multiple_of(spacing(depth)).then(|| Box::new(state.clone()));
				if self.recent.len() == RECENT {
					// The evicted key already has a complete replay path. Even
					// if Drop panics the remaining cache is still a valid suffix.
					drop(self.recent.pop_front());
				}
				self.deep.push(Frame { print, via, checkpoint });
				self.recent.push_back(key);
			} else {
				debug_assert!(self.deep.is_empty(), "levels are in breadth-first order");
				self.push(i, key.into_owned());
			}
		} else {
			self.push(i, key.into_owned());
		}
		self.slots.insert(print, i);
		self.digest.add(print);
		Probe::New
	}

	fn push(&mut self, i: usize, key: K) {
		if i.is_multiple_of(BLOCK) {
			self.keys.push(Vec::with_capacity(if i == 0 { 0 } else { BLOCK }));
		}
		let block = &mut self.keys[i / BLOCK];
		if block.len() == block.capacity() {
			block.reserve_exact((3 * block.len()).clamp(4, BLOCK));
		}
		block.push(key);
	}

	/// Dismantle the index before allocating its replacement, freeing key blocks
	/// as we go. Only the serial identity search needs the unexpanded tail.
	/// Hash and Drop may unwind. Nothing is shared until the move succeeds.
	#[cold]
	pub(crate) fn split<T: Compact>(self, engine: Engine, mut take: impl FnMut(usize, K)) -> T {
		let copied = self.len() - self.deep.len();
		drop(self.slots);
		drop(self.recent);
		let mut table = T::new();
		let mut digest = Digest::default();
		for (i, key) in self.keys.into_iter().flatten().enumerate() {
			let print = engine.digest(&key);
			digest.add(print);
			assert!(
				table.insert(print, i as u32).is_ok(),
				"Hash collision while sharding unequal keys"
			);
			take(i, key);
		}
		for (i, Frame { print, .. }) in self.deep.into_iter().enumerate() {
			digest.add(print);
			assert!(
				table.insert(print, (copied + i) as u32).is_ok(),
				"Hash collision while sharding replay paths"
			);
		}
		assert_eq!(digest, self.digest, "Hash changed before sharding");
		table
	}
}

/// A compact visited table. Safety does not read the index on a hit.
pub(crate) trait Compact {
	fn new() -> Self;
	fn insert(&mut self, print: Fingerprint, index: u32) -> Result<(), u32>;
	fn find(&self, print: Fingerprint) -> Option<u32>;
}
