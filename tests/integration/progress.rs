//! Progress callbacks, and the kind and counts of a violation, through the public API.

use std::ops::ControlFlow;
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;

use crate::history_common::{NativeModel, ReplayHistory, ReplayRules, ReplayState, native_history};

use klaw::{
	Bound, Checker, Disabled, Error, Fair, Fairness, Machine, Progress, Property, SearchPhase, Step, ViolationKind,
	checker, walk,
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

	fn step(&self, second: &bool, cx: Step<'_, Self>) -> klaw::Transition {
		let (a, b) = self.at;
		let next = if *second { (a, b + 1) } else { (a + 1, b) };
		if next.0 > self.cap || next.1 > self.cap {
			return cx.refuse();
		}
		let (state, mut commit) = cx.mutate();
		state.at = next;
		commit.require(!self.breaks(Rule::Step, next), "Step");
		commit.done()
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

fn threads(n: usize) -> usize {
	n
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

		fn step(&self, to: &u16, cx: Step<'_, Self>) -> klaw::Transition {
			cx.update(|next| next.0 = *to)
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
			assert_eq!(many.kind, kind, "{n} threads");
			assert_eq!(many.trace().events.len(), one.trace().events.len());
			assert_eq!(many.trace().replay().finish().at, at);
			let counts = many.stats.unwrap();
			assert_eq!(counts.depth, stats.depth);
			// The parallel search finishes the whole level, including all quiet checks.
			assert_eq!(
				counts.distinct,
				match at {
					(0, 0) => 1,
					(2, 1) => 10 - usize::from(matches!(rule, Rule::Step | Rule::Transition)),
					_ => 16,
				}
			);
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
			.with_properties(
				std::slice::from_ref(&property)[0].clone(),
				std::slice::from_ref(&property).iter().skip(1).cloned(),
			)
			.live()
			.unwrap_err();
		let one = one.into_violation().unwrap();
		let many = checker(grid(3, None))
			.threads(threads(3))
			.property(property.clone())
			.live()
			.unwrap_err();
		assert_eq!(many.violation().unwrap().stats.unwrap().generated, stats.generated);
		assert_eq!(many.violation().unwrap().kind, one.kind);
		assert_eq!(one.stats, Some(stats));
		one.kind
	};
	assert_eq!(live(Property::settles("P", early)), ViolationKind::Liveness);
	assert_eq!(
		live(Property::recoverable("P", early).into()),
		ViolationKind::Recoverability
	);
	assert_eq!(
		live(Property::recoverable_within("P", 2, corner).into()),
		ViolationKind::Recoverability
	);
	assert_eq!(
		live(Property::eventually_within("P", 5, corner).into()),
		ViolationKind::Deadline
	);
	assert_eq!(live(Property::once("P", corner, |_| false).into()), ViolationKind::Past);

	let checked = checker(grid(3, None))
		.property(Property::recoverable("P", early).clone())
		.properties();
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

impl ReplayHistory for Any {
	type Event = u8;
	type Observation = Vec<u8>;

	fn events(&self, history: &[u8], _: &Vec<u8>, out: &mut Vec<u8>) {
		if history.len() < self.ends {
			out.extend(0..4);
		}
	}

	fn replay(&self, history: &[u8], cx: &mut ReplayRules) -> Result<Vec<u8>, Disabled> {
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
		let search = || native_history(any.clone()).max_depth(3);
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
	let report = native_history(any())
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
	let stopped = native_history(any()).on_progress(|progress| {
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

#[test]
fn history_progress_polls_after_a_refused_last_offer() {
	struct Refused;
	impl ReplayHistory for Refused {
		type Event = u16;
		type Observation = Vec<u16>;

		fn events(&self, history: &[u16], _: &Vec<u16>, out: &mut Vec<u16>) {
			if history.is_empty() {
				out.extend(0..301);
			} else if history.len() == 1 {
				out.push(9);
			}
		}

		fn replay(&self, history: &[u16], _: &mut ReplayRules) -> Result<Vec<u16>, Disabled> {
			if history.len() == 2 {
				Err(Disabled)
			} else {
				Ok(history.to_vec())
			}
		}

		fn quiet(&self, _: &Vec<u16>) -> Result<(), &'static str> {
			Ok(())
		}
	}

	let mut polls = Vec::new();
	let report = native_history(Refused)
		.max_depth(2)
		.on_progress(|progress| {
			polls.push((
				progress.stats.depth,
				progress.stats.generated,
				progress.stats.refused,
				progress.stats.quiet,
			));
			ControlFlow::Continue(())
		})
		.check()
		.unwrap();
	assert!(
		polls.iter().filter(|(depth, ..)| *depth == 1).count() >= 2,
		"polls {polls:?}"
	);
	assert_eq!((report.stats.refused, report.stats.quiet), (301, 301));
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
	assert_eq!(
		exceeded(
			stop()
				.with_properties(property()[0].clone(), property().iter().skip(1).cloned())
				.live()
				.unwrap_err()
		),
		(Bound::Stopped, 0, 0)
	);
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
fn checker_threads_accept_a_callback_in_either_builder_order() {
	let caller = Rc::new(thread::current().id());
	for before in [true, false] {
		for kind in ["check", "find", "live", "properties"] {
			let mut phases = Vec::new();
			let poll = |p: &Progress<'_>| {
				assert_eq!(*caller, thread::current().id());
				assert_eq!(p.levels.len(), p.stats.depth + 1);
				phases.push(p.phase);
				ControlFlow::Continue(())
			};
			let search = checker(grid(3, None));
			let search = if before {
				search.on_progress(poll).parallel()
			} else {
				search.parallel().on_progress(poll)
			};
			match kind {
				"check" => assert_eq!(search.check().unwrap().stats.distinct, 16),
				"find" => assert!(search.find(|_| false).unwrap().is_none()),
				"live" => {
					let broken = Property::settles("P", |g: &Grid| g.at == (0, 0));
					assert_eq!(
						search
							.fingerprint()
							.assume_sound()
							.property(broken.clone())
							.live()
							.unwrap_err()
							.rule(),
						Some("P")
					);
					assert_eq!(phases.pop(), Some(SearchPhase::Replay));
					assert_eq!(phases.pop(), Some(SearchPhase::Analyze));
				}
				_ => {
					let holds = Property::recoverable("P", |_: &Grid| true);
					assert_eq!(search.property(holds.clone()).properties().unwrap().stats.distinct, 16);
					assert_eq!(phases.pop(), Some(SearchPhase::Analyze));
				}
			}
			assert!(!phases.is_empty() && phases.iter().all(|&phase| phase == SearchPhase::Explore));
		}
	}
}

#[test]
fn history_threads_accept_a_callback_in_either_builder_order() {
	let caller = Rc::new(thread::current().id());
	for before in [true, false] {
		for find in [true, false] {
			let mut called = false;
			let poll = |p: &Progress<'_>| {
				assert_eq!(*caller, thread::current().id());
				assert_eq!(p.phase, SearchPhase::Explore);
				called = true;
				ControlFlow::Continue(())
			};
			let any = || Any { ends: 4, broken: None };
			let search = if before {
				native_history(any()).on_progress(poll).up_to(4).parallel()
			} else {
				native_history(any()).parallel().up_to(4).on_progress(poll)
			};
			let one = native_history(any()).up_to(4);
			if find {
				let goal = |_: &NativeModel<Any>, events: &ReplayState<u8, Vec<u8>>| events == &[2, 1, 3, 2];
				assert_eq!(search.find(goal), one.find(goal));
			} else {
				assert_eq!(search.check(), one.check());
			}
			assert!(called);
		}
	}
}

#[test]
fn parallel_break_respects_the_phase_and_pending_verdict() {
	let mut phases = Vec::new();
	let broken = checker(grid(3, Some((Rule::Step, (2, 1)))))
		.threads(threads(3))
		.on_progress(|p| {
			phases.push(p.phase);
			if p.phase == SearchPhase::Replay {
				ControlFlow::Break(())
			} else {
				ControlFlow::Continue(())
			}
		})
		.check()
		.unwrap_err();
	assert_eq!(phases.last(), Some(&SearchPhase::Replay));
	assert_eq!(broken.rule(), Some("Step"));

	let search = checker(grid(3, None)).parallel().on_progress(|p| {
		if p.phase == SearchPhase::Analyze {
			ControlFlow::Break(())
		} else {
			ControlFlow::Continue(())
		}
	});
	let Err(Error::Exceeded(stop)) = search
		.property(Property::recoverable("P", |_: &Grid| false).clone())
		.properties()
	else {
		panic!("analysis should have been stopped");
	};
	assert_eq!(stop.bound, Bound::Stopped);
	assert_eq!(stop.levels, [1, 2, 3, 4, 3, 2, 1]);
	assert_eq!(stop.trace.replay().finish().at, (3, 3));

	// At depth two, the first parent's first step breaks the rule. A later stop cannot hide it.
	let search = checker(grid(3, Some((Rule::Step, (3, 0))))).threads(threads(1));
	let mut broke = false;
	let broken = search
		.on_progress(|p| {
			assert!(!broke);
			broke = p.stats.depth == 2 && p.stats.generated > 6;
			if broke {
				ControlFlow::Break(())
			} else {
				ControlFlow::Continue(())
			}
		})
		.property(Property::settles("P", |_: &Grid| true).clone())
		.live()
		.unwrap_err();
	assert!(broke);
	assert_eq!(broken.rule(), Some("Step"));
}

#[test]
fn parallel_replay_preserves_the_depth_limit() {
	for depth in [0, 1, 2] {
		let mut replays = 0;
		let result = checker(grid(3, None))
			.parallel()
			.max_depth(depth)
			.on_progress(|p| {
				if p.phase == SearchPhase::Replay {
					replays += 1;
					assert_eq!(p.stats.depth, depth);
				}
				ControlFlow::Continue(())
			})
			.check();
		let Err(Error::Exceeded(limit)) = result else {
			panic!("the grid extends beyond the depth limit")
		};
		assert_eq!(replays, 1);
		assert_eq!(limit.bound, Bound::Depth(depth));
		assert_eq!(limit.levels, (1..=depth + 1).collect::<Vec<_>>());
		let (a, b) = limit.trace.replay().finish().at;
		assert_eq!(usize::from(a + b), depth + 1);
	}
}

#[test]
fn parallel_progress_replays_a_violation_with_a_fresh_hook() {
	let mut phases = Vec::new();
	let error = checker(grid(3, Some((Rule::Invariant, (2, 0)))))
		.threads(threads(4))
		.on_progress(|progress| {
			phases.push(progress.phase);
			ControlFlow::Continue(())
		})
		.check()
		.unwrap_err();
	assert_eq!(error.rule(), Some("Invariant"));
	assert!(phases.contains(&SearchPhase::Replay));
}

#[test]
fn a_state_limit_restart_can_be_cancelled_while_rebuilding_the_prefix() {
	for find in [false, true] {
		let mut started = false;
		let mut past_root = false;
		// The initial two levels fit. Only one of three states at depth two fits.
		let search = checker(grid(3, None))
			.threads(threads(4))
			.max_states(4)
			.on_progress(|p| {
				assert_eq!(p.phase, SearchPhase::Explore);
				if p.stats.depth > 0 {
					past_root = true;
				} else if started {
					assert!(past_root);
					assert_eq!(p.levels, [1]);
					return ControlFlow::Break(());
				}
				started = true;
				ControlFlow::Continue(())
			});
		let stop = if find {
			search.find(|_| false).unwrap_err()
		} else {
			let Err(Error::Exceeded(stop)) = search.check() else {
				panic!("expected a stop")
			};
			stop
		};
		assert_eq!(stop.bound, Bound::Stopped);
		assert_eq!((stop.stats.depth, stop.stats.distinct), (0, 1));
		assert_eq!(stop.levels, [1]);
		assert!(stop.trace.events.is_empty());
	}
}

#[test]
fn parallel_progress_survives_a_goal_panic() {
	let panic = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
		checker(grid(3, None))
			.threads(threads(4))
			.on_progress(|_| ControlFlow::Continue(()))
			.cover("panic", |state| {
				assert_ne!(state.at, (1, 0), "goal panic");
				false
			})
			.check()
	}))
	.expect_err("the coverage goal should panic");
	let message = panic
		.downcast_ref::<String>()
		.expect("klaw should add the goal context to the panic")
		.as_str();
	assert!(message.contains("goal panic"), "{message}");
}

#[test]
fn parallel_checker_stops_workers_inside_a_wide_level() {
	// Count actual work, including any replay, independently of the progress counters.
	#[derive(Clone, Debug)]
	struct Fan<'a>(usize, &'a AtomicUsize);
	impl PartialEq for Fan<'_> {
		fn eq(&self, other: &Self) -> bool {
			self.0 == other.0
		}
	}
	impl Eq for Fan<'_> {}
	impl std::hash::Hash for Fan<'_> {
		fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
			std::hash::Hash::hash(&self.0, state);
		}
	}
	const WIDTH: usize = 20_000;
	impl Machine for Fan<'_> {
		type Event = usize;
		fn events(&self, out: &mut Vec<usize>) {
			if self.0 == 0 {
				out.extend(1..=WIDTH);
			} else {
				self.1.fetch_add(1, Ordering::Relaxed);
			}
		}
		fn step(&self, event: &usize, cx: Step<'_, Self>) -> klaw::Transition {
			cx.update(|next| next.0 = *event)
		}
		fn quiet(&self) -> Result<(), &'static str> {
			Ok(())
		}
	}
	let caller = Rc::new(thread::current().id());
	for n in [1, 4] {
		for kind in ["check", "find", "properties"] {
			let expanded = AtomicUsize::new(0);
			let mut broke = false;
			let search = checker(Fan(0, &expanded)).threads(threads(n)).on_progress(|p| {
				assert_eq!(*caller, thread::current().id());
				assert!(!broke);
				broke = p.stats.quiet > 0;
				if broke {
					assert_eq!(p.stats.quiet, expanded.load(Ordering::Relaxed));
					ControlFlow::Break(())
				} else {
					ControlFlow::Continue(())
				}
			});
			let stop = match kind {
				"find" => search.find(|_| false).unwrap_err(),
				_ => {
					let result = if kind == "check" {
						search.check()
					} else {
						search
							.property(Property::recoverable("P", |_: &Fan<'_>| true))
							.properties()
					};
					let Err(Error::Exceeded(stop)) = result else {
						panic!("expected a stop")
					};
					stop
				}
			};
			assert!(broke && expanded.load(Ordering::Relaxed) < WIDTH);
			assert_eq!(stop.stats.quiet, expanded.load(Ordering::Relaxed));
			assert_eq!((stop.bound, stop.stats.depth), (Bound::Stopped, 1));
			assert_eq!(stop.levels, [1, WIDTH]);
			assert_eq!(stop.trace.events.len(), 1);
			assert_ne!(stop.trace.replay().finish().0, 0);
		}
	}
}

#[test]
fn parallel_history_drains_only_the_replayed_prefix() {
	struct Count(AtomicUsize);
	impl ReplayHistory for &Count {
		type Event = u8;
		type Observation = ();
		fn events(&self, _: &[u8], _: &(), out: &mut Vec<u8>) {
			out.extend(0..4);
		}
		fn replay(&self, events: &[u8], _: &mut ReplayRules) -> Result<(), Disabled> {
			if events.len() == 6 {
				self.0.fetch_add(1, Ordering::Relaxed);
			}
			Ok(())
		}
	}
	let count = Count(AtomicUsize::new(0));
	let mut broke = false;
	let search = native_history(&count)
		.on_progress(|p| {
			assert!(!broke);
			broke = p.stats.depth == 5 && count.0.load(Ordering::Relaxed) > 0;
			if broke {
				ControlFlow::Break(())
			} else {
				ControlFlow::Continue(())
			}
		})
		.up_to(6)
		.threads(threads(4));
	let Err(Error::Exceeded(stop)) = search.check() else {
		panic!("expected a stop")
	};
	assert!(broke);
	let actual = count.0.load(Ordering::Relaxed);
	assert!(actual < 4_usize.pow(6));
	assert_eq!(stop.stats.distinct, stop.levels.iter().sum::<usize>() + actual);
	assert_eq!((stop.bound, stop.trace.len()), (Bound::Stopped, 5));
}

/// The callback's own panic is not blamed on the model by searching again, which an unbounded one
/// would never finish.
#[test]
fn a_callback_s_panic_ends_the_search() {
	#[derive(Clone, Debug, PartialEq, Eq, Hash)]
	struct Counter(u64);

	impl Machine for Counter {
		type Event = ();

		fn events(&self, out: &mut Vec<()>) {
			out.push(());
		}

		fn step(&self, _: &(), cx: Step<'_, Self>) -> klaw::Transition {
			cx.update(|next| next.0 += 1)
		}
	}

	for covered in [false, true] {
		let panic = if covered {
			std::panic::catch_unwind(|| {
				checker(Counter(0))
					.cover("start", |counter| counter.0 == 0)
					.on_progress(|progress| {
						assert!(progress.stats.depth < 100, "out of time");
						ControlFlow::Continue(())
					})
					.check()
			})
		} else {
			std::panic::catch_unwind(|| {
				checker(Counter(0))
					.on_progress(|progress| {
						assert!(progress.stats.depth < 100, "out of time");
						ControlFlow::Continue(())
					})
					.check()
			})
		};
		let panic = panic.expect_err("the callback should panic");
		assert_eq!(panic.downcast_ref::<&str>(), Some(&"out of time"));
	}
}
