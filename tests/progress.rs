//! Progress callbacks, and the kind and counts of a violation, through the public API.

use std::num::NonZeroUsize;
use std::ops::ControlFlow;

use klaw::{
	Bound, Checker, Disabled, Error, Fair, Fairness, History, Machine, Property, ReplayCx, SearchPhase, Step,
	ViolationKind, checker, history, walk,
};

/// A grid of two counters up to `cap`, each cell one state, breaking a rule at a cell.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Grid {
	at: (u16, u16),
	cap: u16,
	broken: Option<(Rule, (u16, u16))>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Rule {
	Invariant,
	Step,
	Transition,
	Quiet,
}

fn grid(cap: u16, broken: Option<(Rule, (u16, u16))>) -> Grid {
	Grid {
		at: (0, 0),
		cap,
		broken,
	}
}

impl Grid {
	fn breaks(&self, rule: Rule, at: (u16, u16)) -> bool {
		self.broken == Some((rule, at))
	}
}

impl Machine for Grid {
	type Event = bool;

	fn events(&self, out: &mut Vec<bool>) {
		out.extend([false, true]);
	}

	fn step(&self, second: bool, cx: &mut Step<'_, Self>) -> Result<(), Disabled> {
		let (a, b) = self.at;
		let next = if second { (a, b + 1) } else { (a + 1, b) };
		if next.0 > self.cap || next.1 > self.cap {
			return Err(Disabled);
		}
		cx.mutate().at = next;
		cx.require(!self.breaks(Rule::Step, next), "Step");
		Ok(())
	}

	fn transition(&self, _: &bool, next: &Self) -> Result<(), &'static str> {
		if self.breaks(Rule::Transition, next.at) {
			Err("Transition")
		} else {
			Ok(())
		}
	}

	fn invariant(&self) -> Result<(), &'static str> {
		if self.breaks(Rule::Invariant, self.at) {
			Err("Invariant")
		} else {
			Ok(())
		}
	}

	fn quiet(&self) -> Result<(), &'static str> {
		if self.breaks(Rule::Quiet, self.at) {
			Err("Quiet")
		} else {
			Ok(())
		}
	}
}

impl Fair for Grid {
	type Class = ();

	fn fairness(&self, _: &bool, _: &Self, out: &mut Vec<Fairness>) {
		out.push(Fairness::Weak(()));
	}
}

fn threads(n: usize) -> NonZeroUsize {
	NonZeroUsize::new(n).unwrap()
}

#[test]
fn polls_each_level_and_every_4096_states() {
	let mut calls = Vec::new();
	let stats = checker(grid(199, None))
		.on_progress(|progress| {
			assert_eq!(progress.phase, SearchPhase::Explore);
			let above: usize = progress.levels[..progress.stats.depth].iter().sum();
			calls.push((progress.stats.depth, above));
			ControlFlow::Continue(())
		})
		.check()
		.unwrap()
		.stats;
	assert_eq!((stats.distinct, stats.depth), (40_000, 398));
	// No level holds 4,096 states, but the search passes 9 multiples of that in all.
	let extra = 40_000 / 4096;
	assert!((399..=399 + extra).contains(&calls.len()), "{}", calls.len());
	calls.dedup();
	assert_eq!(calls.len(), 399);
	assert!(calls.iter().enumerate().all(|(depth, call)| call.0 == depth));
}

#[test]
fn progress_is_cloneable_and_comparable() {
	let mut called = false;
	let _ = checker(grid(0, None))
		.on_progress(|progress| {
			let clone = *progress;
			assert_eq!(*progress, clone);
			called = true;
			ControlFlow::Break(())
		})
		.check();
	assert!(called);
}

#[test]
fn stops_mid_level_and_replays_there() {
	// Broken off at the third call at one depth: the level's start, then twice within it.
	let mut at_depth = (0, 0);
	let mut broke = false;
	let search = checker(Wide(0)).on_progress(|progress| {
		assert!(!broke, "called again once it broke");
		at_depth = match at_depth {
			(depth, calls) if depth == progress.stats.depth => (depth, calls + 1),
			_ => (progress.stats.depth, 1),
		};
		broke = at_depth.1 == 3;
		if broke {
			ControlFlow::Break(())
		} else {
			ControlFlow::Continue(())
		}
	});
	let Err(Error::Exceeded(exceeded)) = search.check() else {
		panic!("expected to be stopped");
	};
	assert_eq!((exceeded.bound, exceeded.stats.depth), (Bound::Stopped, 1));
	assert_eq!(exceeded.levels, [1, 20_000]);
	// The state 8,192 expanded before it.
	assert_eq!(exceeded.trace.replay().finish(), Wide(8192));
	assert!(
		exceeded
			.to_string()
			.starts_with("stopped by `on_progress` after 20001 distinct states")
	);

	/// A fan out to 20,000 states, each quiet.
	#[derive(Clone, Debug, PartialEq, Eq, Hash)]
	struct Wide(u16);

	impl Machine for Wide {
		type Event = u16;

		fn events(&self, out: &mut Vec<u16>) {
			if self.0 == 0 {
				out.extend(1..=20_000);
			}
		}

		fn step(&self, to: u16, cx: &mut Step<'_, Self>) -> Result<(), Disabled> {
			cx.mutate().0 = to;
			Ok(())
		}

		fn quiet(&self) -> Result<(), &'static str> {
			Ok(())
		}
	}
}

#[test]
fn rules_name_their_kind_and_counts() {
	for (rule, at, kind) in [
		(Rule::Invariant, (0, 0), ViolationKind::Invariant),
		(Rule::Invariant, (2, 1), ViolationKind::Invariant),
		(Rule::Step, (2, 1), ViolationKind::StepRule),
		(Rule::Transition, (2, 1), ViolationKind::Transition),
		(Rule::Quiet, (3, 3), ViolationKind::Quiet),
	] {
		let init = grid(3, Some((rule, at)));
		let one = checker(init.clone()).check().unwrap_err().into_violation().unwrap();
		let expected = format!("{rule:?}");
		assert_eq!((one.kind, one.rule.as_ref()), (kind, expected.as_str()));
		assert_eq!(one.trace().events.len(), usize::from(at.0 + at.1));
		let stats = one.stats.expect("a search counts");
		if rule == Rule::Quiet {
			assert_eq!((stats.distinct, stats.quiet, stats.depth), (16, 1, 6));
		} else if at == (2, 1) {
			// (0, 0), two, three, then (3, 0), and (2, 1), admitted only to break the invariant.
			assert_eq!(stats.distinct, 7 + usize::from(rule == Rule::Invariant));
			assert_eq!((stats.depth, stats.quiet), (2, 0));
		}
		for n in [1, 4] {
			let many = checker(init.clone()).threads(threads(n)).check();
			let many = many.unwrap_err().into_violation().unwrap();
			assert_eq!((many.kind, many.stats), (kind, one.stats), "{n} threads");
		}

		let mut walk = walk(init);
		let error = match walk.run(one.trace().events.iter().copied()) {
			Ok(_) => walk.check_quiet().unwrap_err(),
			Err(error) => error,
		};
		let walked = error.violation().unwrap();
		assert_eq!((walked.kind, &walked.rule, walked.stats), (kind, &one.rule, None));
	}
}

#[test]
fn properties_name_their_kind_and_every_count() {
	let stats = checker(grid(3, None)).check().unwrap().stats;
	let corner = |g: &Grid| g.at == (3, 3);
	let early = |g: &Grid| g.at == (0, 0);
	let live = |property: Property<'_, Grid>| {
		let one = checker(grid(3, None))
			.live(std::slice::from_ref(&property))
			.unwrap_err();
		let one = one.into_violation().unwrap();
		let many = checker(grid(3, None))
			.threads(threads(3))
			.live(&[property])
			.unwrap_err();
		assert_eq!(many.violation().unwrap().stats.unwrap().generated, stats.generated);
		assert_eq!(many.violation().unwrap().kind, one.kind);
		assert_eq!(one.stats, Some(stats));
		one.kind
	};
	assert_eq!(live(Property::settles("P", early)), ViolationKind::Liveness);
	assert_eq!(live(Property::recoverable("P", early)), ViolationKind::Recoverability);
	assert_eq!(
		live(Property::recoverable_within("P", 2, corner)),
		ViolationKind::Recoverability
	);
	assert_eq!(
		live(Property::eventually_within("P", 5, corner)),
		ViolationKind::Deadline
	);
	assert_eq!(live(Property::once("P", corner, |_| false)), ViolationKind::Past);

	let checked = checker(grid(3, None)).properties(&[Property::recoverable("P", early)]);
	let violation = checked.unwrap_err().into_violation().unwrap();
	assert_eq!(
		(violation.kind, violation.stats),
		(ViolationKind::Recoverability, Some(stats))
	);
}

/// Every sequence of `ends` events of four, breaking a rule at a history.
#[derive(Clone)]
struct Any {
	ends: usize,
	broken: Option<(Rule, &'static [u8])>,
}

impl History for Any {
	type Event = u8;
	type Observation = Vec<u8>;

	fn events(&self, history: &[u8], _: &Vec<u8>, out: &mut Vec<u8>) {
		if history.len() < self.ends {
			out.extend(0..4);
		}
	}

	fn replay(&self, history: &[u8], cx: &mut ReplayCx) -> Result<Vec<u8>, Disabled> {
		cx.require(self.broken != Some((Rule::Step, history)), "Step");
		Ok(history.to_vec())
	}

	fn invariant(&self, history: &Vec<u8>) -> Result<(), &'static str> {
		if self.broken == Some((Rule::Invariant, history)) {
			Err("Invariant")
		} else {
			Ok(())
		}
	}

	fn quiet(&self, history: &Vec<u8>) -> Result<(), &'static str> {
		if self.broken == Some((Rule::Quiet, history)) {
			Err("Quiet")
		} else {
			Ok(())
		}
	}
}

#[test]
fn history_rules_name_their_kind_and_counts() {
	for (rule, at, kind, distinct) in [
		(Rule::Step, &[1, 2][..], ViolationKind::StepRule, 12),
		(Rule::Invariant, &[1, 2], ViolationKind::Invariant, 12),
		(Rule::Quiet, &[1, 2, 3], ViolationKind::Quiet, 85),
	] {
		let any = Any {
			ends: 3,
			broken: Some((rule, at)),
		};
		let search = || history(any.clone()).max_depth(3);
		let one = search().check().unwrap_err();
		let violation = one.violation().unwrap();
		assert_eq!((violation.kind, &violation.trace()[..]), (kind, at));
		// Once a rule breaks, the later parents each show one child to be sure they go on.
		let probed = if rule == Rule::Quiet { 0 } else { 2 };
		assert_eq!(violation.stats.unwrap().distinct, distinct + probed);
		assert_eq!(search().threads(threads(4)).check().unwrap_err(), one);
	}
}

#[test]
fn stops_a_history_search_every_256() {
	let mut calls = Vec::new();
	let any = || Any { ends: 6, broken: None };
	let report = history(any())
		.max_depth(6)
		.on_progress(|progress| {
			assert_eq!(progress.levels.len(), progress.stats.depth + 1);
			calls.push(progress.stats.depth);
			ControlFlow::Continue(())
		})
		.check()
		.unwrap();
	assert_eq!((report.stats.distinct, report.stats.quiet), (5461, 4096));
	// Before each of the seven levels, then at each multiple of 256, of which the last level's 16 all
	// settle terminal histories.
	assert_eq!(calls.len(), 7 + (5460 + 4096) / 256);
	assert_eq!(calls.iter().filter(|&&depth| depth == 6).count(), 1 + 16);

	let mut replayed = 0;
	let stopped = history(any()).on_progress(|progress| {
		replayed = progress.stats.generated;
		if replayed >= 512 {
			ControlFlow::Break(())
		} else {
			ControlFlow::Continue(())
		}
	});
	let Err(Error::Exceeded(exceeded)) = stopped.max_depth(6).check() else {
		panic!("expected to be stopped");
	};
	assert_eq!((exceeded.bound, exceeded.stats.generated), (Bound::Stopped, 512));
	assert_eq!(exceeded.levels, [1, 4, 16, 64, 256]);
	assert_eq!(exceeded.trace.len(), 4);
}

/// Stopping a search in its first call leaves the initial state alone.
#[test]
fn stops_before_the_first_state() {
	let stop = || checker(grid(3, None)).on_progress(|_| ControlFlow::Break(()));
	let exceeded = |error: Error<klaw::Trace<Grid>>| match error {
		Error::Exceeded(exceeded) => (exceeded.bound, exceeded.stats.generated, exceeded.trace.events.len()),
		_ => panic!("expected to be stopped"),
	};
	assert_eq!(exceeded(stop().check().unwrap_err()), (Bound::Stopped, 0, 0));
	let property = || [Property::recoverable("P", |_: &Grid| true)];
	assert_eq!(exceeded(stop().live(&property()).unwrap_err()), (Bound::Stopped, 0, 0));
	assert_eq!(stop().find(|_| false).unwrap_err().bound, Bound::Stopped);
	// The initial state itself breaks a rule first.
	let broken = checker(grid(3, Some((Rule::Invariant, (0, 0))))).on_progress(|_| ControlFlow::Break(()));
	assert_eq!(broken.check().unwrap_err().rule(), Some("Invariant"));
}

/// A callback may borrow what the caller keeps, as a helper's `'static` checker lets it.
#[test]
fn a_callback_borrows_a_local() {
	fn search() -> Checker<'static, Grid> {
		checker(grid(3, None))
	}
	let mut calls = 0;
	search()
		.on_progress(|_| {
			calls += 1;
			ControlFlow::Continue(())
		})
		.check()
		.unwrap();
	assert_eq!(calls, 7);
}

#[test]
#[should_panic(expected = "a search on several threads does not call `.on_progress()`")]
fn threads_refuse_a_callback() {
	let _ = checker(grid(3, None))
		.on_progress(|_| ControlFlow::Continue(()))
		.parallel();
}

#[test]
#[should_panic(expected = "a history check on several threads does not call `.on_progress()`")]
fn history_threads_refuse_a_callback() {
	let any = Any { ends: 1, broken: None };
	let _ = history(any)
		.on_progress(|_| ControlFlow::Continue(()))
		.up_to(1)
		.parallel();
}

/// The callback's own panic is not blamed on the model by searching again, which an unbounded one
/// would never finish.
#[test]
#[should_panic(expected = "out of time")]
fn a_callback_s_panic_ends_the_search() {
	#[derive(Clone, Debug, PartialEq, Eq, Hash)]
	struct Counter(u64);

	impl Machine for Counter {
		type Event = ();

		fn events(&self, out: &mut Vec<()>) {
			out.push(());
		}

		fn step(&self, (): (), cx: &mut Step<'_, Self>) -> Result<(), Disabled> {
			cx.mutate().0 += 1;
			Ok(())
		}
	}

	let _ = checker(Counter(0))
		.on_progress(|progress| {
			assert!(progress.stats.depth < 100, "out of time");
			ControlFlow::Continue(())
		})
		.check();
}
