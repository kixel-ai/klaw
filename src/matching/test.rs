use std::collections::HashSet;

use super::{Exact, Matching, SPLIT, Tables, Visited, Wide};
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
