use std::collections::HashSet;

use super::{Exact, Matching, SPLIT, Tables, Visited, Wide, part};
use crate::hash::Engine;

/// Insert a stream with repeats running well past the move into shards, checking every answer
/// against a plain set before and after it.
fn matches_a_set<K: Matching<u64>>() {
	let mut visited = Visited::<u64, K>::default();
	let mut set = HashSet::new();
	let engine = Engine::detect();
	let mut seed = 0x9e37_79b9_7f4a_7c15u64;
	for _ in 0..4 * SPLIT {
		seed ^= seed << 13;
		seed ^= seed >> 7;
		seed ^= seed << 17;
		// Drawn from three times the states kept at the move, so about a third repeat.
		let state = seed % (3 * SPLIT as u64);
		let probe = K::probe(engine, &state);
		assert_eq!(visited.contains(&state, probe), set.contains(&state), "{state}");
		assert_eq!(visited.insert(&state, probe), set.insert(state), "{state}");
		assert!(visited.contains(&state, probe));
	}
	assert!(matches!(visited.0, Tables::Sharded(_)), "never sharded");
	for state in 0..3 * SPLIT as u64 {
		assert_eq!(
			visited.contains(&state, K::probe(engine, &state)),
			set.contains(&state),
			"{state}"
		);
	}
}

#[test]
fn visited_matches_a_set_by_fingerprint() {
	matches_a_set::<Wide>();
}

#[test]
fn visited_matches_a_set_exactly() {
	matches_a_set::<Exact>();
}

/// Split into any number of parts, whether or not it was sharded yet, each part answers for
/// the states it holds, takes new ones, and joins back into every state.
fn splits_and_joins<K: Matching<u64>>() {
	let engine = Engine::detect();
	for states in [10, 2 * SPLIT as u64] {
		let mut visited = Visited::<u64, K>::default();
		for state in 0..states {
			visited.insert(&state, K::probe(engine, &state));
		}
		for (round, count) in [1, 2, 3, 64, 1000, 1024, 5, 1].into_iter().enumerate() {
			let mut parts = visited.split(count);
			assert_eq!(parts.len(), count);
			let added = states + round as u64;
			for state in 0..=added {
				let probe = K::probe(engine, &state);
				let held = &mut parts[part::<u64, K>(probe, count)];
				assert_eq!(held.contains(&state, probe), state != added, "{state} of {count}");
				assert_eq!(held.insert(&state, probe), state == added, "{state} of {count}");
			}
			visited = Visited::join(parts);
		}
		for state in 0..states + 20 {
			assert_eq!(
				visited.contains(&state, K::probe(engine, &state)),
				state < states + 8,
				"{state}"
			);
		}
	}
}

#[test]
fn visited_splits_and_joins_by_fingerprint() {
	splits_and_joins::<Wide>();
}

#[test]
fn visited_splits_and_joins_exactly() {
	splits_and_joins::<Exact>();
}
