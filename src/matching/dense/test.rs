use std::cell::Cell;
use std::panic::AssertUnwindSafe;

use super::{Dense, Index, SHARD_BYTES, SPLIT};

const STATES: u32 = 2 * (SHARD_BYTES / size_of::<(u32, u32)>()) as u32 + 1;

/// A hash shared by every eighth state, which `Eq` alone tells apart.
fn hash(state: u32) -> u64 {
	u64::from(state % 8).wrapping_mul(0x9e37_79b9_7f4a_7c15)
}

#[test]
fn states_with_equal_hashes_stay_apart() {
	let mut dense = Dense::default();
	for state in 0..STATES {
		assert_eq!(dense.find(&state, hash(state)), None);
		assert_eq!(dense.insert(&state, hash(state), !state), Ok(()));
		assert_eq!(dense.insert(&state, hash(state), 0), Err(!state));
	}
	for state in 0..STATES {
		assert_eq!(dense.find(&state, hash(state)), Some(!state));
	}
	assert_eq!(dense.len(), STATES as usize);
	assert!(dense.into_states().eq((0..STATES).map(|state| (state, !state))));
}

/// Panics when cloned if told to.
#[derive(PartialEq, Eq)]
struct Fragile<'a>(u32, &'a Cell<bool>);

impl Clone for Fragile<'_> {
	fn clone(&self) -> Self {
		assert!(!self.1.get(), "told to");
		Self(self.0, self.1)
	}
}

#[test]
fn a_panicking_clone_adds_nothing() {
	let broken = Cell::new(false);
	let mut dense = Dense::default();
	for state in 0..=(SHARD_BYTES / size_of::<Fragile>()) as u32 {
		let state = Fragile(state, &broken);
		broken.set(true);
		let insert = AssertUnwindSafe(|| dense.insert(&state, hash(state.0), ()));
		assert!(std::panic::catch_unwind(insert).is_err());
		broken.set(false);
		assert_eq!(dense.find(&state, hash(state.0)), None);
		assert_eq!(dense.insert(&state, hash(state.0), ()), Ok(()));
		assert_eq!(dense.find(&state, hash(state.0)), Some(()));
	}
}

/// A failed clone at the split must leave every number intact and the next one unspent.
#[test]
fn a_failed_key_keeps_insertion_order() {
	let mut index = Index::<u64, u32>::new();
	let shard = |key: &u64| key.rotate_right(10);
	let mut insert = |key: u64, fail: bool| {
		index.insert(
			key,
			shard(&key),
			|k| *k == key,
			|k| *k,
			shard,
			|| {
				assert!(!fail, "clone failed");
				key
			},
		)
	};
	for i in 0..SPLIT as u32 {
		assert_eq!(insert(u64::from(i), false), Ok(i));
	}
	let next = SPLIT as u64;
	assert!(std::panic::catch_unwind(AssertUnwindSafe(|| insert(next, true))).is_err());
	assert_eq!(insert(next, false), Ok(SPLIT as u32));
	for i in 0..=SPLIT as u32 {
		assert_eq!(insert(u64::from(i), true), Err(i));
	}
	assert!(index.keys.into_iter().eq(0..=next));
}
