//! How a liveness search numbers the states it visits, and recalls the ones a lasso passes once
//! it has freed the tables, so that replaying the lasso still detects a machine that is not
//! deterministic.

use std::collections::{BTreeSet, HashMap};
use std::hash::Hash;

use super::store::{Chunks, Index, Tag};
use crate::coverage::Offer;
use crate::hash::Engine;
use crate::matching::{Canonical, Exact, Matching, Numbered, Visited, Wide};
use crate::parallel::record::Ledger;
use crate::progress::Hook;
use crate::search::{At, Bounds, Find, Names, Record, Run, Search};
use crate::{Machine, Parallel};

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

/// As [`Recall`], for a search on several threads, which numbers states as it finds them.
pub(super) trait Share<Q>: Recall<Q> {
	type Numbered: Matching<Q, Probe = Self::Probe, Note = u32, Small: Send, Shard: Send>;
	/// What is kept of a probe until its state is placed among the others.
	type Stamp: From<Self::Probe> + Copy + Send;
	/// What is kept of the tables, freed of all else.
	type Tables;
	/// As [`Kept`](Recall::Kept).
	type Shared;

	/// Add the stamps of the next states visited to `digest`, if it is read.
	fn log(digest: &mut Digest, stamps: &[Self::Stamp]);

	/// Free the tables.
	fn share(visited: Visited<Q, Self::Numbered>) -> Self::Tables;

	/// Keep the `numbers` of the states with what is kept by them.
	fn with_numbers(kept: Self::Tables, numbers: Chunks<u32>) -> Self::Shared;

	/// As [`recall`](Recall::recall), given the `digest` of the states but the initial one.
	fn recall_shared<M, C, D>(
		kept: Self::Shared,
		digest: Digest,
		run: Run<'_, M, C, D>,
		workers: Parallel,
		states: Vec<u32>,
	) -> HashMap<u32, Self::Key>
	where
		M: Machine + Send + Sync,
		C: Canonical<M, Key = Q> + Sync,
		Q: Send;
}

/// Nothing, made of any probe.
#[derive(Clone, Copy)]
pub(super) struct Unstamped;

impl From<u64> for Unstamped {
	fn from(_: u64) -> Self {
		Self
	}
}

impl<Q: Clone + Eq + Hash + Send> Share<Q> for Exact {
	type Numbered = Numbered<Self>;
	type Stamp = Unstamped;
	/// Each state with its number, in no order.
	type Tables = Vec<Vec<(Q, u32)>>;
	/// With the number of each, in order.
	type Shared = (Self::Tables, Chunks<u32>);

	fn log(_: &mut Digest, _: &[Unstamped]) {}

	fn share(visited: Visited<Q, Numbered<Self>>) -> Self::Tables {
		visited.into_chunks()
	}

	fn with_numbers(kept: Self::Tables, numbers: Chunks<u32>) -> Self::Shared {
		(kept, numbers)
	}

	fn recall_shared<M, C, D>(
		(kept, numbers): Self::Shared,
		_: Digest,
		_: Run<'_, M, C, D>,
		_: Parallel,
		states: Vec<u32>,
	) -> HashMap<u32, Q>
	where
		M: Machine + Send + Sync,
		C: Canonical<M, Key = Q> + Sync,
	{
		let number = |state: u32| (*numbers.get(state as usize), state);
		let wanted: HashMap<u32, u32> = states.into_iter().map(number).collect();
		(kept.into_iter().flatten())
			.filter_map(|(key, number)| Some((*wanted.get(&number)?, key)))
			.collect()
	}
}

impl<Q: Clone + Hash + Send> Share<Q> for Wide {
	type Numbered = Numbered<Self>;
	type Stamp = [u64; 2];
	type Tables = ();
	type Shared = ();

	fn log(digest: &mut Digest, stamps: &[[u64; 2]]) {
		stamps.iter().for_each(|&stamp| digest.add(stamp));
	}

	fn share(_: Visited<Q, Numbered<Self>>) {}

	fn with_numbers((): (), _: Chunks<u32>) {}

	fn recall_shared<M, C, D>(
		(): (),
		digest: Digest,
		run: Run<'_, M, C, D>,
		workers: Parallel,
		states: Vec<u32>,
	) -> HashMap<u32, [u64; 2]>
	where
		M: Machine + Send + Sync,
		C: Canonical<M, Key = Q> + Sync,
	{
		let run = Run {
			init: run.init,
			bounds: run.bounds,
			canonical: run.canonical,
			// Every rule held of these states already.
			mode: Find,
		};
		let wanted: BTreeSet<u32> = states.into_iter().collect();
		let mut found = HashMap::new();
		let mut again = Digest::default();
		let mut index = 0;
		let mut look = |stamps: &[[u64; 2]]| {
			for &stamp in stamps {
				if wanted.contains(&index) {
					found.insert(index, stamp);
				}
				index += 1;
			}
		};
		let init = run.canonical.key(run.init);
		look(&[<Self as Matching<Q>>::probe(Engine::detect(), &init)]);
		let (done, _) = run.record_in::<Self, _>(
			workers,
			&|_, _, _, _| false,
			|_| false,
			(&mut Vec::new(), Names::NONE, &mut Hook::default()),
			&Stamps,
			|_, stamps| {
				look(stamps);
				<Self as Share<Q>>::log(&mut again, stamps);
			},
		);
		assert!(
			matches!(done, Search::Done(_)) && again == digest,
			"a second search visited different states: `events` or `step` is not deterministic"
		);
		found
	}
}

/// Keeps each state's probe alone.
struct Stamps;

impl<M: Machine, P: Copy + Send, N> Ledger<M, P, N> for Stamps {
	type Stamp = P;
	type Scribe<'l> = ();
	type Watch<'l> = ();

	fn stamp(&self, probe: P) -> P {
		probe
	}

	fn scribe(&self) {}

	fn watch(&self, _: u32) {}
}
