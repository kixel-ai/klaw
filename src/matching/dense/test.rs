use super::super::{Number, Set};
use super::{Dense, Index, SHARD_BYTES};
use crate::hash::Fingerprint;

const STATES: u32 = 2 * (SHARD_BYTES / size_of::<(Fingerprint, Number)>()) as u32 + 1;

fn number(index: u32) -> Number {
	Number { index, worker: 0 }
}

#[test]
fn fingerprints_sharing_a_slot_stay_apart() {
	// Every eighth has the same first half, which alone places it.
	let print = |state: u32| {
		[
			u64::from(state % 8).wrapping_mul(0x9e37_79b9_7f4a_7c15),
			u64::from(state),
		]
	};
	let mut dense = Dense::default();
	for state in 0..STATES {
		assert_eq!(dense.find(print(state)), None);
		assert_eq!(dense.note(print(state), number(!state)), Ok(()));
		assert_eq!(dense.note(print(state), number(0)), Err(number(!state)));
	}
	for state in 0..STATES {
		assert_eq!(dense.find(print(state)), Some(number(!state)));
	}
	assert_eq!(dense.len(), STATES as usize);
	// In insertion order, which numbering a level's suffix relies on.
	assert!(
		dense
			.into_prints()
			.eq((0..STATES).map(|state| (print(state), number(!state))))
	);
}

#[test]
fn splitting_preserves_colliding_fingerprints_and_their_numbers() {
	// Identical placement hashes both within a shard and across shards.
	let print = |key: u32| [0, u64::from(key % 2) << 63 | u64::from(key)];
	let mut index = Index::new();
	for key in 0..16 {
		assert_eq!(index.insert(print(key)), Ok(key));
	}
	index.split();
	for key in 0..16 {
		assert_eq!(index.find(print(key)), Some(key));
		assert_eq!(index.insert(print(key)), Err(key));
	}
	assert_eq!(index.find(print(16)), None);
}
