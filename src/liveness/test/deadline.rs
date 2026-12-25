//! Deadlines against every path, and against a step counter kept beside the state.

use std::collections::HashSet;

use super::*;
use crate::tests::{SHARDS, shards};
use crate::{Graph, Report};

/// Every path reaches `target`, a node set, in at most `steps` steps from a node in `from`, or
/// from the first node alone.
#[derive(Clone, Copy, Debug)]
pub(super) struct Deadline {
	pub(super) from: Option<u64>,
	pub(super) target: u64,
	pub(super) steps: usize,
}

impl Deadline {
	fn property<F>(self) -> Property<'static, Walk, F> {
		self.named("deadline")
	}

	pub(super) fn named<F>(self, name: &'static str) -> Property<'static, Walk, F> {
		let Self { from, target, steps } = self;
		let target = move |w: &Walk| has(target, w.at);
		match from {
			None => Property::eventually_within(name, steps, target),
			Some(from) => Property::leads_to_within(name, steps, move |w: &Walk| has(from, w.at), target),
		}
	}

	pub(super) fn random(next: &mut impl FnMut(u64) -> u64, nodes: u8) -> Self {
		Self {
			from: next(3).checked_sub(1).map(|_| next(1 << nodes)),
			target: next(1 << nodes),
			steps: next(9) as usize,
		}
	}

	/// Whether the path visiting `path` misses it: from some start on, no target, and either
	/// enough steps or no way on.
	fn missed(self, spec: &Spec, path: &[u8]) -> bool {
		let last = *path.last().expect("a node");
		let stuck = moves(spec).all(|&(from, _, _)| from != last);
		(0..path.len()).any(|i| {
			self.from.map_or(i == 0, |from| has(from, path[i]))
				&& path[i..].iter().all(|&s| !has(self.target, s))
				&& (stuck || path.len() - 1 - i >= self.steps)
		})
	}

	/// The length of a shortest path that misses it, searching nodes paired with how many steps
	/// the longest-waiting start has waited.
	pub(super) fn counted(self, spec: &Spec) -> Option<usize> {
		let enter = |node: u8, waited: Option<usize>, first: bool| {
			let starts = self.from.map_or(first, |from| has(from, node));
			let waited = waited.map(|n| n + 1).or(starts.then_some(0));
			(node, waited.filter(|_| !has(self.target, node)))
		};
		let mut level = vec![enter(0, None, true)];
		let mut seen: HashSet<_> = level.iter().copied().collect();
		for depth in 0.. {
			if level.is_empty() {
				break;
			}
			let mut after = Vec::new();
			for (node, waited) in level {
				let mut out = moves(spec).filter(|step| step.0 == node).peekable();
				if waited.is_some_and(|n| n >= self.steps || out.peek().is_none()) {
					return Some(depth);
				}
				for &(_, to, _) in out {
					let entered = enter(to, waited, false);
					if seen.insert(entered) {
						after.push(entered);
					}
				}
			}
			level = after;
		}
		None
	}
}

/// Check that `result` misses `deadline` with a replayable trace of `expected` steps, or passes
/// if none.
pub(super) fn agrees(
	init: &Walk,
	deadline: Deadline,
	expected: Option<usize>,
	result: Result<Report<'_, Walk>, Error<Trace<Walk>>>,
) {
	let context = || format!("{deadline:?} on {:?}", init.spec.steps);
	assert_eq!(result.is_err(), expected.is_some(), "{}", context());
	if expected.is_none() {
		return;
	}
	let violation = violation(result);
	assert!(matches!(violation.path, Counterexample::Trace(_)));
	let mut path = vec![0];
	for &event in &violation.trace().events {
		let (from, to, _) = init.spec.steps[event];
		assert_eq!(Some(&from), path.last(), "{}", context());
		assert_ne!(from, to, "a stutter: {}", context());
		path.push(to);
	}
	assert!(deadline.missed(&init.spec, &path), "{path:?}: {}", context());
	assert_eq!(Some(path.len() - 1), expected, "{}", context());
}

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
					let result = checker(init.clone()).properties(&[deadline.property()]);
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

fn steps(next: &mut impl FnMut(u64) -> u64, nodes: u8, most: u64) -> Vec<WalkStep> {
	(0..next(most))
		.map(|_| {
			let class = [N, W, Promise::Strong(1)][next(3) as usize];
			(next(u64::from(nodes)) as u8, next(u64::from(nodes)) as u8, class.into())
		})
		.collect()
}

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
		for run in [
			|c: Checker<'static, Walk>| c,
			|c: Checker<'static, Walk>| c.fingerprint(),
			|c: Checker<'static, Walk>| c.audit(),
			|c: Checker<'static, Walk>| c.fingerprint().audit(),
		] {
			let plain = run(checker(init.clone())).properties(&[deadline.property()]);
			agrees(&init, deadline, expected, plain);
			let live = run(checker(init.clone())).live(&[deadline.property()]);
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
			let mut checker = checker(init.clone()).quotient(|w: &Walk| w.at / 2).audit();
			checker.fingerprint = fingerprint;
			agrees(&init, deadline, expected, checker.properties(&[deadline.property()]));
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

	fn step(&self, by: u32, cx: &mut Step<'_, Self>) -> Result<(), Disabled> {
		let at = match self.at + by {
			at if at <= self.top => at,
			_ if self.loops && self.at == self.top => 0,
			_ => return Err(Disabled),
		};
		cx.mutate().at = at;
		Ok(())
	}

	fn quiet(&self) -> Result<(), &'static str> {
		Ok(())
	}
}

fn climb(top: u32, loops: bool) -> Checker<'static, Climb> {
	checker(Climb { at: 0, top, loops })
}

fn reaches(at: u32, steps: usize) -> [Property<'static, Climb, Graph>; 1] {
	[Property::eventually_within("Reaches", steps, move |c: &Climb| {
		c.at == at
	})]
}

/// Exponentially many paths, and deadlines no count of steps could reach, take one pass.
#[test]
fn a_far_deadline_costs_no_more() {
	const TOP: u32 = 20_000;
	for steps in [TOP as usize, 1 << 40, usize::MAX] {
		climb(TOP, false).properties(&reaches(TOP, steps)).unwrap();
	}
	let late = violation(climb(TOP, false).properties(&reaches(TOP, TOP as usize - 1)));
	assert_eq!(late.trace().events.len(), TOP as usize - 1);
	assert_eq!(late.replay().finish().at, TOP - 1);

	// Stuck on the top, by the shortest way there, long before the deadline.
	let stuck = violation(climb(TOP, false).properties(&reaches(TOP + 1, usize::MAX)));
	assert_eq!(stuck.trace().events.len(), TOP as usize / 2);
	assert_eq!(stuck.replay().finish().at, TOP);

	// Around a cycle until the deadline passes.
	let around = violation(climb(3, true).properties(&reaches(4, 1_000)));
	assert_eq!(around.trace().events.len(), 1_000);
}

#[test]
fn rules_bounds_and_coverage_come_first() {
	let report = climb(5, false)
		.cover("three", |c| c.at == 3)
		.properties(&reaches(5, 5))
		.unwrap();
	assert_eq!(report.witness("three").unwrap().events.len(), 2);
	// Whether a path meets a deadline is unknown while states are left out.
	let bounded = climb(5, false).max_states(3).properties(&reaches(5, 1));
	assert!(matches!(bounded, Err(Error::Exceeded(_))));
	let missing = || climb(5, false).cover("six", |c| c.at == 6);
	assert_eq!(
		missing().properties(&reaches(5, 1)).unwrap_err().rule(),
		Some("Reaches")
	);
	assert!(matches!(missing().properties(&reaches(5, 5)), Err(Error::Uncovered(_))));
}

/// A deadline bounds only the steps taken, so stopping forever breaks the fair property alone.
#[test]
fn pairs_with_the_fair_property() {
	let pair = |steps| {
		[
			Property::leads_to_within("Soon", steps, |w: &Walk| w.at == 0, |w: &Walk| w.at == 2),
			Property::leads_to("Ever", |w: &Walk| w.at == 0, |w: &Walk| w.at == 2),
		]
	};
	let line = |class| walk(3, &[(0, 1, class), (1, 1, W), (1, 2, class)]);
	checker(line(W)).live(&pair(2)).unwrap();
	assert_eq!(checker(line(W)).live(&pair(1)).unwrap_err().rule(), Some("Soon"));
	let stops = violation(checker(line(N)).live(&pair(2)));
	assert_eq!(stops.rule, "Ever");
	assert!(stops.is_lasso());
}
