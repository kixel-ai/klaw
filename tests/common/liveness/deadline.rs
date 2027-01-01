//! Deadlines, and a step counter kept beside the state.

use std::collections::HashSet;

use klaw::{Counterexample, Error, Property, Report, Trace};

use super::super::support::violation;
use super::{Spec, Walk, has, moves};

/// Every path reaches `target`, a node set, in at most `steps` steps from a node in `from`, or
/// from the first node alone.
#[derive(Clone, Copy, Debug)]
pub struct Deadline {
	pub from: Option<u64>,
	pub target: u64,
	pub steps: usize,
}

impl Deadline {
	pub fn property(self) -> Property<'static, Walk, klaw::Graph> {
		self.named("deadline")
	}

	pub fn named(self, name: &'static str) -> Property<'static, Walk, klaw::Graph> {
		self.strict(name).allow_vacuous()
	}

	/// As [`named`](Self::named), but one that never applies is an error.
	pub fn strict(self, name: &'static str) -> Property<'static, Walk, klaw::Graph> {
		let Self { from, target, steps } = self;
		let target = move |w: &Walk| has(target, w.at);
		match from {
			None => Property::eventually_within(name, steps, target),
			Some(from) => Property::leads_to_within(name, steps, move |w: &Walk| has(from, w.at), target),
		}
	}

	pub fn random(next: &mut impl FnMut(u64) -> u64, nodes: u8) -> Self {
		Self {
			from: next(3).checked_sub(1).map(|_| next(1 << nodes)),
			target: next(1 << nodes),
			steps: next(9) as usize,
		}
	}

	/// Whether the path visiting `path` misses it: from some start on, no target, and either
	/// enough steps or no way on.
	pub fn missed(self, spec: &Spec, path: &[u8]) -> bool {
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
	pub fn counted(self, spec: &Spec) -> Option<usize> {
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
pub fn agrees(
	init: &Walk,
	deadline: Deadline,
	expected: Option<usize>,
	result: Result<Report<Trace<Walk>>, Error<Trace<Walk>>>,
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
