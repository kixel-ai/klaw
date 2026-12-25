//! What reading a [`Report`] costs, and what registering a goal refuses. The
//! [oracle](crate::oracle) checks which witnesses come back.

use std::cell::{Cell, RefCell};
use std::hash::Hasher;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use super::*;
use crate::tests::spread;

/// A ring of `size` states, stepped forward or back to zero, counting its calls.
#[derive(Clone, Debug)]
struct Ring {
	at: usize,
	size: usize,
	calls: Arc<Calls>,
}

#[derive(Debug, Default)]
struct Calls {
	events: AtomicUsize,
	steps: AtomicUsize,
}

impl Calls {
	/// The `events` and `step` calls since last taken.
	fn take(&self) -> (usize, usize) {
		(
			self.events.swap(0, Ordering::Relaxed),
			self.steps.swap(0, Ordering::Relaxed),
		)
	}
}

impl PartialEq for Ring {
	fn eq(&self, other: &Self) -> bool {
		self.at == other.at
	}
}

impl Eq for Ring {}

impl Hash for Ring {
	fn hash<H: Hasher>(&self, hasher: &mut H) {
		self.at.hash(hasher);
	}
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Move {
	Next,
	Reset,
}

impl Machine for Ring {
	type Event = Move;

	fn step(&self, event: Move, cx: &mut Step<'_, Self>) -> Result<(), Disabled> {
		self.calls.steps.fetch_add(1, Ordering::Relaxed);
		cx.mutate().at = match event {
			Move::Next => (self.at + 1) % self.size,
			Move::Reset => 0,
		};
		Ok(())
	}

	fn events(&self, out: &mut Vec<Move>) {
		self.calls.events.fetch_add(1, Ordering::Relaxed);
		out.extend([Move::Next, Move::Reset]);
	}
}

impl Fair for Ring {
	type Class = ();

	fn fairness(&self, _: &Move) -> Fairness {
		Fairness::Unfair
	}
}

fn ring(size: usize) -> Ring {
	Ring {
		at: 0,
		size,
		calls: Arc::default(),
	}
}

/// One search per check, none more for reading the counts, and one replay however many
/// witnesses are read, which stops at the deepest.
#[test]
fn searches_once_until_a_witness_is_read() {
	let init = ring(100);
	let calls = Arc::clone(&init.calls);
	let once = (100, 200);

	let plain = checker(init.clone()).check().unwrap();
	assert_eq!(calls.take(), once);
	assert!(plain.witnesses().is_empty());
	assert!(plain.witness("ten").is_none());
	assert_eq!(calls.take(), (0, 0));

	let one = || {
		checker(init.clone())
			.cover("ten", |r| r.at == 10)
			.cover_step("reset", |before, event, _| before.at == 20 && *event == Move::Reset)
	};
	let many = || {
		spread(checker(init.clone()), 3)
			.cover("ten", |r| r.at == 10)
			.cover_step("reset", |before, event, _| before.at == 20 && *event == Move::Reset)
	};
	// Threads offer the events of the state they stop at once more, to name the last.
	let runs: [(&dyn Fn() -> _, _); 2] = [(&|| one().check().unwrap(), 0), (&|| many().check().unwrap(), 1)];
	for (run, again) in runs {
		let report = run();
		assert_eq!(calls.take(), once);
		assert_eq!(
			report.stats,
			Stats {
				queue: 1,
				..plain.stats
			}
		);
		assert_eq!(
			format!("{report:?}"),
			format!(
				"Report {{ stats: {:?}, goals: [\"ten\", \"reset\"], .. }}",
				report.stats
			)
		);
		assert!(report.witness("absent").is_none());
		assert_eq!(calls.take(), (0, 0));

		assert_eq!(report.witness("ten").unwrap().events, [Move::Next; 10]);
		// Through both steps out of the 21st state, then along each witness, one more to ask the
		// first's goal where it ends, and through the 21st's again to find the second's last.
		assert_eq!(calls.take(), (21 + 10 + 1 + 21 + again, 42 + 10 + 1 + 22));
		let reset = report.witness("reset").unwrap();
		assert_eq!((reset.events.len(), reset.events[20]), (21, Move::Reset));
		assert_eq!(report.witnesses().len(), 2);
		assert_eq!(calls.take(), (0, 0));
	}

	// Missing a goal costs no more, so the depths of those reached stand in for witnesses.
	let Err(Error::Uncovered(uncovered)) = one().cover_quiet("quiet", |_| true).check() else {
		panic!("a ring has no quiet state");
	};
	assert_eq!(calls.take(), once);
	assert_eq!(uncovered.missing, ["quiet"]);
	let reached: Vec<_> = uncovered.reached.iter().map(|goal| (goal.name, goal.depth)).collect();
	assert_eq!(reached, [("ten", 10), ("reset", 21)]);
}

/// A liveness run keeps each state's way in, so a witness costs its own steps alone.
#[test]
fn live_replays_only_the_witness() {
	let init = ring(100);
	let calls = Arc::clone(&init.calls);
	let report = checker(init)
		.cover("ten", |r| r.at == 10)
		.cover_step("lap", |before, _, after| before.at == 99 && after.at == 0)
		.live(&[Property::eventually("start", |r: &Ring| r.at == 0)])
		.unwrap();
	assert_eq!(calls.take(), (100, 200));
	assert_eq!(report.witness("lap").unwrap().events, [Move::Next; 100]);
	// The last step was seen to be enabled, so only those before it are taken again.
	assert_eq!(calls.take(), (10 + 99, 10 + 99));
	assert_eq!(report.witness("ten").unwrap().events.len(), 10);
	assert_eq!(calls.take(), (0, 0));
}

/// Each goal is asked once of each state or step until it holds, and may hold what no thread
/// could share.
#[test]
fn one_thread_takes_goals_that_are_not_sync() {
	let asked = Rc::new(RefCell::new(Vec::new()));
	let steps = Cell::new(0);
	let report = checker(ring(4))
		.cover("three", {
			let asked = Rc::clone(&asked);
			move |r| {
				asked.borrow_mut().push(r.at);
				r.at == 3
			}
		})
		.cover_step("last", |before, event, _| {
			steps.set(steps.get() + 1);
			before.at == 3 && *event == Move::Reset
		})
		.check()
		.unwrap();
	assert_eq!(*asked.borrow(), [0, 1, 2, 3]);
	// Two out of each state, all but three into a state already visited.
	assert_eq!(steps.get(), 8);
	assert_eq!(report.witness("last").unwrap().events.len(), 4);

	let last = Cell::new(None);
	let found = checker(ring(4)).find_step(|before, _, after| {
		last.set(Some((before.at, after.at)));
		before.at == 2 && after.at == 0
	});
	assert_eq!(found.unwrap().unwrap().events, [Move::Next, Move::Next, Move::Reset]);
	assert_eq!(last.get(), Some((2, 0)));
}

/// A helper need not know what its caller's goals borrow.
#[test]
fn a_static_helper_takes_goals_borrowing_a_local() {
	fn base() -> Checker<'static, Ring> {
		checker(ring(4)).cover("start", |r| r.at == 0)
	}
	fn threaded() -> Checker<'static, Ring, Parallel> {
		checker(ring(4)).parallel().cover("start", |r| r.at == 0)
	}
	let target = 2;
	let report = base().cover("target", |r| r.at == target).check().unwrap();
	assert_eq!(report.witness("target").unwrap().events.len(), 2);
	let report = threaded().cover("target", |r| r.at == target).check().unwrap();
	assert_eq!(report.witness("target").unwrap().events.len(), 2);
}

/// Goals assume the invariant, so a check asks none about a state breaking it, or a step into
/// one, and reports the rule instead.
#[test]
fn a_check_asks_no_goal_past_a_broken_rule() {
	#[derive(Clone, Debug, PartialEq, Eq, Hash)]
	struct Capped(u8);

	impl Machine for Capped {
		type Event = ();

		fn step(&self, (): (), cx: &mut Step<'_, Self>) -> Result<(), Disabled> {
			cx.mutate().0 += 1;
			Ok(())
		}

		fn invariant(&self) -> Result<(), &'static str> {
			if self.0 > 2 { Err("cap") } else { Ok(()) }
		}

		fn events(&self, out: &mut Vec<()>) {
			out.push(());
		}
	}

	// Noted rather than panicked with, since a panic on several threads only starts the replay.
	let broken = AtomicBool::new(false);
	let within = |c: &Capped| {
		broken.fetch_or(c.0 > 2, Ordering::Relaxed);
		false
	};
	let one = || {
		checker(Capped(0))
			.cover("state", within)
			.cover_step("step", |before, (), after| within(before) || within(after))
	};
	let many = spread(checker(Capped(0)), 3)
		.cover("state", within)
		.cover_step("step", |before, (), after| within(before) || within(after));
	for result in [one().check(), one().audit().check(), many.check()] {
		assert_eq!(result.unwrap_err().rule(), Some("cap"));
	}
	assert!(!broken.into_inner(), "a goal saw a state breaking the invariant");
}

/// The message `run` panics with.
fn message<T>(run: impl FnOnce() -> T) -> String {
	let Err(payload) = std::panic::catch_unwind(AssertUnwindSafe(run)) else {
		panic!("did not panic");
	};
	match payload.downcast::<String>() {
		Ok(message) => *message,
		Err(payload) => payload.downcast_ref::<&str>().expect("a string payload").to_string(),
	}
}

#[test]
fn threads_refuse_goals_registered_before() {
	let two = NonZeroUsize::new(2).unwrap();
	for message in [
		message(|| checker(ring(4)).cover("one", |r| r.at == 1).parallel()),
		message(|| checker(ring(4)).cover_quiet("one", |r| r.at == 1).threads(two)),
		message(|| checker(ring(4)).cover_step("one", |_, _, r| r.at == 1).threads(two)),
		message(|| checker(ring(4)).parallel().cover("one", |r| r.at == 1).threads(two)),
	] {
		assert!(message.contains("before registering `.cover*()` goals"), "{message}");
		assert!(message.contains("`.parallel().cover(...)`"), "{message}");
	}
}

#[test]
fn find_refuses_registered_goals() {
	let one = || checker(ring(4)).cover("one", |r| r.at == 1);
	let many = || checker(ring(4)).parallel().cover("one", |r| r.at == 1);
	for message in [
		message(|| drop(one().find(|_| true))),
		message(|| drop(one().find_quiet(|_| true))),
		message(|| drop(one().find_step(|_, _, _| true))),
		message(|| drop(many().find(|_| true))),
		message(|| drop(many().find_quiet(|_| true))),
		message(|| drop(many().find_step(|_, _, _| true))),
	] {
		assert!(
			message.contains("`.find*()` does not check registered `.cover*()` goals"),
			"{message}"
		);
	}
}

#[test]
fn a_name_is_registered_once() {
	let twice = message(|| {
		checker(ring(4))
			.cover("same", |_| true)
			.cover_step("same", |_, _, _| true)
	});
	assert_eq!(twice, "duplicate coverage goal \"same\"");
}

/// A goal that answers differently the second time is not replayed to a wrong witness.
#[test]
fn a_replay_that_disagrees_panics() {
	let holds = Cell::new(true);
	let report = checker(ring(4))
		.cover("fickle", |r| r.at == 2 && holds.get())
		.check()
		.unwrap();
	holds.set(false);
	let message = message(|| report.witness("fickle").is_some());
	assert!(
		message.contains("coverage changed for \"fickle\" during replay"),
		"{message}"
	);
}

/// Events offered in another order each time leave a recorded path leading elsewhere, which is
/// not returned as a witness.
#[test]
fn a_replay_that_strays_panics() {
	/// Steps from 0 to 1 or 2, offered in turn first.
	#[derive(Clone, Debug)]
	struct Swapped {
		at: u8,
		asked: Arc<AtomicUsize>,
	}

	impl PartialEq for Swapped {
		fn eq(&self, other: &Self) -> bool {
			self.at == other.at
		}
	}

	impl Eq for Swapped {}

	impl Hash for Swapped {
		fn hash<H: Hasher>(&self, hasher: &mut H) {
			self.at.hash(hasher);
		}
	}

	impl Machine for Swapped {
		type Event = u8;

		fn step(&self, to: u8, cx: &mut Step<'_, Self>) -> Result<(), Disabled> {
			cx.mutate().at = to;
			Ok(())
		}

		fn events(&self, out: &mut Vec<u8>) {
			if self.at == 0 {
				let swap = self.asked.fetch_add(1, Ordering::Relaxed) % 2 == 1;
				out.extend(if swap { [2, 1] } else { [1, 2] });
			}
		}

		fn quiet(&self) -> Result<(), &'static str> {
			Ok(())
		}
	}

	let init = || Swapped {
		at: 0,
		asked: Arc::default(),
	};
	let two = |s: &Swapped| s.at == 2;
	for report in [
		checker(init()).cover("two", two).check().unwrap(),
		checker(init()).cover_quiet("two", two).check().unwrap(),
		spread(checker(init()), 3).cover("two", two).check().unwrap(),
		spread(checker(init()), 3).cover_quiet("two", two).check().unwrap(),
	] {
		let message = message(|| report.witness("two").map(|trace| trace.events.clone()));
		assert!(message.contains("coverage changed for \"two\""), "{message}");
	}
}
