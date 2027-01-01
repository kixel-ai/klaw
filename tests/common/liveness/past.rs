//! Rules about the past, and an explicit monitor of each.

use std::collections::VecDeque;

use klaw::{Counterexample, Error, Property, Report, Trace};

use super::super::support::violation;
use super::{Spec, Walk, has};

/// A rule over node sets, in the order its constructor takes them.
#[derive(Clone, Copy, Debug)]
pub enum Rule {
	Once(u64, u64),
	Historically(u64, u64),
	Since(u64, u64, u64),
}

impl Rule {
	pub fn property(self, name: &'static str) -> Property<'static, Walk, klaw::Graph> {
		self.strict(name).allow_vacuous()
	}

	/// As [`property`](Self::property), but one that never applies is an error.
	pub fn strict(self, name: &'static str) -> Property<'static, Walk, klaw::Graph> {
		let at = |set| move |w: &Walk| has(set, w.at);
		match self {
			Self::Once(when, earlier) => Property::once(name, at(when), at(earlier)),
			Self::Historically(when, always) => Property::historically(name, at(when), at(always)),
			Self::Since(when, kept, since) => Property::since(name, at(when), at(kept), at(since)),
		}
	}

	pub fn random(next: &mut impl FnMut(u64) -> u64, nodes: u8) -> Self {
		let all = 1 << nodes;
		// Few nodes ask, and most keep, so that a break is often deep.
		let when = next(all) & next(all);
		match next(3) {
			0 => Self::Once(when, next(all)),
			1 => Self::Historically(when, next(all) | next(all)),
			_ => Self::Since(when, next(all) | next(all), next(all)),
		}
	}

	/// The same rule over each set `f` maps this one's to.
	pub fn map(self, f: impl Fn(u64) -> u64) -> Self {
		match self {
			Self::Once(p, q) => Self::Once(f(p), f(q)),
			Self::Historically(p, q) => Self::Historically(f(p), f(q)),
			Self::Since(p, q, r) => Self::Since(f(p), f(q), f(r)),
		}
	}

	pub fn when(self) -> u64 {
		match self {
			Self::Once(when, _) | Self::Historically(when, _) | Self::Since(when, ..) => when,
		}
	}

	/// What a monitor says before any state.
	pub fn unstarted(self) -> bool {
		matches!(self, Self::Historically(..))
	}

	/// What a monitor that said `before` says at `node`.
	pub fn monitor(self, before: bool, node: u8) -> bool {
		match self {
			Self::Once(_, earlier) => before || has(earlier, node),
			Self::Historically(_, always) => before && has(always, node),
			Self::Since(_, kept, since) => has(since, node) || before && has(kept, node),
		}
	}

	/// Whether the end of `path` breaks the rule, by its definition.
	pub fn breaks(self, path: &[u8]) -> bool {
		let past = match self {
			Self::Once(_, earlier) => path.iter().any(|&s| has(earlier, s)),
			Self::Historically(_, always) => path.iter().all(|&s| has(always, s)),
			Self::Since(_, kept, since) => {
				(0..path.len()).any(|j| has(since, path[j]) && path[j + 1..].iter().all(|&s| has(kept, s)))
			}
		};
		has(self.when(), path[path.len() - 1]) && !past
	}

	/// The length of a shortest path that breaks the rule, breadth first over each node paired
	/// with what the monitor says there.
	pub fn shortest(self, spec: &Spec) -> Option<usize> {
		let first = (0, self.monitor(self.unstarted(), 0));
		let mut seen = vec![first];
		let mut queue = VecDeque::from([(first, 0)]);
		while let Some(((node, keeps), depth)) = queue.pop_front() {
			if has(self.when(), node) && !keeps {
				return Some(depth);
			}
			for &(from, to, _) in &spec.steps {
				let next = (to, self.monitor(keeps, to));
				if from == node && !seen.contains(&next) {
					seen.push(next);
					queue.push_back((next, depth + 1));
				}
			}
		}
		None
	}
}

/// Check that `result` breaks `rule` with a replayable shortest trace, or passes if no path
/// breaks it. Returns the trace's length.
pub fn agrees(init: &Walk, rule: Rule, result: Result<Report<Trace<Walk>>, Error<Trace<Walk>>>) -> Option<usize> {
	let expected = rule.shortest(&init.spec);
	let context = || format!("{rule:?} on {:?}", init.spec.steps);
	if expected.is_none() {
		assert!(result.is_ok(), "{}", context());
		return None;
	}
	assert!(result.is_err(), "{}", context());
	let violation = violation(result);
	assert!(matches!(violation.path, Counterexample::Trace(_)));
	let mut path = vec![0];
	for &event in &violation.trace().events {
		let (from, to, _) = init.spec.steps[event];
		assert_eq!(from, path[path.len() - 1], "{}", context());
		path.push(to);
	}
	assert!(rule.breaks(&path), "{path:?} keeps {}", context());
	assert_eq!(Some(path.len() - 1), expected, "{}", context());
	expected
}
