use std::collections::HashMap;

use super::super::{EMPTY, Number, Set};
use super::{Dense, Index};
use crate::hash::Fingerprint;

const STATES: u32 = if cfg!(miri) { 64 } else { 2048 };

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
	let kept: HashMap<_, _> = dense.into_chunks().into_iter().flatten().collect();
	let expected: HashMap<_, _> = (0..STATES).map(|state| (print(state), number(!state))).collect();
	assert_eq!(kept, expected);
}

#[test]
fn dense_resolves_zero_inline_and_overflow_workers_across_growth() {
	let mut dense = Dense::default();
	// Include `[0, 0]` sentinel, worker 0, inline workers `1..1023`, and overflow worker `>= 1023`.
	let workers = [0u32, 1, 7, 1022, 1023, 1024, 5000];
	let mut offsets = vec![0u32; 5001];
	for &w in &workers {
		offsets[w as usize] = w * 10;
	}
	// Level 0 (indices 0..10): finalized with worker 0.
	for i in 0..10u32 {
		let fp = [u64::from(i) + 1, u64::from(i).wrapping_mul(3)];
		assert_eq!(dense.note(fp, Number { index: i, worker: 0 }), Ok(()));
	}
	// Level 1 (indices >= 10): insert enough entries to trigger mid-level growth, including `[0, 0]`.
	assert_eq!(dense.note(EMPTY, Number { index: 10, worker: 1 }), Ok(()));
	let mut expected = HashMap::new();
	for i in 0..10u32 {
		expected.insert(
			[u64::from(i) + 1, u64::from(i).wrapping_mul(3)],
			Number { index: i, worker: 0 },
		);
	}
	expected.insert(EMPTY, Number { index: 20, worker: 0 });
	let count = if cfg!(miri) { 32u32 } else { 256u32 };
	for k in 0..count {
		let w = workers[k as usize % workers.len()];
		let idx = 11 + k;
		let fp = [u64::from(k).wrapping_mul(0x9e37_79b9_7f4a_7c15), u64::from(k) + 100];
		assert_eq!(dense.note(fp, Number { index: idx, worker: w }), Ok(()));
		assert_eq!(dense.find(fp), Some(Number { index: idx, worker: w }));
		expected.insert(
			fp,
			Number {
				index: idx + offsets[w as usize],
				worker: 0,
			},
		);
	}
	dense.resolve(10, &offsets);
	for (&fp, &want) in &expected {
		assert_eq!(dense.find(fp), Some(want), "resolved {fp:?}");
	}
	let kept: HashMap<_, _> = dense.into_chunks().into_iter().flatten().collect();
	assert_eq!(kept, expected);
}

#[test]
fn shards_preserve_colliding_fingerprints_and_their_numbers() {
	// Identical placement hashes both within a shard and across shards, including `[0, 0]`.
	let print = |key: u32| -> Fingerprint {
		if key == 0 {
			EMPTY
		} else {
			[0, u64::from(key % 2) << 63 | u64::from(key)]
		}
	};
	let mut index = Index::new();
	for key in 0..16 {
		assert_eq!(index.insert(print(key)), Ok(key));
	}
	for key in 0..16 {
		assert_eq!(index.find(print(key)), Some(key));
		assert_eq!(index.insert(print(key)), Err(key));
	}
	assert_eq!(index.find(print(16)), None);
	let batch: Vec<_> = (0..18).map(print).collect();
	let mut ids = [u32::MAX; 18];
	let new_mask = index.note_serial_batch(&batch, &mut ids);
	// Entries 0..16 were already inserted; 16 and 17 are new.
	assert_eq!(new_mask, (1u32 << 16) | (1u32 << 17));
	for key in 0..18 {
		assert_eq!(ids[key as usize], key);
	}
}
