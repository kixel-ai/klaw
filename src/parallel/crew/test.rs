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
