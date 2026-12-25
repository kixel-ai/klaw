//! Recoverability against all-pairs shortest paths, on machines with and without fairness.

use super::*;
use crate::{Graph, Report};

/// `from` leads to `target`, node sets, in at most `steps` steps if bounded.
#[derive(Clone, Copy, Debug)]
pub(super) struct Reach {
	pub(super) from: u64,
	pub(super) target: u64,
	pub(super) steps: Option<usize>,
}

impl Reach {
	pub(super) fn property<F>(self, name: &'static str, nodes: u8) -> Property<'static, Walk, F> {
		let Self { from, target, steps } = self;
		let every = (1 << nodes) - 1;
		let from = move |w: &Walk| has(from, w.at);
		let target = move |w: &Walk| has(target, w.at);
		match steps {
			None if self.from == every => Property::recoverable(name, target),
			None => Property::can_reach(name, from, target),
			Some(steps) if self.from == every => Property::recoverable_within(name, steps, target),
			Some(steps) => Property::can_reach_within(name, steps, from, target),
		}
	}

	/// The nodes with no short enough way to the target, by the graph's `paths`.
	pub(super) fn wedged(self, paths: &[Vec<Option<usize>>]) -> u64 {
		(0..paths.len() as u8)
			.filter(|&s| {
				let nearest = (0..paths.len() as u8)
					.filter(|&t| has(self.target, t))
					.filter_map(|t| paths[s as usize][t as usize])
					.min();
				has(self.from, s) && nearest.is_none_or(|d| self.steps.is_some_and(|most| d > most))
			})
			.fold(0, |set, s| set | 1 << s)
	}
}

/// The length of a shortest path between each two nodes, by Floyd and Warshall's algorithm.
pub(super) fn all_pairs(spec: &Spec) -> Vec<Vec<Option<usize>>> {
	let n = spec.nodes as usize;
	let mut paths = vec![vec![None; n]; n];
	for &(a, b, _) in &spec.steps {
		paths[a as usize][b as usize] = Some(1);
	}
	for (s, row) in paths.iter_mut().enumerate() {
		row[s] = Some(0);
	}
	for k in 0..n {
		for i in 0..n {
			for j in 0..n {
				if let (Some(a), Some(b)) = (paths[i][k], paths[k][j]) {
					paths[i][j] = Some(paths[i][j].map_or(a + b, |d| d.min(a + b)));
				}
			}
		}
	}
	paths
}

/// The depth of the nearest reachable node in `set`.
pub(super) fn nearest(paths: &[Vec<Option<usize>>], set: u64) -> Option<usize> {
	(0..paths.len() as u8)
		.filter(|&s| has(set, s))
		.filter_map(|s| paths[0][s as usize])
		.min()
}

/// Check that `result` breaks with a replayable shortest trace into the nodes `wedged`, or
/// passes if none is reachable. Returns the trace's length.
pub(super) fn agrees(
	init: &Walk,
	paths: &[Vec<Option<usize>>],
	wedged: u64,
	result: Result<Report<'_, Walk>, Error<Trace<Walk>>>,
) -> Option<usize> {
	let expected = nearest(paths, wedged);
	let context = || format!("{wedged:#b} on {:?}", init.spec.steps);
	if expected.is_none() {
		assert!(result.is_ok(), "{}", context());
		return None;
	}
	assert!(result.is_err(), "{}", context());
	let violation = violation(result);
	assert!(matches!(violation.path, Counterexample::Trace(_)));
	let mut at = 0;
	for &event in &violation.trace().events {
		let (from, to, _) = init.spec.steps[event];
		assert_eq!(from, at, "{}", context());
		at = to;
	}
	assert!(has(wedged, at), "ends at {at}: {}", context());
	assert_eq!(Some(violation.trace().events.len()), expected, "{}", context());
	expected
}

/// Every graph of up to three nodes, stutters included, with every `from`, target and bound.
#[test]
fn matches_all_pairs_on_every_small_graph() {
	let (mut broken, mut cases) = (0, 0);
	for nodes in 1..=3u8 {
		for edges in 0..1u64 << (nodes * nodes) {
			let steps: Vec<WalkStep> = (0..nodes * nodes)
				.filter(|&e| has(edges, e))
				.map(|e| (e / nodes, e % nodes, N.into()))
				.collect();
			let init = walk(nodes, &steps);
			let paths = all_pairs(&init.spec);
			for masks in 0..1u64 << (2 * nodes) {
				for steps in [None, Some(0), Some(1), Some(2), Some(3), Some(4)] {
					let reach = Reach {
						from: masks >> nodes,
						target: masks & ((1 << nodes) - 1),
						steps,
					};
					let result = checker(init.clone()).properties(&[reach.property("reach", nodes)]);
					broken += usize::from(agrees(&init, &paths, reach.wedged(&paths), result).is_some());
					cases += 1;
				}
			}
		}
	}
	assert!((cases / 4..cases * 3 / 4).contains(&broken), "{broken} of {cases}");
}

pub(super) fn reach(next: &mut impl FnMut(u64) -> u64, nodes: u8) -> Reach {
	Reach {
		from: if next(3) == 0 {
			(1 << nodes) - 1
		} else {
			next(1 << nodes)
		},
		target: next(1 << nodes) | next(1 << nodes),
		steps: next(2).checked_sub(1).map(|_| next(6) as usize),
	}
}

pub(super) fn steps(next: &mut impl FnMut(u64) -> u64, nodes: u8, most: u64) -> Vec<WalkStep> {
	(0..next(most))
		.map(|_| {
			let class = [N, W, Promise::Strong(1)][next(3) as usize];
			(next(u64::from(nodes)) as u8, next(u64::from(nodes)) as u8, class.into())
		})
		.collect()
}

/// Larger graphs, each way to match states, audited or not, with and without fairness.
#[test]
fn every_mode_matches_all_pairs() {
	let mut next = random(0x1f83_d9ab_fb41_bd6b);
	let mut deep = 0;
	for _ in 0..4_000 {
		let nodes = 4 + next(5) as u8;
		let init = walk(nodes, &steps(&mut next, nodes, 20));
		let paths = all_pairs(&init.spec);
		let reach = reach(&mut next, nodes);
		let wedged = reach.wedged(&paths);
		for run in [
			|c: Checker<'static, Walk>| c,
			|c: Checker<'static, Walk>| c.fingerprint(),
			|c: Checker<'static, Walk>| c.audit(),
			|c: Checker<'static, Walk>| c.fingerprint().audit(),
		] {
			let plain = run(checker(init.clone())).properties(&[reach.property("reach", nodes)]);
			let found = agrees(&init, &paths, wedged, plain);
			let live = run(checker(init.clone())).live(&[reach.property("reach", nodes)]);
			agrees(&init, &paths, wedged, live);
			deep += usize::from(found.is_some_and(|depth| depth >= 2));
		}
	}
	assert!(deep >= 500, "{deep} deep");
}

/// Both kinds of property in one `live` search: the first broken in order is reported.
#[test]
fn mixes_with_fair_properties() {
	const NAMES: [&str; 4] = ["0", "1", "2", "3"];
	let mut next = random(0x5be0_cd19_137e_2179);
	let mut first = [0; 3];
	for _ in 0..4_000 {
		let nodes = 2 + next(4) as u8;
		let init = walk(nodes, &steps(&mut next, nodes, 14));
		let paths = all_pairs(&init.spec);
		let mixed: Vec<Result<Prop, Reach>> = (0..4)
			.map(|_| match next(4) {
				0 => Ok(Prop::random(&mut next, nodes)),
				1 => Ok(Prop::Settles(u64::MAX)),
				_ => Err(reach(&mut next, nodes)),
			})
			.collect();
		let properties: Vec<Property<'_, Walk>> = mixed
			.iter()
			.zip(NAMES)
			.map(|(kind, name)| match kind {
				Ok(prop) => prop.named(name),
				// As a helper shared with `properties` converts it.
				Err(reach) => reach.property::<Graph>(name, nodes).into(),
			})
			.collect();
		let result = checker(init.clone()).live(&properties);
		let expected = mixed.iter().position(|kind| match kind {
			Ok(prop) => oracle(&init.spec, *prop).is_some(),
			Err(reach) => nearest(&paths, reach.wedged(&paths)).is_some(),
		});
		let Some(i) = expected else {
			assert!(result.is_ok(), "{mixed:?} on {:?}", init.spec.steps);
			first[0] += 1;
			continue;
		};
		assert_eq!(result.as_ref().err().and_then(Error::rule), Some(NAMES[i]));
		match mixed[i] {
			Ok(prop) => {
				first[1] += 1;
				validate(&init, prop, &violation(result));
			}
			Err(reach) => {
				first[2] += 1;
				agrees(&init, &paths, reach.wedged(&paths), result);
			}
		}
	}
	assert!(first.iter().all(|&n| n >= 200), "{first:?}");
}

/// Two copies of each node of a random graph, stepping alike, matched as one: the quotient's
/// verdict and trace length are the whole graph's.
#[test]
fn a_quotient_matches_the_whole_graph() {
	let mut next = random(0xcbbb_9d5d_c105_9ed8);
	let (mut broken, mut inner) = (0, 0);
	for _ in 0..3_000 {
		let nodes = 2 + next(3) as u8;
		let mut lifted = Vec::new();
		for (u, v, class) in steps(&mut next, nodes, 9) {
			let shift = next(2) as u8;
			inner += usize::from(u == v && shift == 1);
			lifted.extend((0..2).map(|i| (2 * u + i, 2 * v + (i + shift) % 2, class)));
		}
		let small = reach(&mut next, nodes);
		let spread = |set| {
			(0..2 * nodes)
				.filter(|s| has(set, s / 2))
				.fold(0, |all, s| all | 1 << s)
		};
		let reach = Reach {
			from: spread(small.from),
			target: spread(small.target),
			..small
		};
		let init = walk(2 * nodes, &lifted);
		let paths = all_pairs(&init.spec);
		for fingerprint in [false, true] {
			let mut checker = checker(init.clone()).quotient(|w: &Walk| w.at / 2).audit();
			checker.fingerprint = fingerprint;
			let result = checker.properties(&[reach.property("reach", 2 * nodes)]);
			broken += usize::from(agrees(&init, &paths, reach.wedged(&paths), result).is_some());
		}
	}
	assert!(broken > 500, "{broken} broken");
	assert!(inner > 500, "{inner} within a key");
}

/// Counts to 5 with no fairness to ask, breaking the invariant past `cap`.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Count {
	n: u8,
	cap: u8,
}

impl Machine for Count {
	type Event = ();

	fn events(&self, out: &mut Vec<()>) {
		out.push(());
	}

	fn step(&self, (): (), cx: &mut Step<'_, Self>) -> Result<(), Disabled> {
		if self.n == 5 {
			return Err(Disabled);
		}
		cx.mutate().n += 1;
		Ok(())
	}

	fn invariant(&self) -> Result<(), &'static str> {
		if self.n > self.cap { Err("cap") } else { Ok(()) }
	}

	fn quiet(&self) -> Result<(), &'static str> {
		Ok(())
	}
}

#[test]
fn rules_bounds_and_coverage_come_as_in_live() {
	let count = |cap| checker(Count { n: 0, cap });
	let ends = || [Property::recoverable("Ends", |c: &Count| c.n == 5)];
	let never = || [Property::recoverable("Never", |_: &Count| false)];

	let report = count(5).cover("three", |c| c.n == 3).properties(&ends()).unwrap();
	assert_eq!((report.stats.distinct, report.stats.quiet), (6, 1));
	assert_eq!(report.witness("three").unwrap().events.len(), 3);
	// Whether a state is wedged is unknown while states are left out.
	for bounded in [count(5).max_states(3), count(5).max_depth(2)] {
		assert!(matches!(bounded.properties(&never()), Err(Error::Exceeded(_))));
	}
	assert_eq!(count(2).properties(&never()).unwrap_err().rule(), Some("cap"));
	let missing = || count(5).cover("six", |c| c.n == 6);
	assert_eq!(missing().properties(&never()).unwrap_err().rule(), Some("Never"));
	assert!(matches!(missing().properties(&ends()), Err(Error::Uncovered(_))));

	let early = [Property::recoverable("Early", |c: &Count| c.n <= 2)];
	let violation = violation(count(5).properties(&early));
	assert!(violation.to_string().starts_with("Early broken after 3 steps:\n"));
	assert_eq!(violation.replay().finish().n, 3);
}
