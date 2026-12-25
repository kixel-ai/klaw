//! A set of whole states, kept once each with no slack between them.

use hashbrown::HashTable;
use hashbrown::hash_table::Entry;

/// How many states each allocation of a [`Dense`] holds, so one never leaves more unused.
const CHUNK: usize = 32;

/// Distinct states, each found by the low half of its hash and then `Eq`, so growing the index
/// moves and hashes no state.
pub(crate) struct Dense<M> {
	index: HashTable<Slot>,
	/// The states in the order added, [`CHUNK`] at a time, so adding one never moves another.
	chunks: Vec<Vec<M>>,
}

/// Where a state is.
struct Slot {
	/// The low half of its hash.
	tag: u32,
	/// How many were added before it.
	index: u32,
}

impl Slot {
	fn new(hash: u64, index: usize) -> Self {
		Self {
			tag: hash as u32,
			index: u32::try_from(index).expect("at most 2^32 states in a table"),
		}
	}

	/// Where a table places it: by the low bits, telling slots apart by the high ones.
	fn place(&self) -> u64 {
		u64::from(self.tag) << 32 | u64::from(self.tag)
	}

	fn state<'a, M>(&self, chunks: &'a [Vec<M>]) -> &'a M {
		let index = self.index as usize;
		&chunks[index / CHUNK][index % CHUNK]
	}
}

impl<M> Default for Dense<M> {
	fn default() -> Self {
		Self {
			index: HashTable::new(),
			chunks: Vec::new(),
		}
	}
}

impl<M> Dense<M> {
	pub(crate) fn len(&self) -> usize {
		self.index.len()
	}

	/// Add `state`, known to be new.
	pub(crate) fn insert_unique(&mut self, state: M, hash: u64) {
		let slot = Slot::new(hash, self.len());
		push(&mut self.chunks, state);
		self.index.insert_unique(slot.place(), slot, Slot::place);
	}

	/// Every state, in the order added.
	pub(crate) fn into_states(self) -> impl Iterator<Item = M> {
		self.chunks.into_iter().flatten()
	}
}

impl<M: Clone + Eq> Dense<M> {
	/// Add a clone of `state`, returning whether it is new.
	pub(crate) fn insert(&mut self, state: &M, hash: u64) -> bool {
		let new = Slot::new(hash, self.len());
		let same = |slot: &Slot| slot.tag == new.tag && slot.state(&self.chunks) == state;
		match self.index.entry(new.place(), same, Slot::place) {
			Entry::Occupied(_) => false,
			Entry::Vacant(entry) => {
				// Cloned first, so a `Clone` that panics leaves both parts as they were.
				push(&mut self.chunks, state.clone());
				entry.insert(new);
				true
			}
		}
	}

	pub(crate) fn contains(&self, state: &M, hash: u64) -> bool {
		let probe = Slot::new(hash, 0);
		let same = |slot: &Slot| slot.tag == probe.tag && slot.state(&self.chunks) == state;
		self.index.find(probe.place(), same).is_some()
	}
}

fn push<M>(chunks: &mut Vec<Vec<M>>, state: M) {
	match chunks.last_mut() {
		Some(chunk) if chunk.len() < CHUNK => chunk.push(state),
		_ => {
			let mut chunk = Vec::with_capacity(CHUNK);
			chunk.push(state);
			chunks.push(chunk);
		}
	}
}

#[cfg(test)]
mod test;
