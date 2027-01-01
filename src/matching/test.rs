use std::collections::HashMap;

use super::{Note, Number, SHARDS, SPLIT, Tables, Visited, part};
use crate::hash::{Engine, Fingerprint};

/// A note that names `id`, where notes are kept.
fn note<N: Note>(id: u64) -> N {
	N::new(0, !id as u32 as usize)
}

/// A fingerprint sharing its slot hash with three others, and its shard with more.
fn colliding(id: u64) -> Fingerprint {
	let mixed = |id: u64| id.wrapping_mul(0x9e37_79b9_7f4a_7c15);
	[mixed(id / 4), mixed(id / 64) ^ (id % 4)]
}

fn hashed(id: u64) -> Fingerprint {
	Engine::detect().digest(&id)
}

/// Insert a stream with repeats running well past the move into shards, checking every answer
/// against a plain map before and after it.
fn matches_a_map<N: Note + PartialEq + std::fmt::Debug>(print: fn(u64) -> Fingerprint) {
	let mut visited = Visited::<N>::default();
	let mut map = HashMap::new();
	let mut seed = 0x9e37_79b9_7f4a_7c15u64;
	for turn in 0..4 * SPLIT as u64 {
		seed ^= seed << 13;
		seed ^= seed >> 7;
		seed ^= seed << 17;
		// Drawn from three times the states kept at the move, so about a third repeat.
		let id = seed % (3 * SPLIT as u64);
		let known = map.get(&id).copied();
		assert_eq!(visited.find(print(id)), known, "{id}");
		assert_eq!(visited.note(print(id), note(turn)).err(), known, "{id}");
		let kept = *map.entry(id).or_insert_with(|| note(turn));
		assert_eq!(visited.find(print(id)), Some(kept), "{id}");
	}
	assert!(matches!(visited.0, Tables::Sharded(_)), "never sharded");
	for id in 0..3 * SPLIT as u64 {
		assert_eq!(visited.find(print(id)), map.get(&id).copied(), "{id}");
	}
}

#[test]
fn visited_matches_a_map() {
	matches_a_map::<()>(hashed);
	matches_a_map::<()>(colliding);
}

#[test]
fn numbered_matches_a_map() {
	matches_a_map::<Number>(hashed);
	matches_a_map::<Number>(colliding);
}

/// Each state keeps the first number given it, however the tables split and join.
#[test]
fn numbers_stay_with_their_states() {
	for print in [hashed, colliding] {
		let mut visited = Visited::<Number>::default();
		for (round, count) in [1, 3, SHARDS / 16, SHARDS, 7].into_iter().enumerate() {
			let mut parts = visited.split(count);
			for id in 0..(round as u64 + 1) * (SPLIT as u64 / 2) {
				let print = print(id);
				let part = &mut parts[part(print, count)];
				let number = note::<Number>(id);
				let known = (id < round as u64 * (SPLIT as u64 / 2)).then_some(number);
				assert_eq!(part.find(print), known);
				let offer = if known.is_some() { Number::default() } else { number };
				assert_eq!(part.note(print, offer).err(), known);
				assert_eq!(part.find(print), Some(number));
			}
			visited = Visited::join(parts);
		}
		let kept: HashMap<_, _> = visited.into_chunks().into_iter().flatten().collect();
		let expected: HashMap<_, _> = (0..5 * (SPLIT as u64 / 2)).map(|id| (print(id), note(id))).collect();
		assert_eq!(kept, expected);
	}
}

#[test]
fn every_bit_of_a_fingerprint_counts() {
	fn counts<N: Note>() {
		// Exercise both shard selection and comparisons within a shard.
		let mut seen = Visited::<N>(Tables::Sharded(N::shards(Tables::default())));
		let print = [0x0123_4567_89ab_cdef, 0xfedc_ba98_7654_3210];
		assert!(seen.note(print, N::default()).is_ok());
		for bit in 0..64 {
			for word in 0..2 {
				let mut other = print;
				other[word] ^= 1 << bit;
				assert!(seen.find(other).is_none(), "bit {bit} of word {word}");
				assert!(seen.note(other, N::default()).is_ok(), "bit {bit} of word {word}");
			}
		}
		assert!(seen.find(print).is_some());
	}
	counts::<()>();
	counts::<Number>();
}

/// Split into any number of parts, whether or not it was sharded yet, each part answers for
/// the states it holds, takes new ones, and joins back into every state.
fn splits_and_joins<N: Note>(print: fn(u64) -> Fingerprint) {
	for states in [10, 2 * SPLIT as u64] {
		let mut visited = Visited::<N>::default();
		for id in 0..states {
			assert!(visited.note(print(id), N::default()).is_ok());
		}
		for (round, count) in [1, 2, 3, SHARDS / 16, SHARDS * 125 / 128, SHARDS, 5, 1]
			.into_iter()
			.enumerate()
		{
			let mut parts = visited.split(count);
			assert_eq!(parts.len(), count);
			let added = states + round as u64;
			for id in 0..=added {
				let print = print(id);
				let held = &mut parts[part(print, count)];
				assert_eq!(held.find(print).is_some(), id != added, "{id} of {count}");
				assert_eq!(held.note(print, N::default()).is_ok(), id == added, "{id} of {count}");
			}
			visited = Visited::join(parts);
		}
		for id in 0..states + 20 {
			assert_eq!(visited.find(print(id)).is_some(), id < states + 8, "{id}");
		}
	}
}

#[test]
fn visited_splits_and_joins() {
	splits_and_joins::<()>(hashed);
	splits_and_joins::<()>(colliding);
	splits_and_joins::<Number>(hashed);
	splits_and_joins::<Number>(colliding);
}
