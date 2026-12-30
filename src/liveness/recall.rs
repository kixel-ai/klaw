//! How a liveness search numbers the states it visits, and recalls the ones a lasso passes once
//! it has freed the tables, so that replaying the lasso still detects a machine that is not
//! deterministic.

use std::collections::{BTreeSet, HashMap};
use std::hash::Hash;

use super::store::{Chunks, Index, Tag};
use crate::Machine;
use crate::coverage::Offer;
use crate::hash::Engine;
use crate::matching::{Canonical, Exact, Matching, Number, Numbered, Visited, Wide};
use crate::progress::Hook;
use crate::search::{At, Bounds, Find, Names, Record, Run, Search};

/// Matching by keys, `Q`s, each naming one state of the graph.
pub(super) trait Recall<Q>: Matching<Q> {
	/// What its index keeps of each key.
	type Key;
	/// What its index keeps of each hash.
	type Tag: Tag;
	/// What is kept of the visited states while the graph is analyzed.
	type Kept;
	/// Whether [recalling](Recall::recall) any searches again.
	const SEARCHES: bool;

	/// Number `key` as the next, or else return, as `Err`, its number.
	fn number(index: &mut Index<Self::Key, Self::Tag>, key: &Q, probe: Self::Probe) -> Result<u32, u32>;

	fn number_of(index: &Index<Self::Key, Self::Tag>, key: &Q, probe: Self::Probe) -> Option<u32>;

	/// Whether `kept` was kept of `key`, whose probe is `probe`.
	fn matches(kept: &Self::Key, key: &Q, probe: Self::Probe) -> bool;

	/// Free the tables.
	fn keep(index: Index<Self::Key, Self::Tag>) -> Self::Kept;

	/// What was kept of the key of each of the visited `states`, which a search from `init`
	/// matched by `canonical` keys.
	fn recall<M: Machine, C: Canonical<M, Key = Q>>(
		kept: Self::Kept,
		init: &M,
		bounds: Bounds,
		canonical: &C,
		states: impl Iterator<Item = u32>,
	) -> HashMap<u32, Self::Key>;
}

/// The keys themselves, compared by `Eq`.
impl<Q: Clone + Eq + Hash> Recall<Q> for Exact {
	type Key = Q;
	type Tag = u32;
	type Kept = Chunks<Q>;
	const SEARCHES: bool = false;

	fn number(index: &mut Index<Q, u32>, key: &Q, probe: u64) -> Result<u32, u32> {
		let rehash = |kept: &Q| Self::probe(Engine::detect(), kept);
		index.insert(
			probe,
			<Self as Matching<Q>>::shard(probe),
			|kept| kept == key,
			rehash,
			|kept| <Self as Matching<Q>>::shard(rehash(kept)),
			|| key.clone(),
		)
	}

	fn number_of(index: &Index<Q, u32>, key: &Q, probe: u64) -> Option<u32> {
		index.find(probe, <Self as Matching<Q>>::shard(probe), |kept| kept == key)
	}

	fn matches(kept: &Q, key: &Q, _: u64) -> bool {
		kept == key
	}

	fn keep(index: Index<Q, u32>) -> Chunks<Q> {
		index.keys
	}

	fn recall<M: Machine, C: Canonical<M, Key = Q>>(
		kept: Chunks<Q>,
		_: &M,
		_: Bounds,
		_: &C,
		states: impl Iterator<Item = u32>,
	) -> HashMap<u32, Q> {
		states.map(|s| (s, kept.get(s as usize).clone())).collect()
	}
}

/// A digest of every fingerprint in the order visited. Recalling any searches again, which must
/// visit the same.
impl<Q: Hash> Recall<Q> for Wide {
	type Key = [u64; 2];
	type Tag = ();
	type Kept = Digest;
	const SEARCHES: bool = true;

	fn number(index: &mut Index<[u64; 2], ()>, _: &Q, probe: [u64; 2]) -> Result<u32, u32> {
		insert_wide(index, probe)
	}

	fn number_of(index: &Index<[u64; 2], ()>, _: &Q, probe: [u64; 2]) -> Option<u32> {
		find_wide(index, probe)
	}

	fn matches(kept: &[u64; 2], _: &Q, probe: [u64; 2]) -> bool {
		*kept == probe
	}

	fn keep(index: Index<[u64; 2], ()>) -> Digest {
		digest(index.keys)
	}

	fn recall<M: Machine, C: Canonical<M, Key = Q>>(
		kept: Digest,
		init: &M,
		bounds: Bounds,
		canonical: &C,
		states: impl Iterator<Item = u32>,
	) -> HashMap<u32, [u64; 2]> {
		let mut again = Again {
			seen: Visited::<Q, Self>::default(),
			digest: Digest::default(),
			wanted: states.collect(),
			found: HashMap::new(),
		};
		// Every rule held of these states already.
		let run = Run {
			init,
			bounds,
			canonical,
			mode: Find,
		};
		let done = run.search(
			Some(|_: &Offer<'_, M>, _, _, _: Option<&At>| false),
			Names::NONE,
			&mut again,
			&mut (),
			&mut Hook::default(),
		);
		assert!(
			matches!(done, Search::Done(_)) && again.digest == kept,
			"a second search visited different states: `events` or `step` is not deterministic"
		);
		again.found
	}
}

// Generic over no machine and never inlined, so compiled as this crate is rather than as the
// machine's.
#[inline(never)]
fn insert_wide(index: &mut Index<[u64; 2], ()>, probe: [u64; 2]) -> Result<u32, u32> {
	index.insert(
		probe[0],
		<Wide as Matching<()>>::shard(probe),
		|key| *key == probe,
		|key| key[0],
		|key| <Wide as Matching<()>>::shard(*key),
		|| probe,
	)
}

#[inline(never)]
fn find_wide(index: &Index<[u64; 2], ()>, probe: [u64; 2]) -> Option<u32> {
	index.find(probe[0], <Wide as Matching<()>>::shard(probe), |key| *key == probe)
}

#[inline(never)]
fn digest(keys: Chunks<[u64; 2]>) -> Digest {
	let mut digest = Digest::default();
	for key in keys.iter() {
		digest.add(*key);
	}
	digest
}

/// A digest of a sequence of fingerprints, as wide as each.
///
/// Adding a fingerprint is a bijection of the digest before it, so sequences differing in one
/// never share a digest, and those differing in more, whose fingerprints are as good as random,
/// do as rarely as two states share a fingerprint.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Digest(u128);

impl Digest {
	fn add(&mut self, key: [u64; 2]) {
		// Any odd factor with bits throughout: this is the fraction of the golden ratio.
		const FACTOR: u128 = 0x9e37_79b9_7f4a_7c15_f39c_c060_5ced_c835;
		let key = u128::from(key[1]) << 64 | u128::from(key[0]);
		// A product's low bits depend on low bits alone, so swap the halves.
		self.0 = ((self.0 ^ key).wrapping_add(1)).wrapping_mul(FACTOR).rotate_left(64);
	}
}

/// The record of a second search, keeping the fingerprints wanted.
struct Again<Q: Hash> {
	seen: Visited<Q, Wide>,
	digest: Digest,
	wanted: BTreeSet<u32>,
	found: HashMap<u32, [u64; 2]>,
}

impl<M: Machine, Q: Hash> Record<M, Q, Wide> for Again<Q> {
	type Id = ();

	fn visit(&mut self, key: &Q, probe: [u64; 2], index: u32) -> Result<(), ()> {
		if !self.seen.insert(key, probe) {
			return Err(());
		}
		self.digest.add(probe);
		if self.wanted.contains(&index) {
			self.found.insert(index, probe);
		}
		Ok(())
	}

	fn seen(&self, key: &Q, probe: [u64; 2]) -> Option<()> {
		self.seen.contains(key, probe).then_some(())
	}

	fn expand(&mut self, _: &M, _: &At) {}

	fn step(&mut self, _: &M, _: &M::Event, _: &M, (): (), _: &At) {}
}

/// Workers can choose different ties on every run. Keep the original keys
/// (including fingerprints) with their final numbers, freeing the hash slots.
pub(super) trait Share<Q>: Recall<Q> {
	type Numbered: Matching<Q, Probe = Self::Probe, Note = Number, Shard: Send>;
	type Shared;

	/// Keep only the final node number. Worker-local numbering has been resolved at the
	/// level barrier, so retaining its worker is dead weight during liveness analysis.
	fn share(visited: Visited<Q, Self::Numbered>) -> Self::Shared;

	fn recall_shared(kept: Self::Shared, states: Vec<u32>) -> HashMap<u32, Self::Key>;
}

/// A retained chunk keeps keys and their final node numbers in separate arrays. In particular,
/// wide fingerprints do not pay tuple padding for every number.
pub(super) struct SharedChunk<K> {
	keys: Vec<K>,
	numbers: Vec<u32>,
}

impl<K> SharedChunk<K> {
	fn from_pairs(pairs: Vec<(K, u32)>) -> Self {
		let (keys, numbers) = pairs.into_iter().unzip();
		Self { keys, numbers }
	}
}

impl<Q: Clone + Eq + Hash + Send> Share<Q> for Exact {
	type Numbered = Numbered<Self>;
	type Shared = Vec<SharedChunk<Q>>;

	fn share(visited: Visited<Q, Numbered<Self>>) -> Self::Shared {
		visited
			.into_chunks()
			.into_iter()
			.map(|chunk| SharedChunk::from_pairs(chunk.into_iter().map(|(key, number)| (key, number.index)).collect()))
			.collect()
	}

	fn recall_shared(kept: Self::Shared, states: Vec<u32>) -> HashMap<u32, Self::Key> {
		let wanted: BTreeSet<_> = states.into_iter().collect();
		kept.into_iter()
			.flat_map(|chunk| chunk.keys.into_iter().zip(chunk.numbers))
			.filter_map(|(key, number)| wanted.contains(&number).then_some((number, key)))
			.collect()
	}
}

impl<Q: Hash> Share<Q> for Wide {
	type Numbered = Numbered<Self>;
	type Shared = Vec<SharedChunk<[u64; 2]>>;

	fn share(visited: Visited<Q, Numbered<Self>>) -> Self::Shared {
		visited
			.into_chunks()
			.into_iter()
			.map(|chunk| SharedChunk::from_pairs(chunk.into_iter().map(|(key, number)| (key, number.index)).collect()))
			.collect()
	}

	fn recall_shared(kept: Self::Shared, states: Vec<u32>) -> HashMap<u32, Self::Key> {
		let wanted: BTreeSet<_> = states.into_iter().collect();
		kept.into_iter()
			.flat_map(|chunk| chunk.keys.into_iter().zip(chunk.numbers))
			.filter_map(|(key, number)| wanted.contains(&number).then_some((number, key)))
			.collect()
	}
}
