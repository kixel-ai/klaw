//! Deadlines against every path, and against a step counter kept beside the state.

use crate::liveness_common as common;
use crate::shards as sharding;
use crate::support;

use common::deadline::{Deadline, agrees};
use common::recover::steps;
use common::{N, Spec, W, Walk, WalkStep, has, moves, random, walk};
use klaw::{Checker, Error, Machine, Property, Step, checker};
use sharding::{SHARDS, shards};
use support::violation;

/// Every path of at most `most` steps, shortest first.
fn paths(spec: &Spec, most: usize) -> Vec<Vec<u8>> {
	let mut paths = vec![vec![0]];
	let mut done = 0;
	while done < paths.len() && paths[done].len() <= most {
		let path = paths[done].clone();
		let last = path[path.len() - 1];
		paths.extend(
			moves(spec)
				.filter(|step| step.0 == last)
				.map(|step| [&path[..], &[step.1]].concat()),
		);
		done += 1;
	}
	paths
}

/// Every graph of up to three nodes, stutters included, with every `from`, target and bound.
fn matches_every_path_on_every_small_graph(shard: usize) {
	let (mut missed, mut cases) = (0, 0);
	for nodes in 1..=3u8 {
		let sets = 1u64 << nodes;
		for edges in 0..1u64 << (nodes * nodes) {
			// An even share of the 512 graphs of three nodes, with every smaller graph in the first.
			if edges as usize / (512 / SHARDS) != shard {
				continue;
			}
			let steps: Vec<WalkStep> = (0..nodes * nodes)
				.filter(|&e| has(edges, e))
				.map(|e| (e / nodes, e % nodes, N.into()))
				.collect();
			let init = walk(nodes, &steps);
			// A stutter changes no path, so paths are listed only of graphs without.
			let plain = steps.iter().all(|(from, to, _)| from != to);
			// As far as a shortest path to a start goes, then the longest deadline.
			let paths = plain.then(|| paths(&init.spec, usize::from(nodes) - 1 + 5));
			for from in (0..sets).map(Some).chain([None]) {
				for (target, steps) in (0..sets).flat_map(|target| (0..=5).map(move |steps| (target, steps))) {
					let deadline = Deadline { from, target, steps };
					let expected = deadline.counted(&init.spec);
					if let Some(paths) = &paths {
						let first = paths.iter().find(|path| deadline.missed(&init.spec, path));
						assert_eq!(
							first.map(|path| path.len() - 1),
							expected,
							"{deadline:?} on {:?}",
							init.spec.steps
						);
					}
					let result = checker(init.clone()).property(deadline.property().clone()).properties();
					agrees(&init, deadline, expected, result);
					missed += usize::from(expected.is_some());
					cases += 1;
				}
			}
		}
	}
	assert!((cases / 4..cases * 3 / 4).contains(&missed), "{missed} of {cases}");
}

shards!(matches_every_path_on_every_small_graph);

/// Larger graphs, each way to match states, audited or not, with and without fairness.
#[test]
fn every_mode_matches_a_step_counter() {
	let mut next = random(0x510e_527f_ade6_82d1);
	let (mut deep, mut met) = (0, 0);
	for _ in 0..4_000 {
		let nodes = 4 + next(5) as u8;
		let init = walk(nodes, &steps(&mut next, nodes, 20));
		let deadline = Deadline::random(&mut next, nodes);
		let expected = deadline.counted(&init.spec);
		deep += usize::from(expected.is_some_and(|length| length >= 3));
		met += usize::from(expected.is_none());
		for (plain, live) in common::every_mode(&init, deadline.property(), deadline.property().into()) {
			agrees(&init, deadline, expected, plain);
			agrees(&init, deadline, expected, live);
		}
	}
	assert!(deep >= 300, "{deep} deep");
	assert!(met >= 300, "{met} met");
}

/// Two copies of each node of a random graph, stepping alike, matched as one: the quotient's
/// verdict and trace length are the whole graph's, where a step between copies counts.
#[test]
fn a_quotient_matches_the_whole_graph() {
	let mut next = random(0x9b05_688c_2b3e_6c1f);
	let (mut missed, mut inner) = (0, 0);
	for _ in 0..3_000 {
		let nodes = 2 + next(3) as u8;
		let mut lifted = Vec::new();
		let mut within = false;
		for (u, v, class) in steps(&mut next, nodes, 9) {
			let shift = next(2) as u8;
			within |= u == v && shift == 1;
			lifted.extend((0..2).map(|i| (2 * u + i, 2 * v + (i + shift) % 2, class)));
		}
		let small = Deadline::random(&mut next, nodes);
		let spread = |set| {
			(0..2 * nodes)
				.filter(|s| has(set, s / 2))
				.fold(0, |all, s| all | 1 << s)
		};
		let deadline = Deadline {
			from: small.from.map(spread),
			target: spread(small.target),
			..small
		};
		let init = walk(2 * nodes, &lifted);
		let expected = deadline.counted(&init.spec);
		missed += usize::from(expected.is_some());
		inner += usize::from(expected.is_some() && within);
		for fingerprint in [false, true] {
			let checker = checker(init.clone()).quotient(|w: &Walk| w.at / 2).audit();
			let checker = if fingerprint { checker.fingerprint() } else { checker };
			agrees(
				&init,
				deadline,
				expected,
				checker.property(deadline.property().clone()).properties(),
			);
		}
	}
	assert!(missed > 500, "{missed} missed");
	assert!(inner > 100, "{inner} with a step within a key");
}

/// Climbs to `top` by ones or twos, then turns back to 0 if it `loops`.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Climb {
	at: u32,
	top: u32,
	loops: bool,
}

impl Machine for Climb {
	type Event = u32;

	fn events(&self, out: &mut Vec<u32>) {
		out.extend([2, 1]);
	}

	fn step(&self, by: &u32, cx: Step<'_, Self>) -> klaw::Transition {
		let at = match self.at + by {
			at if at <= self.top => at,
			_ if self.loops && self.at == self.top => 0,
			_ => return cx.refuse(),
		};
		cx.update(|next| next.at = at)
	}

	fn quiet(&self) -> Result<(), &'static str> {
		Ok(())
	}
}

fn climb(top: u32, loops: bool) -> Checker<'static, Climb> {
	checker(Climb { at: 0, top, loops })
}

fn reaches(at: u32, steps: usize) -> [Property<'static, Climb, klaw::Graph>; 1] {
	[Property::eventually_within("Reaches", steps, move |c: &Climb| {
		c.at == at
	})]
}

/// Exponentially many paths, and deadlines no count of steps could reach, take one pass.
#[test]
fn a_far_deadline_costs_no_more() {
	const TOP: u32 = 20_000;
	for steps in [TOP as usize, 1 << 40, usize::MAX] {
		climb(TOP, false)
			.with_properties(
				reaches(TOP, steps)[0].clone(),
				reaches(TOP, steps).iter().skip(1).cloned(),
			)
			.properties()
			.unwrap();
	}
	let late = violation(
		climb(TOP, false)
			.with_properties(
				reaches(TOP, TOP as usize - 1)[0].clone(),
				reaches(TOP, TOP as usize - 1).iter().skip(1).cloned(),
			)
			.properties(),
	);
	assert_eq!(late.trace().events.len(), TOP as usize - 1);
	assert_eq!(late.replay().finish().at, TOP - 1);

	// Stuck on the top, by the shortest way there, long before the deadline.
	let stuck = violation(
		climb(TOP, false)
			.with_properties(
				reaches(TOP + 1, usize::MAX)[0].clone(),
				reaches(TOP + 1, usize::MAX).iter().skip(1).cloned(),
			)
			.properties(),
	);
	assert_eq!(stuck.trace().events.len(), TOP as usize / 2);
	assert_eq!(stuck.replay().finish().at, TOP);

	// Around a cycle until the deadline passes.
	let around = violation(
		climb(3, true)
			.with_properties(reaches(4, 1_000)[0].clone(), reaches(4, 1_000).iter().skip(1).cloned())
			.properties(),
	);
	assert_eq!(around.trace().events.len(), 1_000);
}

#[test]
fn rules_bounds_and_coverage_come_first() {
	let report = climb(5, false)
		.cover("three", |c| c.at == 3)
		.with_properties(reaches(5, 5)[0].clone(), reaches(5, 5).iter().skip(1).cloned())
		.properties()
		.unwrap();
	assert_eq!(report.witness("three").unwrap().events.len(), 2);
	// Whether a path meets a deadline is unknown while states are left out.
	let bounded = climb(5, false)
		.max_states(3)
		.with_properties(reaches(5, 1)[0].clone(), reaches(5, 1).iter().skip(1).cloned())
		.properties();
	assert!(matches!(bounded, Err(Error::Exceeded(_))));
	let missing = || climb(5, false).cover("six", |c| c.at == 6);
	assert_eq!(
		missing()
			.with_properties(reaches(5, 1)[0].clone(), reaches(5, 1).iter().skip(1).cloned())
			.properties()
			.unwrap_err()
			.rule(),
		Some("Reaches")
	);
	assert!(matches!(
		missing()
			.with_properties(reaches(5, 5)[0].clone(), reaches(5, 5).iter().skip(1).cloned())
			.properties(),
		Err(Error::Uncovered(_))
	));
}

/// A deadline bounds only the steps taken, so stopping forever breaks the fair property alone.
#[test]
fn pairs_with_the_fair_property() {
	let pair = |steps| {
		[
			Property::leads_to_within("Soon", steps, |w: &Walk| w.at == 0, |w: &Walk| w.at == 2).into(),
			Property::leads_to("Ever", |w: &Walk| w.at == 0, |w: &Walk| w.at == 2),
		]
	};
	let line = |class| walk(3, &[(0, 1, class), (1, 1, W), (1, 2, class)]);
	checker(line(W))
		.with_properties(pair(2)[0].clone(), pair(2).iter().skip(1).cloned())
		.live()
		.unwrap();
	assert_eq!(
		checker(line(W))
			.with_properties(pair(1)[0].clone(), pair(1).iter().skip(1).cloned())
			.live()
			.unwrap_err()
			.rule(),
		Some("Soon")
	);
	let stops = violation(
		checker(line(N))
			.with_properties(pair(2)[0].clone(), pair(2).iter().skip(1).cloned())
			.live(),
	);
	assert_eq!(stops.rule, "Ever");
	assert!(stops.is_lasso());
}
