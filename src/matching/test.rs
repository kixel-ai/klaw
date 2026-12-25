use std::collections::HashSet;
use std::hash::{Hash, Hasher};
use std::sync::atomic::{AtomicU64, Ordering};

use super::{Exact, Matching, Mint, Note, Numbered, SPLIT, Small, Tables, Visited, Wide, part};
use crate::hash::Engine;

/// A state sharing its hash with three others, which `Eq` tells apart.
#[derive(Clone, PartialEq, Eq)]
struct Colliding(u64);

impl From<u64> for Colliding {
	fn from(state: u64) -> Self {
		Self(state)
	}
}

impl Hash for Colliding {
	fn hash<H: Hasher>(&self, hasher: &mut H) {
		(self.0 / 4).hash(hasher);
	}
}

/// Insert a stream with repeats running well past the move into shards, checking every answer
/// against a plain set before and after it.
fn matches_a_set<M: From<u64>, K: Matching<M>>() {
	let mut visited = Visited::<M, K>::default();
	let mut set = HashSet::new();
	let engine = Engine::detect();
	let mut seed = 0x9e37_79b9_7f4a_7c15u64;
	for _ in 0..4 * SPLIT {
		seed ^= seed << 13;
		seed ^= seed >> 7;
		seed ^= seed << 17;
		// Drawn from three times the states kept at the move, so about a third repeat.
		let id = seed % (3 * SPLIT as u64);
		let state = M::from(id);
		let probe = K::probe(engine, &state);
		assert_eq!(visited.contains(&state, probe), set.contains(&id), "{id}");
		assert_eq!(visited.insert(&state, probe), set.insert(id), "{id}");
		assert!(visited.contains(&state, probe));
	}
	assert!(matches!(visited.0, Tables::Sharded(_)), "never sharded");
	for id in 0..3 * SPLIT as u64 {
		let state = M::from(id);
		assert_eq!(
			visited.contains(&state, K::probe(engine, &state)),
			set.contains(&id),
			"{id}"
		);
	}
}

#[test]
fn visited_matches_a_set_by_fingerprint() {
	matches_a_set::<u64, Wide>();
}

#[test]
fn visited_matches_a_set_exactly() {
	matches_a_set::<u64, Exact>();
}

#[test]
fn numbered_matches_a_set() {
	matches_a_set::<u64, Numbered<Wide>>();
	matches_a_set::<Colliding, Numbered<Exact>>();
}

/// Each state keeps the first number given it, however the tables split and join, whether by
/// fingerprint or exactly.
#[test]
fn numbers_stay_with_their_states() {
	fn stay<M: From<u64>, K: Matching<M, Note = u32>>() -> Visited<M, K> {
		let engine = Engine::detect();
		let mut visited = Visited::<M, K>::default();
		for (round, count) in [1, 3, 64, 1024, 7].into_iter().enumerate() {
			let mut parts = visited.split(count);
			for id in 0..(round as u64 + 1) * (SPLIT as u64 / 2) {
				let state = M::from(id);
				let probe = K::probe(engine, &state);
				let part = &mut parts[part::<M, K>(probe, count)];
				let known = (id < round as u64 * (SPLIT as u64 / 2)).then_some(!id as u32);
				assert_eq!(part.find(&state, probe), known);
				let number = if known.is_some() { 5 } else { !id as u32 };
				assert_eq!(part.note(&state, probe, number).err(), known);
				assert_eq!(part.find(&state, probe), Some(!id as u32));
			}
			visited = Visited::join(parts);
		}
		visited
	}
	stay::<u64, Numbered<Wide>>();
	let exact = stay::<Colliding, Numbered<Exact>>();
	let mut chunks: Vec<_> = exact.into_chunks().into_iter().flatten().collect();
	chunks.sort_unstable_by_key(|(state, _)| state.0);
	assert!(chunks.iter().map(|(state, _)| state.0).eq(0..5 * (SPLIT as u64 / 2)));
	assert!(chunks.iter().all(|(state, number)| *number == !state.0 as u32));
}

/// Parts mint numbers no other does, each until it is spent.
#[test]
fn mints_give_each_number_once() {
	let minted = AtomicU64::new(1);
	let mut mints: Vec<Mint> = (0..3).map(|_| Mint::default()).collect();
	let mut seen = HashSet::from([0]);
	for i in 0..3_000 {
		let mint = &mut mints[i * i % 3];
		let number = u32::mint(mint, &minted);
		assert_eq!(u32::mint(mint, &minted), number, "unspent");
		u32::spend(mint);
		assert!(seen.insert(number) && u64::from(number) < minted.load(Ordering::Relaxed));
	}
	// The last a `u32` holds less the one an index keeps for a niche.
	let last = AtomicU64::new(u64::from(u32::MAX) - 256);
	assert_eq!(u32::mint(&mut Mint::default(), &last), u32::MAX - 256);
	assert!(std::panic::catch_unwind(|| u32::mint(&mut Mint::default(), &last)).is_err());
}

#[test]
fn visited_matches_a_set_of_states_with_equal_hashes() {
	matches_a_set::<Colliding, Exact>();
}

#[test]
fn every_bit_of_a_fingerprint_counts() {
	// In shards, as one table compares whole fingerprints.
	let shards = <Wide as Matching<()>>::shards(Tables::One(Small::default()));
	let mut seen = Visited::<(), Wide>(Tables::Sharded(shards));
	let fingerprint = [0x0123_4567_89ab_cdef, 0xfedc_ba98_7654_3210];
	assert!(seen.insert(&(), fingerprint));
	for bit in 0..64 {
		for word in 0..2 {
			let mut other = fingerprint;
			other[word] ^= 1 << bit;
			assert!(!seen.contains(&(), other), "bit {bit} of word {word}");
			assert!(seen.insert(&(), other), "bit {bit} of word {word}");
		}
	}
	assert!(seen.contains(&(), fingerprint));
}

/// Split into any number of parts, whether or not it was sharded yet, each part answers for
/// the states it holds, takes new ones, and joins back into every state.
fn splits_and_joins<M: From<u64>, K: Matching<M>>() {
	let engine = Engine::detect();
	for states in [10, 2 * SPLIT as u64] {
		let mut visited = Visited::<M, K>::default();
		for id in 0..states {
			let state = M::from(id);
			visited.insert(&state, K::probe(engine, &state));
		}
		for (round, count) in [1, 2, 3, 64, 1000, 1024, 5, 1].into_iter().enumerate() {
			let mut parts = visited.split(count);
			assert_eq!(parts.len(), count);
			let added = states + round as u64;
			for id in 0..=added {
				let state = M::from(id);
				let probe = K::probe(engine, &state);
				let held = &mut parts[part::<M, K>(probe, count)];
				assert_eq!(held.contains(&state, probe), id != added, "{id} of {count}");
				assert_eq!(held.insert(&state, probe), id == added, "{id} of {count}");
			}
			visited = Visited::join(parts);
		}
		for id in 0..states + 20 {
			let state = M::from(id);
			assert_eq!(
				visited.contains(&state, K::probe(engine, &state)),
				id < states + 8,
				"{id}"
			);
		}
	}
}

#[test]
fn visited_splits_and_joins_by_fingerprint() {
	splits_and_joins::<u64, Wide>();
}

#[test]
fn visited_splits_and_joins_exactly() {
	splits_and_joins::<u64, Exact>();
}

#[test]
fn visited_splits_and_joins_states_with_equal_hashes() {
	splits_and_joins::<Colliding, Exact>();
}
