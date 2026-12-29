//! What reading a [`Report`] costs, and what registering a goal refuses. The
//! [oracle](crate::oracle) checks which witnesses come back.

use std::cell::Cell;
use std::fmt::Debug;
use std::hash::Hasher;
use std::panic::AssertUnwindSafe;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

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

	fn step(&self, event: &Move, cx: Step<'_, Self>) -> crate::Transition {
		self.calls.steps.fetch_add(1, Ordering::Relaxed);
		let at = match event {
			Move::Next => (self.at + 1) % self.size,
			Move::Reset => 0,
		};
		cx.update(|next| next.at = at)
	}

	fn events(&self, out: &mut Vec<Move>) {
		self.calls.events.fetch_add(1, Ordering::Relaxed);
		out.extend([Move::Next, Move::Reset]);
	}
}

impl Fair for Ring {
	type Class = ();

	fn fairness(&self, _: &Move, _: &Self, out: &mut Vec<Fairness>) {
		out.push(Fairness::Unfair);
	}
}

fn ring(size: usize) -> Ring {
	Ring {
		at: 0,
		size,
		calls: Arc::default(),
	}
}

/// A check replays just the paths it needs. Reading or cloning the report runs no model code.
#[test]
fn witnesses_are_ready_when_check_returns() {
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
	for parallel in [false, true] {
		let report = if parallel { many().check() } else { one().check() }.unwrap();
		// Replay 10 and 20 steps. Workers also need to check the first endpoint
		// (one step establishes it isn't quiet) and recover Reset from the second.
		let extra = if parallel { (2, 3) } else { (0, 0) };
		assert_eq!(calls.take(), (once.0 + 30 + extra.0, once.1 + 30 + extra.1));
		assert_eq!(
			report.stats,
			Stats {
				queue: 1,
				..plain.stats
			}
		);
		assert_eq!(report.clone(), report);
		assert!(format!("{report:?}").contains("reset"));
		assert!(report.witness("absent").is_none());
		assert_eq!(calls.take(), (0, 0));

		assert_eq!(report.witness("ten").unwrap().events, [Move::Next; 10]);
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
	let reached: Vec<_> = uncovered
		.reached
		.iter()
		.map(|goal| (goal.name.as_ref(), goal.depth))
		.collect();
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
		.property(Property::eventually("start", |r: &Ring| r.at == 0).clone())
		.live()
		.unwrap();
	// The last step was seen to be enabled, so only those before it are taken again.
	assert_eq!(calls.take(), (100 + 10 + 99, 200 + 10 + 99));
	assert_eq!(report.witness("lap").unwrap().events, [Move::Next; 100]);
	assert_eq!(report.witness("ten").unwrap().events.len(), 10);
	assert_eq!(calls.take(), (0, 0));
}

/// Each goal is asked once of each state or step until it holds. A find, which never leaves its
/// thread, may hold what no thread could share.
#[test]
fn one_thread_asks_each_goal_until_it_holds() {
	let asked = Mutex::new(Vec::new());
	let steps = AtomicUsize::new(0);
	let report = checker(ring(4))
		.cover("three", |r| {
			asked.lock().unwrap().push(r.at);
			r.at == 3
		})
		.cover_step("last", |before, event, _| {
			steps.fetch_add(1, Ordering::Relaxed);
			before.at == 3 && *event == Move::Reset
		})
		.check()
		.unwrap();
	assert_eq!(*asked.lock().unwrap(), [0, 1, 2, 3]);
	// Two out of each state, all but three into a state already visited.
	assert_eq!(steps.load(Ordering::Relaxed), 8);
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
	fn base() -> Checker<'static, Ring, Full, Identity, Exact, WithGoals> {
		checker(ring(4)).cover("start", |r| r.at == 0)
	}
	fn threaded() -> Checker<'static, Ring, Parallel, Identity, Exact, WithGoals> {
		checker(ring(4)).parallel().cover("start", |r| r.at == 0)
	}
	let target = 2;
	let report = base().cover("target", |r| r.at == target).check().unwrap();
	assert_eq!(report.witness("target").unwrap().events.len(), 2);
	let report = threaded().cover("target", |r| r.at == target).check().unwrap();
	assert_eq!(report.witness("target").unwrap().events.len(), 2);
	let report = base().cover("target", |r| r.at == target).parallel().check().unwrap();
	assert_eq!(report.witness("target").unwrap().events.len(), 2);
}

#[test]
#[should_panic(expected = "`threads` must be greater than zero")]
fn checker_threads_reject_zero() {
	let _ = checker(ring(1)).threads(0);
}

/// Goals assume the invariant, so a check asks none about a state breaking it, or a step into
/// one, and reports the rule instead.
#[test]
fn a_check_asks_no_goal_past_a_broken_rule() {
	#[derive(Clone, Debug, PartialEq, Eq, Hash)]
	struct Capped(u8);

	impl Machine for Capped {
		type Event = ();

		fn step(&self, _: &(), cx: Step<'_, Self>) -> crate::Transition {
			cx.update(|next| next.0 += 1)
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

/// Two counters, each raised to 3, which end where both are. Neither `Send` nor `Sync`, unless `P`
/// is.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Climb<P>([u8; 2], P);

impl<P: Clone + Debug + Eq + Hash> Machine for Climb<P> {
	type Event = usize;

	fn step(&self, side: &usize, cx: Step<'_, Self>) -> crate::Transition {
		if self.0[*side] == 3 {
			return cx.refuse();
		}
		cx.update(|next| next.0[*side] += 1)
	}

	fn events(&self, out: &mut Vec<usize>) {
		out.extend([0, 1]);
	}

	fn quiet(&self) -> Result<(), &'static str> {
		Ok(())
	}
}

impl<P: Clone + Debug + Eq + Hash> Fair for Climb<P> {
	type Class = ();

	fn fairness(&self, _: &usize, _: &Self, out: &mut Vec<Fairness>) {
		out.push(Fairness::Weak(()));
	}
}

/// How the goals of a [`Climb`] end.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Ends {
	Reached,
	/// A goal of each kind is not.
	Missed,
	/// A goal on a state panics.
	State,
	/// A goal on a step panics.
	Step,
}

type Climber<'a, P, S, C, G> = Checker<'a, Climb<P>, S, C, Exact, G>;

/// Half of a [`Climb`]'s goals, one of each kind, on however many threads. A step into `[1, 1]`
/// is by either side, so the witnesses say which is first.
fn half<'a, P: Clone + Debug + Eq + Hash + 'static, S, C, G>(
	checker: Climber<'a, P, S, C, G>,
	names: [&'static str; 3],
	ends: Ends,
) -> Climber<'a, P, S, C, WithGoals> {
	checker
		.cover(names[0], move |c| {
			assert!(ends != Ends::State || c.0 != [2, 1], "a state");
			c.0 == [2, 2]
		})
		.cover_quiet(names[1], move |_| ends != Ends::Missed)
		.cover_step(names[2], move |before, side, after| {
			assert!(ends != Ends::Step || after.0 != [2, 0], "a step by {side}");
			before.0 != after.0 && after.0 == [1, 1] && ends != Ends::Missed
		})
}

fn first<P: Clone + Debug + Eq + Hash + 'static, S, C>(
	checker: Climber<'_, P, S, C, NoGoals>,
	ends: Ends,
) -> Climber<'_, P, S, C, WithGoals> {
	half(checker, ["state", "quiet", "step"], ends)
}

fn second<P: Clone + Debug + Eq + Hash + 'static, S, C>(
	checker: Climber<'_, P, S, C, WithGoals>,
) -> Climber<'_, P, S, C, WithGoals> {
	half(checker, ["state 2", "quiet 2", "step 2"], Ends::Reached)
}

/// All that a run reports, with every witness, or the message it panics with. The widest queue
/// counts differently on several threads.
fn outcome<P: Clone + Debug + Eq + Hash>(
	run: impl FnOnce() -> Result<Report<Trace<Climb<P>>>, Error<Trace<Climb<P>>>>,
) -> String {
	let ended = std::panic::catch_unwind(AssertUnwindSafe(|| match run() {
		Ok(report) => {
			let stats = Stats {
				queue: 0,
				..report.stats
			};
			let paths: Vec<_> = report
				.witnesses()
				.iter()
				.map(|w| (&w.name, w.path.events.len(), w.path.replay().finish().0))
				.collect();
			format!("{stats:?} {paths:?}")
		}
		Err(Error::Uncovered(mut uncovered)) => {
			uncovered.stats.queue = 0;
			let Uncovered {
				stats,
				missing,
				reached,
			} = *uncovered;
			format!("{stats:?} {missing:?} {reached:?}")
		}
		Err(error) => panic!("no rule or bound is broken: {error:?}"),
	}));
	ended.unwrap_or_else(|payload| *payload.downcast::<String>().expect("a string payload"))
}

/// Goals registered before the threads are set, after, or on both sides end a run alike, and as
/// one thread does, with every level spread over all of them.
#[test]
fn goals_and_threads_come_in_any_order() {
	let start = || checker(Climb([0; 2], ()));
	let always = || Property::eventually("ends", |c: &Climb<()>| c.0 == [3, 3]);
	// A key that merges nothing keeps every goal.
	let key = |c: &Climb<()>| c.0;
	for ends in [Ends::Reached, Ends::Missed, Ends::State, Ends::Step] {
		let one = outcome(|| second(first(start(), ends)).check());
		let expected = match ends {
			Ends::Reached => "(\"step 2\", 2, [1, 1])",
			Ends::Missed => "[\"quiet\", \"step\"] [Reached { name: \"state\", depth: 4 }",
			Ends::State => "a state",
			Ends::Step => "a step",
		};
		assert!(one.contains(expected), "{ends:?}: {one}");

		let two = 2;
		let checks = [
			outcome(|| second(first(spread(start(), 3), ends)).check()),
			outcome(|| second(spread(first(start(), ends), 3)).check()),
			outcome(|| spread(second(first(start(), ends)), 3).check()),
			outcome(|| second(first(start(), ends)).parallel().check()),
			outcome(|| second(first(start(), ends).threads(two)).threads(two).check()),
			outcome(|| {
				spread(second(first(start(), ends)).canonical(key), 3)
					.assume_sound()
					.check()
			}),
			outcome(|| {
				spread(second(first(start(), ends)), 3)
					.quotient(key)
					.assume_sound()
					.check()
			}),
		];
		for (order, many) in checks.iter().enumerate() {
			assert_eq!(*many, one, "{ends:?} in order {order}");
		}

		let one = outcome(|| second(first(start(), ends)).property(always().clone()).live());
		let lives = [
			outcome(|| {
				second(first(spread(start(), 3), ends))
					.property(always().clone())
					.live()
			}),
			outcome(|| {
				second(spread(first(start(), ends), 3))
					.property(always().clone())
					.live()
			}),
			outcome(|| {
				spread(second(first(start(), ends)), 3)
					.property(always().clone())
					.live()
			}),
		];
		for (order, many) in lives.iter().enumerate() {
			assert_eq!(*many, one, "{ends:?} live in order {order}");
		}
	}
}

/// A goal is `Sync` by what it captures, so it may ask about a machine that is not.
#[test]
fn a_machine_that_is_not_sync_takes_goals() {
	let start = || checker(Climb([0; 2], Rc::new(7)));
	let covered = || second(first(start(), Ends::Reached)).cover("shared", |c| *c.1 == 7);
	let report = covered().check().unwrap();
	assert_eq!(report.witness("shared").unwrap().events, []);
	assert_eq!(report.witness("step").unwrap().events, [0, 1]);
	let ends = Property::eventually("ends", |c: &Climb<Rc<u8>>| c.0 == [3, 3]);
	let live = covered().property(ends.clone()).live().unwrap();
	assert_eq!(live.witnesses(), report.witnesses());
}

#[test]
fn a_name_is_registered_once() {
	let twice = message(|| {
		checker(ring(4))
			.cover("same", |_| true)
			.cover_step("same", |_, _, _| true)
	});
	assert_eq!(twice, "duplicate coverage goal \"same\"");
	let across = message(|| {
		checker(ring(4))
			.cover("same", |_| true)
			.parallel()
			.cover("same", |_| true)
	});
	assert_eq!(across, twice);
}

/// A borrowed goal can go away before any witness is read.
#[test]
fn reports_outlive_their_goals() {
	fn owned<T: Clone + Send + Eq + 'static>(_: &T) {}
	let reports = {
		let target = 2;
		let search = || checker(ring(4)).cover("target", |r| r.at == target);
		let live = [Property::eventually("start", |r: &Ring| r.at == 0)];
		let graph = [Property::recoverable("start", |r: &Ring| r.at == 0)];
		[
			search().check(),
			search().parallel().check(),
			search()
				.with_properties(live[0].clone(), live.iter().skip(1).cloned())
				.live(),
			search()
				.parallel()
				.with_properties(live[0].clone(), live.iter().skip(1).cloned())
				.live(),
			search()
				.with_properties(graph[0].clone(), graph.iter().skip(1).cloned())
				.properties(),
			search()
				.parallel()
				.with_properties(graph[0].clone(), graph.iter().skip(1).cloned())
				.properties(),
		]
	};
	for report in reports {
		let report = report.unwrap();
		owned(&report);
		assert_eq!(report.witness("target").unwrap().events, [Move::Next; 2]);
	}
}

/// Workers recover the selected path on the caller. A changed goal must fail
/// during the check, even if no witness would be read.
#[test]
fn a_replay_that_disagrees_panics() {
	let holds = AtomicBool::new(true);
	let message = message(|| {
		checker(ring(4))
			.parallel()
			.cover("fickle", |r| r.at == 2 && holds.swap(false, Ordering::Relaxed))
			.check()
	});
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

		fn step(&self, to: &u8, cx: Step<'_, Self>) -> crate::Transition {
			cx.update(|next| next.at = *to)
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
	for quiet in [false, true] {
		let search = || {
			if quiet {
				checker(init()).cover_quiet("two", two)
			} else {
				checker(init()).cover("two", two)
			}
		};
		let serial = message(|| search().check());
		assert!(serial.contains("a replayed path reached a different state"), "{serial}");
		let parallel = message(|| spread(search(), 3).check());
		assert!(parallel.contains("coverage changed for \"two\""), "{parallel}");
	}
}

/// A walk along a fixed graph, noting which nodes the invariant and a step goal are asked about.
#[derive(Clone, Debug)]
struct Noted {
	at: usize,
	spec: Arc<Spec>,
}

#[derive(Debug)]
struct Spec {
	edges: Vec<Vec<usize>>,
	/// Whether each node breaks the invariant.
	broken: Vec<bool>,
	/// How often each node's invariant was checked.
	checked: Vec<AtomicUsize>,
	/// How often the goal was asked of a step into each node.
	asked: Vec<AtomicUsize>,
}

impl Noted {
	fn new(edges: Vec<Vec<usize>>, broken: &[usize]) -> Self {
		let zeros = || edges.iter().map(|_| AtomicUsize::new(0)).collect();
		let spec = Spec {
			broken: (0..edges.len()).map(|node| broken.contains(&node)).collect(),
			checked: zeros(),
			asked: zeros(),
			edges,
		};
		Self {
			at: 0,
			spec: Arc::new(spec),
		}
	}

	/// The invariant checks and goal calls for each node since last taken.
	fn take(&self) -> (Vec<usize>, Vec<usize>) {
		let take = |counts: &[AtomicUsize]| counts.iter().map(|n| n.swap(0, Ordering::Relaxed)).collect();
		(take(&self.spec.checked), take(&self.spec.asked))
	}

	/// A step goal that never holds.
	fn never(_: &Self, _: &usize, after: &Self) -> bool {
		after.spec.asked[after.at].fetch_add(1, Ordering::Relaxed);
		false
	}
}

impl PartialEq for Noted {
	fn eq(&self, other: &Self) -> bool {
		self.at == other.at
	}
}

impl Eq for Noted {}

impl Hash for Noted {
	fn hash<H: Hasher>(&self, hasher: &mut H) {
		self.at.hash(hasher);
	}
}

impl Machine for Noted {
	type Event = usize;

	fn step(&self, to: &usize, cx: Step<'_, Self>) -> crate::Transition {
		if *to != self.at {
			cx.update(|next| next.at = *to)
		} else {
			cx.stay().done()
		}
	}

	fn invariant(&self) -> Result<(), &'static str> {
		self.spec.checked[self.at].fetch_add(1, Ordering::Relaxed);
		if self.spec.broken[self.at] {
			Err("broken")
		} else {
			Ok(())
		}
	}

	fn events(&self, out: &mut Vec<usize>) {
		out.extend(&self.spec.edges[self.at]);
	}

	fn quiet(&self) -> Result<(), &'static str> {
		Ok(())
	}
}

impl Fair for Noted {
	type Class = ();

	fn fairness(&self, _: &usize, _: &Self, out: &mut Vec<Fairness>) {
		out.push(Fairness::Unfair);
	}
}

/// Run either kind of checker, by `live` with a property that always holds if `$live`, or else by
/// `check`.
macro_rules! run {
	($checker:expr, $live:expr) => {
		match $live {
			true => $checker
				.property(Property::settles("true", |_: &Noted| true).clone())
				.live(),
			false => $checker.check(),
		}
	};
}

/// How a check ended, leaving out a complete search's queue, which several threads count by level.
fn ended(result: Result<Report<Trace<Noted>>, Error<Trace<Noted>>>) -> String {
	match result {
		Ok(_) => "pass".to_string(),
		Err(Error::Violation(violation)) => {
			let at = violation.trace().replay().finish();
			assert!(at.spec.broken[at.at]);
			format!("{} {}", violation.rule, violation.trace().events.len())
		}
		Err(Error::Exceeded(exceeded)) => format!(
			"{:?} {:?} {:?} {:?}",
			exceeded.bound,
			Stats {
				queue: 0,
				..exceeded.stats
			},
			exceeded.levels,
			exceeded.trace.events.len()
		),
		Err(Error::Uncovered(uncovered)) => {
			let stats = Stats {
				queue: 0,
				..uncovered.stats
			};
			format!("{:?} {stats:?}", uncovered.missing)
		}
		Err(Error::Vacuous(_)) => unreachable!("only unconditional properties"),
	}
}

/// A state past a bound is asked nothing, neither its invariant nor a goal on the step into it,
/// though a stutter before it is.
#[test]
fn steps_past_a_bound_ask_nothing() {
	for threads in 0..=4 {
		for (by_depth, live) in [(true, false), (true, true), (false, false), (false, true)] {
			let init = Noted::new(vec![vec![0, 1], vec![]], &[]);
			let (depth, states) = if by_depth { (0, 9) } else { (9, 1) };
			let one = checker(init.clone()).max_depth(depth).max_states(states);
			let result = match threads {
				0 => run!(one.cover_step("never", Noted::never), live),
				n => run!(spread(one, n).cover_step("never", Noted::never), live),
			};
			assert!(matches!(result, Err(Error::Exceeded(_))), "{threads} threads");
			let (checked, asked) = init.take();
			assert_eq!(checked[1], 0, "{threads} threads checked a state past the bound");
			assert!(asked[0] > 0, "{threads} threads missed the stutter");
			assert_eq!(asked[1], 0, "{threads} threads asked of a state past the bound");
		}
	}
}

/// Siblings all stepping to one new state, which breaks the invariant or passes the state bound:
/// none finds it visited before that is known, so no goal is asked of it.
#[test]
fn converging_steps_ask_nothing_of_a_bad_state() {
	let siblings = 200;
	let bad = siblings + 1;
	let mut edges = vec![(1..=siblings).collect::<Vec<_>>()];
	edges.extend((1..=siblings).map(|_| vec![bad]));
	edges.push(vec![]);
	for round in 0..if cfg!(miri) { 4 } else { 200 } {
		let threads = 1 + round % 4;
		for (broken, live) in [(true, false), (true, true), (false, false), (false, true)] {
			let breaks = [bad];
			let init = Noted::new(edges.clone(), if broken { &breaks } else { &[] });
			let bound = if broken { bad + 1 } else { bad };
			let one = || checker(init.clone()).max_states(bound);
			let expected = ended(run!(one().cover_step("never", Noted::never), live));
			assert_eq!(init.take().1[bad], 0);
			let got = ended(run!(spread(one(), threads).cover_step("never", Noted::never), live));
			assert_eq!(got, expected, "{threads} threads");
			assert!(got.starts_with(if broken { "broken" } else { "States" }), "{got}");
			assert_eq!(init.take().1[bad], 0, "{threads} threads asked of the bad state");
		}
	}
}

/// A passing check with a step goal checks each state's invariant once, however many steps reach
/// it, and replaying the witnesses checks none.
#[test]
fn a_step_goal_checks_no_invariant_again() {
	let nodes = 100;
	let edges = vec![(0..nodes).collect::<Vec<_>>(); nodes];
	for (threads, live) in (1..=4).flat_map(|threads| [(threads, false), (threads, true)]) {
		let init = Noted::new(edges.clone(), &[]);
		let checker = spread(checker(init.clone()), threads)
			.cover_step("last", |before, _, after| before.at == nodes - 1 && after.at == 1);
		let report = run!(checker, live).unwrap();
		assert_eq!(init.take().0, vec![1; nodes], "{threads} threads");
		assert_eq!(report.witness("last").unwrap().events, [nodes - 1, 1]);
		assert_eq!(init.take().0, vec![0; nodes], "{threads} threads");
	}
}

/// On random graphs, breaking the invariant and bounded in depth, several threads end as one does
/// and never ask a goal of a step into a state that is too deep or breaks the invariant, nor the
/// invariant of one too deep. Where no rule breaks and no bound is passed, they ask exactly what one
/// thread does.
#[test]
fn random_step_goals_see_only_admitted_states() {
	let mut seed = 0x9e37_79b9_7f4a_7c15_u64;
	let mut next = move |bound: usize| {
		seed ^= seed << 13;
		seed ^= seed >> 7;
		seed ^= seed << 17;
		(seed >> 11) as usize % bound
	};
	let mut kinds = [0; 3];
	for round in 0..if cfg!(miri) { 4 } else { 1_500 } {
		let nodes = 1 + next(60);
		let edges: Vec<Vec<usize>> = (0..nodes)
			.map(|_| (0..next(6)).map(|_| next(nodes)).collect())
			.collect();
		let broken: Vec<_> = (0..next(3)).map(|_| next(nodes)).collect();
		let bound = if next(2) == 0 { next(5) } else { nodes };
		let mut depths = vec![usize::MAX; nodes];
		depths[0] = 0;
		let mut queue = std::collections::VecDeque::from([0]);
		while let Some(node) = queue.pop_front() {
			for &to in &edges[node] {
				if depths[to] == usize::MAX {
					depths[to] = depths[node] + 1;
					queue.push_back(to);
				}
			}
		}

		let init = Noted::new(edges, &broken);
		let threads = 1 + round % 4;
		let live = next(2) == 0;
		let one = || checker(init.clone()).max_depth(bound);
		let expected = ended(run!(one().cover_step("never", Noted::never), live));
		let single = init.take();
		let got = ended(run!(spread(one(), threads).cover_step("never", Noted::never), live));
		let (checked, asked) = init.take();
		assert_eq!(got, expected, "{threads} threads, live {live}, {:?}", init.spec);
		if got.starts_with('[') {
			kinds[0] += 1;
			assert_eq!(
				(checked, asked),
				single,
				"{threads} threads, live {live}, {:?}",
				init.spec
			);
			continue;
		}
		kinds[if got.starts_with("broken") { 1 } else { 2 }] += 1;
		for node in 0..nodes {
			let deep = depths[node] > bound;
			assert!(!deep || checked[node] == 0, "{node} in {:?}", init.spec);
			assert!(
				!(deep || init.spec.broken[node]) || asked[node] == 0,
				"{node} in {:?}",
				init.spec
			);
		}
	}
	assert!(cfg!(miri) || kinds.iter().all(|&n| n > 50), "{kinds:?}");
}

/// The goals missed and reached, each in the order registered, with only the counts a reader needs.
#[test]
fn uncovered_reads_as_a_sentence() {
	let uncovered = |run: Checker<'_, Ring, Full, Identity, Exact, WithGoals>| run.check().unwrap_err().to_string();
	assert_eq!(
		uncovered(checker(ring(3)).cover("never", |_| false)),
		"uncovered goals [\"never\"] after 3 distinct (depth 2, 0 quiet)"
	);
	let run = checker(ring(3))
		.cover("two", |r| r.at == 2)
		.cover("never", |_| false)
		.cover("start", |r| r.at == 0)
		.cover_quiet("stuck", |_| true);
	assert_eq!(
		uncovered(run),
		"uncovered goals [\"never\", \"stuck\"] after 3 distinct (depth 2, 0 quiet); \
		 reached: \"two\" (depth 2), \"start\" (depth 0)"
	);
}
