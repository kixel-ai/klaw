//! Safety verdicts checked against every small graph, independently of klaw's search: a plain
//! breadth-first walk of each graph's edge list orders its nodes, and the verdict, broken rule,
//! shortest depth, and admitted counts follow from that order. Parallel traces may break ties differently.

use std::collections::HashMap;
use std::sync::Arc;

#[path = "../tests/common/safety.rs"]
mod safety;
use safety::*;
#[path = "../tests/common/order.rs"]
mod order;
use order::*;

use crate::tests::{SHARDS, shards, spread};
use crate::{Property, checker};

/// Two branches meet at 3, from which only 2 and 3 are reachable. At 1 a step
/// swaps copies, so a deadline can expire there, replaying a renamed event on
/// each swap. Spread the two branches over workers even on this small graph.
#[test]
fn canonical_properties_replay_shortest_violations() {
	let graph = Arc::new(Graph {
		edges: vec![(0, 1, 0), (0, 2, 0), (1, 1, 1), (1, 3, 0), (2, 3, 0), (3, 2, 0)],
		invariant: 0,
		quiet: 0,
		step: false,
		transition: false,
		goal: 0,
		flips: 1 << 2,
		idle: false,
	});
	let at = |node| move |s: &Walk| s.at == node;
	// Each row has just one shortest violating sequence of nodes after the root.
	for (property, expected) in [
		(Property::recoverable("back", at(1)), &[2][..]),
		(Property::can_reach("return", at(2), at(1)), &[2]),
		(Property::recoverable_within("near", 1, at(2)), &[1]),
		(Property::can_reach_within("hop", 1, at(1), at(2)), &[1]),
		(Property::eventually_within("join", 3, at(3)), &[1, 1, 1]),
		(Property::leads_to_within("leave", 3, at(1), at(3)), &[1, 1, 1, 1]),
		(Property::once("once", at(3), at(1)), &[2, 3]),
		(Property::historically("always", at(3), |s| s.at != 2), &[2, 3]),
		(Property::since("since", at(3), |s| s.at != 1, at(0)), &[1, 3]),
	] {
		let properties = &[property];
		let plain = || checker(Walk::new(&graph)).audit();
		let reduced = || plain().canonical(|s: &Walk| s.at);
		for result in [
			plain().with_properties(properties.iter()).properties(),
			spread(plain(), 2).with_properties(properties.iter()).properties(),
			reduced().with_properties(properties.iter()).properties(),
			spread(reduced(), 2).with_properties(properties.iter()).properties(),
		] {
			let violation = crate::tests::violation(result);
			assert_eq!(violation.rule, properties[0].name);
			assert!(!violation.is_lasso());
			let trace = violation.trace();
			walk(&graph, trace);
			let nodes: Vec<_> = graph.taken(&trace.events).iter().map(|&e| graph.edges[e].1).collect();
			assert_eq!(nodes, expected, "{}", violation.rule);
		}
	}
}

/// A label for the coverage tally.
fn kind(expected: &Expected, past: bool) -> String {
	let kind = match expected {
		Expected::Pass { .. } => "pass".to_string(),
		Expected::Broken { rule, events } if events.is_empty() => format!("{rule} at 0"),
		Expected::Broken { rule, .. } => rule.to_string(),
		Expected::Found(events) if events.is_empty() => "found at 0".to_string(),
		Expected::Found(_) => "found".to_string(),
		Expected::Unreachable => "unreachable".to_string(),
		// Always past a bound.
		Expected::Exceeded { bound, .. } => return format!("{bound:?}").split('(').next().expect("a name").to_string(),
	};
	if past { format!("{kind} past a bound") } else { kind }
}

// Tests for each shape, so that they run at once.

fn safety_verdicts_match_tiny_graphs(shard: usize) {
	safety_verdicts(Shape::Plain, shard);
}

shards!(safety_verdicts_match_tiny_graphs);

fn canonical_verdicts_match_tiny_graphs(shard: usize) {
	safety_verdicts(Shape::Mirrored, shard);
}

shards!(canonical_verdicts_match_tiny_graphs);

fn quotient_verdicts_match_tiny_graphs(shard: usize) {
	safety_verdicts(Shape::Idling, shard);
}

shards!(quotient_verdicts_match_tiny_graphs);

/// Whether a shard takes the graph at `index`. Miri samples a few from across them all, and for each shard one whose root
/// leads to two states, `0 -> 1` then `0 -> 2` with either tag each, so that a level spreads over threads.
fn takes(shard: usize, index: usize) -> bool {
	if cfg!(miri) {
		index % 100 == shard || index == [59, 60, 77, 78][shard]
	} else {
		index % SHARDS == shard
	}
}

/// Every small graph with drawn rules, goals, and bounds: `check` and `find`, on one thread and
/// on several each spreading a level over all of them, report what the graph's breadth-first
/// order says they must, however many copies of it a key merges.
fn safety_verdicts(shape: Shape, shard: usize) {
	let mut seen = HashMap::<String, usize>::new();
	// Passes that a key makes shorter, and those that count an idle step.
	let (mut merged, mut idled) = (0, 0);
	for (index, graph, turn, limits) in graphs(shape) {
		if !takes(shard, index) {
			continue;
		}
		let order = Order::new(&graph);
		let check = expect_check(&graph, &order, limits);
		let finds = GOALS.map(|goal| (goal, expect_find(&graph, &order, limits, goal)));
		let past = limits.states != Some(0) && Admitted::new(&graph, &order, limits).past.is_some();
		*seen.entry(kind(&check, past)).or_default() += 1;
		for (goal, find) in &finds {
			*seen.entry(format!("{goal:?} {}", kind(find, past))).or_default() += 1;
		}

		let at = |walk: &Walk| bit(walk.graph.goal, walk.at);
		let into = |walk: &Walk, event: &usize, _: &Walk| {
			walk.edge(*event).is_some_and(|(edge, _)| walk.graph.step_goal(edge))
		};
		let node = |walk: &Walk| walk.at;
		// The two kinds of checker share no type, so each search is written once here.
		macro_rules! compare_all {
			($checker:expr, $threaded:expr, $finds:expr) => {{
				let checker = || $checker;
				compare(&graph, &check, Got::check(checker().check()), $threaded, None);
				let covered = checker()
					.cover(NEVER[0], |_| false)
					.cover_quiet(NEVER[1], |_| false)
					.cover_step(NEVER[2], |_, _, _| false)
					.check();
				assert!(covered.is_err());
				compare(&graph, &check, Got::check(covered), $threaded, None);
				for (goal, find) in $finds {
					let got = match goal {
						Goal::State => checker().find(at),
						Goal::Quiet => checker().find_quiet(at),
						Goal::Step => checker().find_step(into),
					};
					compare(&graph, find, Got::find(got), $threaded, Some(*goal));
				}
			}};
		}
		if let Expected::Pass { stats, .. } = &check {
			// Without a key or bounds, which may leave a copy out.
			let whole = checker(Walk::new(&graph)).check().expect("a pass").stats;
			merged += usize::from(whole.distinct > stats.distinct);
			let steps = order.nodes.iter().map(|&node| graph.out(node).count()).sum();
			idled += usize::from(stats.generated > steps);
		}
		let one = || {
			let mut one = checker(Walk::new(&graph));
			one.bounds.states = limits.states;
			one.bounds.depth = limits.depth;
			one
		};
		let context = || format!("{:?} {limits:?}", graph_context(&graph));
		let run = |threads: Option<usize>| {
			let finds = match threads {
				Some(threads) if threads > 1 => &finds[turn..=turn],
				_ => &finds[..],
			};
			match (shape, threads) {
				(Shape::Plain, None) => compare_all!(one(), false, finds),
				(Shape::Plain, Some(n)) => compare_all!(spread(one(), n), true, finds),
				(Shape::Mirrored, None) => {
					compare_all!(one().canonical(node).assume_sound(), false, finds);
					compare_all!(one().canonical(node).audit(), false, finds);
				}
				(Shape::Mirrored, Some(n)) => {
					compare_all!(spread(one().canonical(node).assume_sound(), n), true, finds)
				}
				(Shape::Idling, None) => {
					compare_all!(one().quotient(node).assume_sound(), false, finds);
					compare_all!(one().quotient(node).audit(), false, finds);
				}
				(Shape::Idling, Some(n)) => {
					compare_all!(spread(one().quotient(node).assume_sound(), n), true, finds)
				}
			}
		};
		for threads in [None, Some(1), Some(3)] {
			let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run(threads)));
			if let Err(panic) = result {
				eprintln!("{threads:?} threads: {}", context());
				std::panic::resume_unwind(panic);
			}
		}
	}
	if cfg!(miri) {
		return;
	}
	for kind in [
		"pass",
		"invariant at 0",
		"quiet at 0",
		"invariant",
		"step",
		"transition",
		"quiet",
		"invariant past a bound",
		"step past a bound",
		"transition past a bound",
		"quiet past a bound",
		"States",
		"Depth",
		"State found at 0",
		"State found",
		"State unreachable",
		"State found past a bound",
		"State States",
		"State Depth",
		"Quiet found at 0",
		"Quiet found",
		"Quiet unreachable",
		"Quiet found past a bound",
		"Step found",
		"Step unreachable",
		"Step found past a bound",
		"Step States",
		"Step Depth",
	] {
		assert!(seen.get(kind).is_some_and(|&n| n >= 10 / SHARDS), "{kind}: {seen:?}");
	}
	assert_eq!(merged >= 200 / SHARDS, shape != Shape::Plain, "{merged} merged");
	assert_eq!(idled >= 200 / SHARDS, shape == Shape::Idling, "{idled} idled");
}

/// Every small graph: a passing check or liveness run with goals of every kind, on one thread
/// and several, by state and by a key, replays each goal's shortest
/// witness (in offer order on a serial search), or names every goal missed and how far the rest are.
fn coverage_matches_offer_order(shard: usize) {
	let (mut covered, mut uncovered, mut revisits) = (0, 0, 0);
	let mut threaded = [0; 4];
	for (index, (turn, graph, mirrored)) in coverage_graphs().enumerate() {
		if !takes(shard, index) {
			continue;
		}
		let order = Order::new(&graph);
		let all = order.goals(&graph);
		revisits += usize::from(all[5].1.is_some());
		for (set, names) in SETS.into_iter().enumerate() {
			let (one, copies) = (|| checker(Walk::new(&graph)), || checker(Walk::new(&mirrored)));
			let passes = || [Property::eventually("root", |s: &Walk| s.at == 0)];
			let serial = [
				(&graph, cover!(one(), names).max_depth(2).max_states(3).check()),
				(
					&mirrored,
					cover!(copies(), names)
						.canonical(|s: &Walk| s.at)
						.assume_sound()
						.check(),
				),
				(&graph, cover!(one(), names).with_properties(passes()).live()),
				(
					&mirrored,
					cover!(copies(), names)
						.quotient(|s: &Walk| s.at)
						.assume_sound()
						.with_properties(passes())
						.live(),
				),
			];
			let mut results = vec![
				(&graph, cover!(spread(one(), 1), names).check()),
				(&graph, cover!(spread(one(), 1), names).with_properties(passes()).live()),
			];
			if turn % 4 == set as u64 {
				threaded[set] += 1;
				results.push(if (turn / 4).is_multiple_of(2) {
					(&graph, cover!(spread(one(), 3), names).check())
				} else {
					let copies = spread(copies(), 3).canonical(|s: &Walk| s.at).assume_sound();
					(&mirrored, cover!(copies, names).check())
				});
				results.push((&graph, cover!(spread(one(), 3), names).with_properties(passes()).live()));
			}
			for (ordered, (graph, result)) in serial
				.into_iter()
				.map(|r| (true, r))
				.chain(results.into_iter().map(|r| (false, r)))
			{
				match order.covers(graph, names, result, ordered) {
					true => covered += 1,
					false => uncovered += 1,
				}
			}
		}
	}
	if cfg!(miri) {
		return;
	}
	let least = 1_000 / SHARDS;
	assert!(threaded.iter().all(|&n| n > least), "{threaded:?}");
	assert!(
		covered > least && uncovered > least && revisits > least,
		"{covered} {uncovered} {revisits}"
	);
}

shards!(coverage_matches_offer_order);
