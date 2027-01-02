use std::collections::HashSet;
use std::hash::Hasher;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use super::*;

const AUDIT: bool = false;

/// Admit `state` as a worker's key is: projected first, then admitted in a second call.
fn in_two<S>(store: &dyn Store<S>, state: &S, depth: usize, per_depth: bool) -> bool {
	let mut keys = Candidates::default();
	let token = store.project(&mut keys, state);
	let seen = store.seen(&keys, &token, depth, per_depth, AUDIT);
	let admission = store.admit(&mut keys, token, depth, per_depth, AUDIT, AUDIT).unwrap();
	assert_eq!(admission.entry.is_some(), seen.is_none());
	admission.entry.is_some()
}

/// A key whose hash tells only its low bit, so unequal keys share hashes.
#[derive(Debug, PartialEq, Eq)]
struct Colliding(u64);

impl Hash for Colliding {
	fn hash<H: Hasher>(&self, state: &mut H) {
		(self.0 & 1).hash(state);
	}
}

#[test]
#[cfg(target_pointer_width = "64")]
fn oversized_depth_cannot_alias_an_admitted_key() {
	let store = project(|_: &()| ());
	assert!(store.project_and_admit(&(), 0, true, &()));
	let deep = u32::MAX as usize + 1;
	let message = crate::tests::message(|| store.project_and_admit(&(), deep, true, &()));
	assert_eq!(message, "history key depth exceeds u32");
	let mut keys = Candidates::default();
	let token = store.project(&mut keys, &());
	assert_eq!(
		store.admit(&mut keys, token, deep, true, false, false).err(),
		Some("history key depth exceeds u32")
	);
	assert!(!in_two(&*store, &(), 0, true));
	assert!(in_two(&*store, &(), deep - 1, true));
}

#[test]
fn admitting_at_once_matches_admitting_in_two_and_a_set() {
	for per_depth in [false, true] {
		// In a search each store takes one way only, and `mixed` shows they leave the same table.
		let [once, two, mixed] = [(); 3].map(|()| project(|state: &u64| Colliding(*state)));
		let mut admitted = HashSet::new();
		let mut random = 0x243f_6a88_85a3_08d3_u64;
		let mut firsts = 0;
		let turns = if cfg!(miri) { 100 } else { 2_000 };
		for turn in 0..turns {
			random = random
				.wrapping_mul(0x5851_f42d_4c95_7f2d)
				.wrapping_add(0x1405_7b7e_f767_814f);
			let (state, depth) = (random >> 58, turn * 10 / turns);
			let first = admitted.insert((state, if per_depth { depth } else { 0 }));
			firsts += usize::from(first);
			assert_eq!(once.project_and_admit(&state, depth, per_depth, &()), first);
			assert_eq!(in_two(&*two, &state, depth, per_depth), first);
			let either = if random >> 40 & 1 == 0 {
				mixed.project_and_admit(&state, depth, per_depth, &())
			} else {
				in_two(&*mixed, &state, depth, per_depth)
			};
			assert_eq!(either, first);
		}
		assert!(cfg!(miri) || (64..1_000).contains(&firsts), "{firsts} first of {turns}");
	}
}

/// A key whose projection, `Hash` or `Eq` panics while told to, and which counts its live copies.
#[derive(Clone)]
struct Panicky {
	value: u8,
	hash: Arc<AtomicBool>,
	eq: Arc<AtomicBool>,
	_live: Arc<()>,
}

impl PartialEq for Panicky {
	fn eq(&self, other: &Self) -> bool {
		assert!(!self.eq.load(Ordering::Relaxed), "broken Eq");
		self.value == other.value
	}
}

impl Eq for Panicky {}

impl Hash for Panicky {
	fn hash<H: Hasher>(&self, _: &mut H) {
		assert!(!self.hash.load(Ordering::Relaxed), "broken Hash");
	}
}

#[test]
fn a_panic_admits_nothing_and_leaves_the_store_usable() {
	let (live, [projection, hash, eq]) = (Arc::new(()), [(); 3].map(|()| Arc::new(AtomicBool::new(false))));
	let store = project(|value: &u8| {
		assert!(!projection.load(Ordering::Relaxed), "broken key");
		Panicky {
			value: *value,
			hash: hash.clone(),
			eq: eq.clone(),
			_live: live.clone(),
		}
	});
	assert!(store.project_and_admit(&0, 0, false, &[0]));
	// A key already admitted and one that is not, as both compare with the first.
	for value in [0, 1] {
		for (broken, message) in [
			(&projection, "klaw: `key` panicked after events [7]: broken key"),
			(&hash, "klaw: `key` panicked after events [7]: broken Hash"),
			(&eq, "klaw: history key equality panicked after events [7]: broken Eq"),
		] {
			broken.store(true, Ordering::Relaxed);
			let result = catch_unwind(AssertUnwindSafe(|| store.project_and_admit(&value, 1, false, &[7])));
			broken.store(false, Ordering::Relaxed);
			assert_eq!(*result.unwrap_err().downcast::<String>().unwrap(), message);
			assert_eq!(Arc::strong_count(&live), 2, "only the first key is kept");
		}
	}
	// The poisoned lock still guards a whole table.
	assert!(!store.project_and_admit(&0, 1, false, &[7]));
	assert!(!in_two(&*store, &0, 1, false));
	assert!(store.project_and_admit(&1, 1, false, &[7]));
	assert!(!in_two(&*store, &1, 1, false));
	assert_eq!(Arc::strong_count(&live), 3);
	// A worker's token must still own the candidate if equality panics.
	let mut keys = Candidates::default();
	let token = store.project(&mut keys, &2);
	eq.store(true, Ordering::Relaxed);
	let failed = catch_unwind(AssertUnwindSafe(|| {
		store.admit(&mut keys, token, 1, false, false, false)
	}));
	eq.store(false, Ordering::Relaxed);
	assert!(failed.is_err());
	assert_eq!(Arc::strong_count(&live), 3);
	// Admit enough colliding keys to grow the table, with any further user Hash set to panic.
	let pending: Vec<_> = (2..32).map(|i| store.project(&mut keys, &i)).collect();
	hash.store(true, Ordering::Relaxed);
	for token in pending {
		assert!(
			store
				.admit(&mut keys, token, 1, false, false, false)
				.unwrap()
				.entry
				.is_some()
		);
	}
	hash.store(false, Ordering::Relaxed);
	for i in 0..32 {
		assert!(!in_two(&*store, &i, 1, false));
	}
	drop(store);
	assert_eq!(Arc::strong_count(&live), 1);
}

#[test]
fn a_duplicate_key_drops_outside_the_lock() {
	#[derive(Clone, PartialEq, Eq, Hash)]
	struct Key;
	static ARMED: AtomicBool = AtomicBool::new(false);
	impl Drop for Key {
		fn drop(&mut self) {
			assert!(!ARMED.swap(false, Ordering::Relaxed), "broken Drop");
		}
	}
	let store = TypedStore {
		project: |(): &()| Key,
		engine: Engine::detect(),
		inner: Mutex::new(Table::default()),
		shards: Vec::new(),
		_marker: PhantomData,
	};
	assert!(store.project_and_admit(&(), 0, false, &()));
	let ways: [fn(&dyn Store<()>) -> bool; 2] = [
		|store| store.project_and_admit(&(), 0, false, &()),
		|store| in_two(store, &(), 0, false),
	];
	for admit in ways {
		ARMED.store(true, Ordering::Relaxed);
		catch_unwind(AssertUnwindSafe(|| admit(&store))).unwrap_err();
		assert!(!store.inner.is_poisoned(), "dropped while locked");
	}
}

#[test]
fn a_failed_comparison_cannot_grow_a_full_table() {
	let (hash, eq) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(false)));
	let store = TypedStore {
		project: |value: &u8| Panicky {
			value: *value,
			hash: hash.clone(),
			eq: eq.clone(),
			_live: Arc::new(()),
		},
		engine: Engine::detect(),
		inner: Mutex::new(Table::default()),
		shards: Vec::new(),
		_marker: PhantomData,
	};
	assert!(store.project_and_admit(&0, 0, false, &()));
	let capacity = store.lock(0).buckets.capacity();
	for i in 1..capacity {
		assert!(store.project_and_admit(&u8::try_from(i).unwrap(), 0, false, &()));
	}
	eq.store(true, Ordering::Relaxed);
	let result = catch_unwind(AssertUnwindSafe(|| store.project_and_admit(&0, 0, false, &())));
	assert!(result.is_err());
	eq.store(false, Ordering::Relaxed);
	assert_eq!(store.lock(0).buckets.capacity(), capacity);
	assert!(!store.project_and_admit(&0, 0, false, &()));
	assert!(store.project_and_admit(&u8::MAX, 0, false, &()));
}

#[test]
fn replay_comparisons_cannot_poison_admission() {
	struct Bad;
	impl Hash for Bad {
		fn hash<H: Hasher>(&self, _: &mut H) {}
	}
	impl PartialEq for Bad {
		fn eq(&self, _: &Self) -> bool {
			panic!("broken replay comparison")
		}
	}
	impl Eq for Bad {}
	let store = TypedStore {
		project: |(): &()| Bad,
		engine: Engine::detect(),
		inner: Mutex::new(Table::default()),
		shards: Vec::new(),
		_marker: PhantomData,
	};
	let mut keys = Candidates::default();
	let a = store.project(&mut keys, &());
	let b = store.project(&mut keys, &());
	let result = catch_unwind(AssertUnwindSafe(|| store.same(&keys, &a, &b)));
	assert!(result.is_err());
	assert!(!store.inner.is_poisoned());
	store.discard(&mut keys, b);
	assert_eq!(
		store.admit(&mut keys, a, 0, false, false, false).unwrap().entry,
		Some(0)
	);
}
