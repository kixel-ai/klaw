//! Searching a larger model: symmetry reduction, several threads, and fingerprints.
//!
//! Five interchangeable workers share two permits. Which worker holds one never matters, only how
//! many do, so [`klaw::Checker::canonical`] visits one state of each set that differs only in
//! which worker is which. That shrinks the search, [`klaw::Checker::threads`] speeds it up, and
//! [`klaw::Checker::fingerprint`] saves memory; none changes the verdict.
//!
//! Run with `cargo run --example parallel_symmetry`.

use std::num::NonZeroUsize;

use klaw::{Machine, Step};

const WORKERS: usize = 5;
const PERMITS: usize = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
enum Worker {
	Waiting,
	Working,
	Done,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Pool {
	workers: [Worker; WORKERS],
	permits: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Event {
	Acquire(usize),
	Finish(usize),
}

impl Pool {
	fn new() -> Self {
		Self {
			workers: [Worker::Waiting; WORKERS],
			permits: PERMITS,
		}
	}

	fn count(&self, state: Worker) -> usize {
		self.workers.iter().filter(|worker| **worker == state).count()
	}

	/// The same key for every pool that differs only in which worker is which.
	fn sorted(&self) -> Self {
		let mut pool = self.clone();
		pool.workers.sort_unstable();
		pool
	}
}

impl Machine for Pool {
	type Event = Event;

	fn events(&self, out: &mut Vec<Event>) {
		out.extend((0..WORKERS).flat_map(|id| [Event::Acquire(id), Event::Finish(id)]));
	}

	fn step(&self, event: &Event, cx: Step<'_, Self>) -> klaw::Transition {
		match event {
			Event::Acquire(id) if self.workers[*id] == Worker::Waiting && self.permits > 0 => {
				let (next, commit) = cx.mutate();
				next.workers[*id] = Worker::Working;
				next.permits -= 1;
				commit.done()
			}
			Event::Finish(id) if self.workers[*id] == Worker::Working => {
				let (next, commit) = cx.mutate();
				next.workers[*id] = Worker::Done;
				next.permits += 1;
				commit.done()
			}
			_ => cx.refuse(),
		}
	}

	fn invariant(&self) -> Result<(), &'static str> {
		if self.permits + self.count(Worker::Working) == PERMITS {
			Ok(())
		} else {
			Err("PermitsConserved")
		}
	}

	fn quiet(&self) -> Result<(), &'static str> {
		if self.count(Worker::Done) == WORKERS {
			Ok(())
		} else {
			Err("Deadlock")
		}
	}
}

/// The last worker starts as another is still working.
fn overlaps_last(_: &Pool, event: &Event, after: &Pool) -> bool {
	matches!(event, Event::Acquire(_)) && after.count(Worker::Waiting) == 0 && after.count(Worker::Working) == 2
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
	let exact = klaw::checker(Pool::new()).check()?.stats;

	// The audit visits every concrete state to test that the key really is a symmetry, so run it
	// on a small instance.
	let one = klaw::checker(Pool::new())
		.canonical(Pool::sorted)
		.fingerprint()
		.audit()
		.cover("exhausted", |pool| pool.permits == 0)
		.cover_step("overlaps_last", overlaps_last)
		.check()?;
	println!(
		"{} states exactly, {} up to symmetry",
		exact.distinct, one.stats.distinct
	);
	assert_eq!((exact.distinct, one.stats.distinct), (192, 15));

	// Reuse the matching choices audited above without repeating the audit.
	let many = klaw::checker(Pool::new())
		.canonical(Pool::sorted)
		.fingerprint()
		.assume_sound()
		.threads(NonZeroUsize::new(4).expect("4 is not zero"))
		.cover("exhausted", |pool| pool.permits == 0)
		.cover_step("overlaps_last", overlaps_last)
		.check()?;
	assert_eq!(many.stats.distinct, one.stats.distinct);

	// Several schedules tie for shortest. Even with symmetry reduction, the chosen
	// events replay on the actual machine and reach the goal on the final step.
	let witness = many.witness("overlaps_last").expect("`check` covers it");
	let shortest = one.witness("overlaps_last").expect("as above").events.len();
	assert_eq!(witness.events.len(), shortest);
	let mut replay = witness.replay();
	let mut before = witness.init.clone();
	while let Some(event) = replay.step() {
		assert_eq!(
			overlaps_last(&before, event, replay.state()),
			replay.taken() == shortest
		);
		println!("{}. {event:?}: {:?}", replay.taken(), replay.state().workers);
		before.clone_from(replay.state());
	}

	// `find` asks for one state, or proves that there is none.
	let greedy = klaw::checker(Pool::new())
		.canonical(Pool::sorted)
		.audit()
		.parallel()
		.find(|pool| pool.count(Worker::Working) > PERMITS)?;
	assert!(greedy.is_none(), "no more than {PERMITS} workers work at once");
	Ok(())
}
