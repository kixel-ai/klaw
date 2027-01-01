//! Every rule a step or state can break, goals, and bounds, over random branching graphs, whose
//! breadth-first order says what each search must report.

use std::sync::Arc;

use klaw::checker;

use super::order::{Admitted, Expected, GOALS, Goal, Got, Order, compare, expect_check, expect_find, graph_context};
use super::safety::{BAD, Graph, Limits, NEVER, SETS, Walk, bit, cover};
use super::{Draw, fuzz, seed_count};

fn graph(next: &mut Draw) -> (Graph, Limits) {
	let nodes = 2 + next(6);
	let edges: Vec<_> = (0..1 + next(12))
		.map(|_| {
			// Most edges lead from a node an earlier one may have reached.
			let from = next(nodes).min(next(nodes));
			(from as u8, next(nodes) as u8, u8::from(next(4) == 0) * BAD)
		})
		.collect();
	let mut mask = |one_in: u64| {
		(0..nodes)
			.filter(|_| next(one_in) == 0)
			.fold(0, |mask, node| mask | 1 << node)
	};
	let (invariant, quiet, goal) = (mask(12), mask(3), mask(5));
	let graph = Graph {
		invariant: if next(2) == 0 { invariant } else { 0 },
		quiet,
		goal,
		step: next(4) == 0,
		transition: next(4) == 0,
		flips: next(1 << edges.len()) as u32,
		idle: false,
		edges,
	};
	let limits = Limits {
		states: (next(4) == 0).then(|| next(nodes + 1) as usize),
		depth: (next(4) == 0).then(|| next(4) as usize),
	};
	(graph, limits)
}

/// The same bounds on any checker.
macro_rules! within {
	($checker:expr, $limits:expr) => {{
		let mut checker = $checker;
		if let Some(states) = $limits.states {
			checker = checker.max_states(states);
		}
		if let Some(depth) = $limits.depth {
			checker = checker.max_depth(depth);
		}
		checker
	}};
}

#[test]
#[ignore = "run the configurable batch with just fuzz-smoke"]
fn rules_fuzz_smoke() {
	let tally = fuzz(seed_count(), |next, tally| {
		let (graph, limits) = graph(next);
		// Two copies of each node, which a key matches, and one of each, which needs none.
		let mirrored = Arc::new(graph);
		let plain = Arc::new(Graph {
			flips: 0,
			edges: mirrored.edges.clone(),
			..*mirrored
		});
		let order = Order::new(&plain);
		let check = expect_check(&plain, &order, limits);
		let finds = GOALS.map(|goal| (goal, expect_find(&plain, &order, limits, goal)));
		let names = SETS[next(SETS.len() as u64) as usize];
		let context = || format!("{} {limits:?}", graph_context(&mirrored));
		let label = match &check {
			Expected::Broken { rule, .. } => rule.to_string(),
			Expected::Pass { .. } => "pass".into(),
			Expected::Exceeded { bound, .. } => format!("{bound:?}").split('(').next().expect("a name").into(),
			other => unreachable!("{other:?}"),
		};
		if !matches!(check, Expected::Exceeded { .. })
			&& limits.states != Some(0)
			&& Admitted::new(&plain, &order, limits).past.is_some()
		{
			tally.count("past a bound");
		}
		tally.count(label);
		for (goal, find) in &finds {
			let found = if matches!(find, Expected::Found(_)) {
				"found"
			} else {
				"missed"
			};
			tally.count(format!("{goal:?} {found}"));
		}

		let at = |walk: &Walk| bit(walk.graph.goal, walk.at);
		let into = |walk: &Walk, event: &usize, _: &Walk| {
			walk.edge(*event).is_some_and(|(edge, _)| walk.graph.step_goal(edge))
		};
		let node = |walk: &Walk| walk.at;
		// The kinds of checker share no type, so each search is written once here.
		macro_rules! agrees {
			($graph:expr, $threaded:expr, $checker:expr) => {{
				let (graph, checker) = ($graph, || within!($checker, limits));
				compare(graph, &check, Got::check(checker().check()), $threaded, None);
				if matches!(check, Expected::Pass { .. }) {
					let covered = order.covers(graph, names, cover!(checker(), names).check(), !$threaded);
					tally.count(format!("covered {covered}"));
				} else {
					// A broken rule or a bound comes before a goal missed.
					let result = checker().cover(NEVER[0], |_| false).check();
					compare(graph, &check, Got::check(result), $threaded, None);
				}
				for (goal, find) in &finds {
					let got = match goal {
						Goal::State => checker().find(at),
						Goal::Quiet => checker().find_quiet(at),
						Goal::Step => checker().find_step(into),
					};
					compare(graph, find, Got::find(got), $threaded, Some(*goal));
				}
			}};
		}
		let run = std::panic::AssertUnwindSafe(|| {
			agrees!(&plain, false, checker(Walk::new(&plain)));
			agrees!(&plain, false, checker(Walk::new(&plain)).fingerprint().audit());
			agrees!(&plain, true, checker(Walk::new(&plain)).threads(2));
			agrees!(&mirrored, false, checker(Walk::new(&mirrored)).canonical(node).audit());
			agrees!(
				&mirrored,
				true,
				checker(Walk::new(&mirrored))
					.canonical(node)
					.fingerprint()
					.assume_sound()
					.threads(2)
			);
		});
		if let Err(panic) = std::panic::catch_unwind(run) {
			eprintln!("{}", context());
			std::panic::resume_unwind(panic);
		}
	});
	tally.covers(
		20,
		&[
			"pass",
			"invariant",
			"step",
			"transition",
			"quiet",
			"States",
			"Depth",
			"past a bound",
			"State found",
			"State missed",
			"Quiet found",
			"Quiet missed",
			"Step found",
			"Step missed",
			"covered true",
			"covered false",
		],
	);
}
