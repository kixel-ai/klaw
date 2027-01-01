//! Recoverability, and all-pairs shortest paths.

use klaw::{Counterexample, Error, Property, Report, Trace};

use super::super::support::violation;
use super::{N, Promise, Spec, W, Walk, WalkStep, has};

/// `from` leads to `target`, node sets, in at most `steps` steps if bounded.
#[derive(Clone, Copy, Debug)]
pub struct Reach {
	pub from: u64,
	pub target: u64,
	pub steps: Option<usize>,
}

impl Reach {
	pub fn property(self, name: &'static str, nodes: u8) -> Property<'static, Walk, klaw::Graph> {
		self.strict(name, nodes).allow_vacuous()
	}

	/// Whether it applies at every node, so takes no trigger.
	pub fn everywhere(self, nodes: u8) -> bool {
		self.from == (1 << nodes) - 1
	}

	/// As [`property`](Self::property), but one that never applies is an error.
	pub fn strict(self, name: &'static str, nodes: u8) -> Property<'static, Walk, klaw::Graph> {
		let everywhere = self.everywhere(nodes);
		let Self { from, target, steps } = self;
		let from = move |w: &Walk| has(from, w.at);
		let target = move |w: &Walk| has(target, w.at);
		match steps {
			None if everywhere => Property::recoverable(name, target),
			None => Property::can_reach(name, from, target),
			Some(steps) if everywhere => Property::recoverable_within(name, steps, target),
			Some(steps) => Property::can_reach_within(name, steps, from, target),
		}
	}

	/// The nodes with no short enough way to the target, by the graph's `paths`.
	pub fn wedged(self, paths: &[Vec<Option<usize>>]) -> u64 {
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
pub fn all_pairs(spec: &Spec) -> Vec<Vec<Option<usize>>> {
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
pub fn nearest(paths: &[Vec<Option<usize>>], set: u64) -> Option<usize> {
	(0..paths.len() as u8)
		.filter(|&s| has(set, s))
		.filter_map(|s| paths[0][s as usize])
		.min()
}

/// Check that `result` breaks with a replayable shortest trace into the nodes `wedged`, or
/// passes if none is reachable. Returns the trace's length.
pub fn agrees(
	init: &Walk,
	paths: &[Vec<Option<usize>>],
	wedged: u64,
	result: Result<Report<Trace<Walk>>, Error<Trace<Walk>>>,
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

pub fn reach(next: &mut impl FnMut(u64) -> u64, nodes: u8) -> Reach {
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

pub fn steps(next: &mut impl FnMut(u64) -> u64, nodes: u8, most: u64) -> Vec<WalkStep> {
	(0..next(most))
		.map(|_| {
			let class = [N, W, Promise::Strong(1)][next(3) as usize];
			(next(u64::from(nodes)) as u8, next(u64::from(nodes)) as u8, class.into())
		})
		.collect()
}
