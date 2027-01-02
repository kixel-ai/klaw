//! Searches on several threads against one, on random graphs that also panic.

use std::collections::HashMap;
use std::fmt::Debug;
use std::hash::{Hash, Hasher};
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::sync::Arc;

use crate::tests::{SHARDS, shards, spread, test_size};
use crate::{Checker, Error, Exceeded, Machine, Report, Step, Trace, checker};

/// A walk along a random graph, told apart by node alone.
#[derive(Clone, Debug)]
struct Maze {
	at: u32,
	/// The node it came from, which `Eq` and `Hash` skip, so it shows which step a search kept.
	from: u32,
	spec: Arc<Spec>,
}

#[derive(Debug)]
struct Spec {
	/// Where each node's events lead, or `None` for one refused.
	edges: Vec<Vec<Option<u32>>>,
	/// What breaks or panics, and at which node.
	faults: Vec<(Fault, u32)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Fault {
	Invariant,
	Transition,
	Quiet,
	/// A panic in each callback.
	InInvariant,
	InTransition,
	InQuiet,
	InEvents,
	InStep,
	InGoal,
	InKey,
}

const FAULTS: [Fault; 10] = [
	Fault::Invariant,
	Fault::Transition,
	Fault::Quiet,
	Fault::InInvariant,
	Fault::InTransition,
	Fault::InQuiet,
	Fault::InEvents,
	Fault::InStep,
	Fault::InGoal,
	Fault::InKey,
];

impl Maze {
	fn has(&self, fault: Fault) -> bool {
		self.spec.faults.contains(&(fault, self.at))
	}

	fn panics(&self, fault: Fault) {
		if self.has(fault) {
			// Without the hook, whose message each would print.
			resume_unwind(Box::new(format!("{fault:?} {}", self.at)));
		}
	}

	fn check(&self, fault: Fault) -> Result<(), &'static str> {
		match fault {
			Fault::Invariant if self.has(fault) => Err("invariant"),
			Fault::Transition if self.has(fault) => Err("transition"),
			Fault::Quiet if self.has(fault) => Err("quiet"),
			_ => Ok(()),
		}
	}
}

impl PartialEq for Maze {
	fn eq(&self, other: &Self) -> bool {
		self.at == other.at
	}
}

impl Eq for Maze {}

impl Hash for Maze {
	fn hash<H: Hasher>(&self, hasher: &mut H) {
		self.at.hash(hasher);
	}
}

impl Machine for Maze {
	type Event = usize;

	fn events(&self, out: &mut Vec<usize>) {
		self.panics(Fault::InEvents);
		out.extend(0..self.spec.edges[self.at as usize].len());
	}

	fn step(&self, event: &usize, cx: Step<'_, Self>) -> crate::Transition {
		let Some(to) = self.spec.edges[self.at as usize][*event] else {
			return cx.refuse();
		};
		if event % 2 == 1 {
			self.panics(Fault::InStep);
		}
		if to != self.at {
			let (next, commit) = cx.mutate();
			(next.from, next.at) = (self.at, to);
			return commit.done();
		}
		cx.stay().done()
	}

	fn invariant(&self) -> Result<(), &'static str> {
		self.panics(Fault::InInvariant);
		self.check(Fault::Invariant)
	}

	fn transition(&self, _: &usize, next: &Self) -> Result<(), &'static str> {
		next.panics(Fault::InTransition);
		next.check(Fault::Transition)
	}

	fn quiet(&self) -> Result<(), &'static str> {
		self.panics(Fault::InQuiet);
		self.check(Fault::Quiet)
	}
}

/// What `run` returned, or panicked with.
fn caught(run: impl FnOnce() -> String) -> String {
	match catch_unwind(AssertUnwindSafe(run)) {
		Ok(outcome) => outcome,
		Err(panic) => match panic.downcast::<String>() {
			Ok(message) => format!("panic {message}"),
			Err(panic) => format!("panic {}", panic.downcast_ref::<&str>().expect("a message")),
		},
	}
}

/// Replay every step and check the chosen concrete representative, even across merges.
fn steps(trace: &Trace<Maze>) -> usize {
	let mut at = 0;
	for step in trace.replay().steps() {
		let to = trace.init.spec.edges[at as usize][step.event].unwrap();
		assert_eq!(step.state.at, to);
		if to != at {
			assert_eq!(step.state.from, at);
		}
		at = to;
	}
	trace.events.len()
}

fn exceeded(exceeded: &Exceeded<Trace<Maze>>) -> String {
	format!(
		"{:?} {:?} {:?} {:?}",
		exceeded.bound,
		crate::Stats {
			queue: 0,
			..exceeded.stats
		},
		exceeded.levels,
		steps(&exceeded.trace)
	)
}

fn found(result: Result<Option<Trace<Maze>>, Box<Exceeded<Trace<Maze>>>>) -> String {
	match result {
		Ok(Some(trace)) => format!("found {:?}", steps(&trace)),
		Ok(None) => "none".to_string(),
		Err(bound) => exceeded(&bound),
	}
}

/// A verdict, leaving out a passing search's queue, and each witness.
fn checked(result: Result<Report<Trace<Maze>>, Error<Trace<Maze>>>) -> String {
	match result {
		Ok(report) => {
			let stats = crate::Stats {
				queue: 0,
				..report.stats
			};
			let witnesses = report.witnesses().iter().map(|witness| steps(&witness.path));
			format!("pass {stats:?} {:?}", witnesses.collect::<Vec<_>>())
		}
		Err(Error::Violation(violation)) => {
			let at = violation.trace().replay().finish();
			let rule = match violation.rule.as_ref() {
				"invariant" => Fault::Invariant,
				"transition" => Fault::Transition,
				"quiet" => Fault::Quiet,
				_ => unreachable!(),
			};
			assert!(at.has(rule));
			format!("broken {}", steps(violation.trace()))
		}
		Err(Error::Exceeded(bound)) => exceeded(&bound),
		Err(Error::Uncovered(uncovered)) => format!("uncovered {:?} {:?}", uncovered.missing, uncovered.reached),
		Err(Error::Vacuous(_)) => unreachable!("no properties"),
	}
}

/// Every search of a checker, which the one-thread and threaded kinds share no trait for.
macro_rules! searches {
	($checker:expr, $goal:expr) => {{
		let goal = $goal;
		let at = move |maze: &Maze| {
			maze.panics(Fault::InGoal);
			maze.at == goal
		};
		let into = move |_: &Maze, event: &usize, after: &Maze| {
			after.panics(Fault::InGoal);
			after.at == goal && event % 2 == 1
		};
		[
			caught(|| checked($checker.check())),
			caught(|| {
				checked(
					$checker
						.cover("at", at)
						.cover_step("into", into)
						.cover_step("any", |_, _, _| true)
						.check(),
				)
			}),
			caught(|| checked($checker.cover("at", at).cover_quiet("quiet", |_| true).check())),
			caught(|| found($checker.find(at))),
			caught(|| found($checker.find_step(|before, _, after| before.at == goal && after.at != 0))),
			caught(|| found($checker.find_quiet(|_| true))),
			caught(|| found($checker.find_step(into))),
		]
	}};
}

fn random(mut seed: u64) -> impl FnMut(u64) -> u64 {
	move |bound| {
		seed ^= seed << 13;
		seed ^= seed >> 7;
		seed ^= seed << 17;
		(seed >> 11) % bound
	}
}

fn maze(next: &mut impl FnMut(u64) -> u64, nodes: u64, degree: u64, faults: u64) -> Maze {
	let edges = (0..nodes)
		.map(|_| {
			(0..next(degree + 1))
				.map(|_| (next(5) > 0).then(|| next(nodes) as u32))
				.collect()
		})
		.collect();
	let faults = (0..faults)
		.map(|_| (FAULTS[next(FAULTS.len() as u64) as usize], next(nodes) as u32))
		.collect();
	Maze {
		at: 0,
		from: 0,
		spec: Arc::new(Spec { edges, faults }),
	}
}

/// Random graphs that break rules and panic, several at once and often in one level, under
/// random bounds: on 1 to 8 threads every search ends as on one, by the same verdict, bound,
/// counts, shortest paths, or panic.
fn every_end_is_one_threads(shard: usize) {
	// Keep the complete group through round 895, where a goal panic competes with a violation (#304).
	let rounds = test_size(1_500, 896, 4);
	let mut seen = HashMap::<String, usize>::new();
	let mut next = random(0x9e37_79b9_7f4a_7c15);
	for round in 0..rounds {
		let nodes = 1 + next(40);
		let faults = next(6);
		let init = maze(&mut next, nodes, 5, faults);
		let states = (next(3) == 0).then(|| next(nodes + 1) as usize);
		let depth = (next(3) == 0).then(|| next(6) as usize);
		let goal = next(nodes) as u32;
		let canonical = next(2) != 0;
		// Assign whole groups of eight so every shard covers all thread counts.
		if round / 8 % SHARDS != shard {
			continue;
		}
		let one = || -> Checker<'_, Maze> {
			let mut one = checker(init.clone());
			(one.bounds.states, one.bounds.depth) = (states, depth);
			one
		};
		let key = |maze: &Maze| {
			maze.panics(Fault::InKey);
			maze.at
		};
		let threads = 1 + round % 8;
		let expected = if canonical {
			searches!(one().canonical(key).assume_sound(), goal)
		} else {
			searches!(one(), goal)
		};
		for end in &expected {
			let kind: Vec<_> = end.split([' ', '(']).take(3).collect();
			let kind = if kind[0] == "panic" {
				kind.join(" ")
			} else {
				kind[0].to_string()
			};
			*seen.entry(kind).or_default() += 1;
		}
		let got = if canonical {
			searches!(spread(one().canonical(key).assume_sound(), threads), goal)
		} else {
			searches!(spread(one(), threads), goal)
		};
		assert_eq!(
			got, expected,
			"{threads} threads, goal {goal}, {states:?} {depth:?}, {:?}",
			init.spec
		);
	}
	if cfg!(miri) {
		return;
	}
	for kind in [
		"pass",
		"uncovered",
		"broken",
		"States",
		"Depth",
		"found",
		"none",
		"panic klaw: `invariant`",
		"panic klaw: `transition`",
		"panic klaw: `quiet`",
		"panic klaw: `events`",
		"panic klaw: `step`",
		"panic klaw: a",
		"panic klaw: the",
	] {
		// The rare quiet outcome has only about 12 hits overall, so a deterministic shard can have
		// three occurrences after scaling the original tally by SHARDS.
		assert!(
			seen.get(kind).is_some_and(|&n| n >= 20 / SHARDS - 2),
			"{kind}: {seen:?}"
		);
	}
}

shards!(every_end_is_one_threads);

/// One thread asks a goal nothing once it holds, so it passes though the goal would panic on a
/// later state of the level, whichever of the two several threads ask first.
#[test]
fn a_goal_reached_first_hides_its_later_panic() {
	let fan = |faults| Maze {
		at: 0,
		from: 0,
		spec: Arc::new(Spec {
			edges: [vec![(1..64).map(Some).collect::<Vec<_>>()], vec![vec![None]; 63]].concat(),
			faults,
		}),
	};
	let two = |maze: &Maze| {
		maze.panics(Fault::InGoal);
		maze.at == 2
	};
	for round in 0..if cfg!(miri) { 7 } else { 200 } {
		let threads = 2 + round % 7;
		let late = spread(checker(fan(vec![(Fault::InGoal, 3), (Fault::InGoal, 63)])), threads);
		let report = late.cover("two", two).check().unwrap();
		assert_eq!(
			(report.stats.distinct, report.witness("two").unwrap().events.len()),
			(64, 1)
		);
		let early = spread(checker(fan(vec![(Fault::InGoal, 1)])), threads);
		assert_eq!(
			caught(|| checked(early.cover("two", two).check())),
			"panic klaw: goal \"two\" panicked after events [0]: InGoal 1"
		);
	}
}

/// Levels wide enough to fill bins and share out new states, stopped partway by a bound, a goal,
/// or a rule: a shard for each rule, with a bound on the states where `bounded`.
fn wide_levels(shard: usize, bounded: bool) {
	let mut next = random(0x6a09_e667_f3bc_c908);
	let cases: &[(u64, u64)] = if cfg!(miri) {
		&[(80, 6)]
	} else {
		&[(3_000, 6), (20_000, 12)]
	};
	// Miri interprets every worker on one host thread. Keep a full four-way turn:
	// the root below offers six distinct successors, and spread sets the threshold to one.
	let workers: &[usize] = if cfg!(miri) { &[1, 2, 4] } else { &[1, 2, 7, 8] };
	for &(nodes, degree) in cases {
		let mut init = maze(&mut next, nodes, degree, 0);
		// The first edges keep most of the graph in reach.
		let spec = Arc::get_mut(&mut init.spec).unwrap();
		spec.edges[0] = (1..=degree).map(|to| Some(to as u32)).collect();
		let goal = next(nodes) as u32;
		let stops: [_; SHARDS] = [
			None,
			Some(Fault::Invariant),
			Some(Fault::Quiet),
			Some(Fault::InInvariant),
		];
		for (index, fault) in stops.into_iter().enumerate() {
			let faults = fault.into_iter().flat_map(|fault| (0..3).map(move |_| fault));
			let faults = faults
				.map(|fault| (fault, nodes as u32 / 2 + next(nodes / 2) as u32))
				.collect();
			// Drawn for every shard, so each graph is the same in all of them.
			if index != shard {
				continue;
			}
			Arc::get_mut(&mut init.spec).unwrap().faults = faults;
			let states = bounded.then_some(nodes as usize / 3);
			let one = || -> Checker<'_, Maze> {
				let mut one = checker(init.clone());
				one.bounds.states = states;
				one
			};
			let expected = searches!(one(), goal);
			for &threads in workers {
				let got = searches!(spread(one(), threads), goal);
				assert!(
					got == expected,
					"{nodes} nodes, {threads} threads, {fault:?}, {states:?}"
				);
			}
		}
	}
}

fn wide_levels_keep_shortest_paths(shard: usize) {
	wide_levels(shard, false);
}

shards!(wide_levels_keep_shortest_paths);

fn wide_levels_keep_the_bounded_prefix(shard: usize) {
	wide_levels(shard, true);
}

shards!(wide_levels_keep_the_bounded_prefix);

/// Bounded searches agree on which states were admitted and how many steps they took.
#[test]
fn bounded_counts_match() {
	fn same(result: Result<Option<Trace<impl Machine>>, Box<Exceeded<Trace<impl Machine>>>>) -> impl Debug + PartialEq {
		let Err(exceeded) = result else {
			panic!("within the bound");
		};
		(
			crate::Stats {
				queue: 0,
				..exceeded.stats
			},
			exceeded.levels,
		)
	}
	let mut next = random(7);
	let init = maze(&mut next, 500, 8, 0);
	for states in [1, 2, 50, 300] {
		let expected = same(checker(init.clone()).max_states(states).find(|_| false));
		for threads in [1, 2, 8] {
			let many = spread(checker(init.clone()).max_states(states), threads);
			assert_eq!(same(many.find(|_| false)), expected);
		}
	}
}

/// The second event panics. The first one has already broken a rule, so the
/// panic must not replace the verdict, even when a bin delays the invariant.
#[test]
fn a_violation_ends_the_states_events() {
	for fault in [Fault::Transition, Fault::Invariant] {
		let init = Maze {
			at: 0,
			from: 0,
			spec: Arc::new(Spec {
				edges: vec![vec![Some(1), Some(2)], vec![Some(3), Some(2)], vec![], vec![]],
				faults: vec![(fault, 3), (Fault::InStep, 1)],
			}),
		};
		let one = crate::tests::violation(checker(init.clone()).check());
		assert_eq!(one.trace().events, [0, 0]);
		assert_eq!(one.stats.unwrap().generated, 3);
		for threads in [1, 2] {
			let many = crate::tests::violation(spread(checker(init.clone()), threads).check());
			assert_eq!(many.kind, one.kind);
			assert_eq!(many.trace().events, one.trace().events);
			assert_eq!(steps(many.trace()), 2);
		}
	}
}

/// The bare pass takes the last two states of the frontier first and halts
/// on 4's violation. The linked pass must also account for the first two.
fn interrupted(panic: bool) -> Maze {
	let mut faults = vec![(Fault::Transition, 5)];
	if panic {
		faults.push((Fault::InEvents, 1));
	}
	Maze {
		at: 0,
		from: 0,
		spec: Arc::new(Spec {
			edges: vec![
				vec![Some(1), Some(2), Some(3), Some(4)],
				vec![],
				vec![],
				vec![],
				vec![Some(5)],
				vec![],
			],
			faults,
		}),
	}
}

#[test]
fn replay_reports_the_confirmed_verdict() {
	for threads in [1, 2] {
		let mut replays = Vec::new();
		let search = spread(checker(interrupted(false)), threads).on_progress(|p| {
			if p.phase == crate::SearchPhase::Replay {
				replays.push((p.stats, p.levels.to_vec()));
			}
			std::ops::ControlFlow::Continue(())
		});
		let violation = crate::tests::violation(search.check());
		assert_eq!(violation.trace().events, [3, 0]);
		assert_eq!(replays, [(violation.stats.unwrap(), vec![1, 4])]);
	}
}

#[test]
fn no_replay_before_an_earlier_panic() {
	for threads in [1, 2] {
		let mut phases = Vec::new();
		let search = spread(checker(interrupted(true)), threads).on_progress(|p| {
			phases.push(p.phase);
			std::ops::ControlFlow::Continue(())
		});
		assert_eq!(
			caught(|| checked(search.check())),
			"panic klaw: `events` panicked after events [0]: InEvents 1"
		);
		assert_eq!(phases, [crate::SearchPhase::Explore; 2]);
	}
}
