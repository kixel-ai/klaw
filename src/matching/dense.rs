//! A set of whole states, kept once each with no slack between them.

use hashbrown::HashTable;
use hashbrown::hash_table::Entry;

/// How many states each allocation of a [`Dense`] holds, so one never leaves more unused.
const CHUNK: usize = 32;

/// Distinct states, each found by the low half of its hash and then `Eq`, so growing the index
/// moves and hashes no state, and each with an `N` kept beside it.
pub(crate) struct Dense<M, N = ()> {
	index: HashTable<Slot>,
	/// The states in the order added, [`CHUNK`] at a time, so adding one never moves another.
	chunks: Vec<Vec<(M, N)>>,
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

	fn kept<'a, M, N>(&self, chunks: &'a [Vec<(M, N)>]) -> &'a (M, N) {
		let index = self.index as usize;
		&chunks[index / CHUNK][index % CHUNK]
	}
}

impl<M, N> Default for Dense<M, N> {
	fn default() -> Self {
		Self {
			index: HashTable::new(),
			chunks: Vec::new(),
		}
	}
}

impl<M, N> Dense<M, N> {
	pub(crate) fn len(&self) -> usize {
		self.index.len()
	}

	/// Add `state`, known to be new.
	pub(crate) fn insert_unique(&mut self, state: M, hash: u64, note: N) {
		let slot = Slot::new(hash, self.len());
		push(&mut self.chunks, (state, note));
		self.index.insert_unique(slot.place(), slot, Slot::place);
	}

	/// Every state with what is kept beside it, in the order added.
	pub(crate) fn into_states(self) -> impl Iterator<Item = (M, N)> {
		self.into_chunks().into_iter().flatten()
	}

	/// As [`into_states`](Dense::into_states), in chunks.
	pub(crate) fn into_chunks(self) -> Vec<Vec<(M, N)>> {
		self.chunks
	}
}

impl<M: Clone + Eq, N: Copy> Dense<M, N> {
	/// Add a clone of `state` with `note`, unless it is here, returning, as `Err`, what is kept
	/// beside it.
	#[inline]
	pub(crate) fn insert(&mut self, state: &M, hash: u64, note: N) -> Result<(), N> {
		let new = Slot::new(hash, self.len());
		let same = |slot: &Slot| slot.tag == new.tag && slot.kept(&self.chunks).0 == *state;
		match self.index.entry(new.place(), same, Slot::place) {
			Entry::Occupied(entry) => Err(entry.get().kept(&self.chunks).1),
			Entry::Vacant(entry) => {
				// Cloned first, so a `Clone` that panics leaves both parts as they were.
				push(&mut self.chunks, (state.clone(), note));
				entry.insert(new);
				Ok(())
			}
		}
	}

	pub(crate) fn find(&self, state: &M, hash: u64) -> Option<N> {
		let probe = Slot::new(hash, 0);
		let same = |slot: &Slot| slot.tag == probe.tag && slot.kept(&self.chunks).0 == *state;
		let slot = self.index.find(probe.place(), same)?;
		Some(slot.kept(&self.chunks).1)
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
