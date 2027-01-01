use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;

use super::Crew;

#[test]
fn crew_completes_turns_before_halting() {
	let crew = Crew::new(2);
	let turns = AtomicUsize::new(0);
	thread::scope(|scope| {
		scope.spawn(|| {
			crew.work(1, || {
				turns.fetch_add(1, Ordering::Relaxed);
				crew.finish(1, 2);
			});
		});
		for _ in 0..3 {
			crew.start(2);
			turns.fetch_add(1, Ordering::Relaxed);
			crew.finish(0, 2);
		}
		crew.halt();
	});
	assert_eq!(turns.load(Ordering::Relaxed), 6);
}

#[test]
fn inactive_workers_rejoin_the_next_full_turn() {
	let crew = Crew::new(4);
	let active = AtomicUsize::new(0);
	let counts = [const { AtomicUsize::new(0) }; 4];
	thread::scope(|scope| {
		let _halt = super::Halt(&crew);
		for (index, count) in counts.iter().enumerate().skip(1) {
			let (crew, active) = (&crew, &active);
			scope.spawn(move || {
				crew.work(index, || {
					count.fetch_add(1, Ordering::Relaxed);
					crew.finish(index, active.load(Ordering::Relaxed));
				});
			});
		}
		for (n, expected) in [(4, [1, 1, 1, 1]), (2, [2, 2, 1, 1]), (4, [3, 3, 2, 2])] {
			active.store(n, Ordering::Relaxed);
			crew.start(n);
			counts[0].fetch_add(1, Ordering::Relaxed);
			crew.finish(0, n);
			assert_eq!(counts.each_ref().map(|c| c.load(Ordering::Relaxed)), expected);
		}
	});
}

#[test]
fn halt_releases_an_incomplete_turn_and_an_idle_worker() {
	let crew = Crew::new(4);
	let started = std::sync::Barrier::new(3);
	thread::scope(|scope| {
		scope.spawn(|| crew.work(3, || panic!("inactive worker")));
		scope.spawn(|| {
			crew.work(1, || {
				started.wait();
				crew.finish(1, 3);
			})
		});
		scope.spawn(|| {
			crew.work(2, || {
				started.wait();
				// Race both finishers, leaving the leader dependent on halt's ring.
				crew.halt();
			})
		});
		crew.start(3);
		started.wait();
		crew.finish(0, 3);
		assert!(crew.stopped());
	});
	assert_eq!(crew.turns.load(Ordering::Relaxed), 0);
	assert_eq!(crew.finished.load(Ordering::Relaxed), 2);
}
