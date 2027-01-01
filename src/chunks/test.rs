use std::sync::Barrier;
use std::thread;

use super::{Chunks, collect};

#[test]
fn zero_sized_values_cross_chunk_boundaries() {
	let mut chunks = Chunks::<(), 2>::new();
	for _ in 0..5 {
		chunks.push(());
	}
	assert_eq!(chunks.len(), 5);
	assert_eq!(chunks.iter().count(), 5);
	assert_eq!(chunks.into_iter().count(), 5);
}

#[test]
fn values_larger_than_a_chunk_stay_addressable() {
	let mut chunks = Chunks::<[u8; 3], 2>::new();
	for i in 0..4 {
		chunks.push([i; 3]);
	}
	chunks.get_mut(2)[0] = 7;
	assert_eq!(*chunks.get(2), [7, 2, 2]);
	assert!(chunks.into_iter().eq([[0; 3], [1; 3], [7, 2, 2], [3; 3]]));
}

#[test]
fn collect_resumes_the_workers_panic() {
	let caller = thread::current().id();
	let both = Barrier::new(2);
	let panic = std::panic::catch_unwind(|| {
		collect(2, 2, |i| {
			// Neither participant can claim both items.
			both.wait();
			if thread::current().id() != caller {
				std::panic::panic_any(i);
			}
			i
		})
	})
	.unwrap_err();
	assert!(panic.downcast::<usize>().is_ok());
}
