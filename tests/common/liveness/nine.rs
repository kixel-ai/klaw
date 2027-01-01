//! The nine properties of a state graph, drawn together.

use klaw::{Error, Graph, Property, Report, Trace};

use super::Walk;
use super::deadline::{self, Deadline};
use super::past;
use super::recover::{self, Reach};

/// A property of each kind [`Checker::properties`](klaw::Checker::properties) checks.
#[derive(Clone, Copy, Debug)]
pub enum Kind {
	Reach(Reach),
	Deadline(Deadline),
	Past(past::Rule),
}

pub const NAMES: [&str; 9] = ["0", "1", "2", "3", "4", "5", "6", "7", "8"];

/// All nine over nodes whose sets `over` lifts, in a random order.
pub fn nine(next: &mut impl FnMut(u64) -> u64, nodes: u8, over: impl Fn(u64) -> u64) -> [Kind; 9] {
	let all = 1 << nodes;
	let mut any = || over(next(all));
	let [a, b, c, d, e, f, from, near, asks, since, earlier] = std::array::from_fn(|_| any());
	// Few nodes ask about the past and most keep to it, so that a break is often deep.
	let when = over(next(all) & next(all));
	let (kept, always) = (over(next(all) | next(all)), over(next(all) | next(all)));
	let every = over(all - 1);
	let mut within = || next(5) as usize;
	let reach = |from, target, steps| Kind::Reach(Reach { from, target, steps });
	let mut kinds = [
		reach(every, a, None),
		reach(from, b, None),
		reach(every, c, Some(within())),
		reach(near, d, Some(within())),
		Kind::Deadline(Deadline {
			from: None,
			target: e,
			steps: within(),
		}),
		Kind::Deadline(Deadline {
			from: Some(asks),
			target: f,
			steps: within(),
		}),
		Kind::Past(past::Rule::Once(when, earlier)),
		Kind::Past(past::Rule::Historically(when, always)),
		Kind::Past(past::Rule::Since(when, kept, since)),
	];
	for i in (1..kinds.len()).rev() {
		kinds.swap(i, next(i as u64 + 1) as usize);
	}
	kinds
}

impl Kind {
	pub fn property(self, name: &'static str, nodes: u8) -> Property<'static, Walk, Graph> {
		match self {
			Self::Reach(reach) => reach.property(name, nodes),
			Self::Deadline(deadline) => deadline.named(name),
			Self::Past(rule) => rule.property(name),
		}
	}

	/// As [`property`](Self::property), but one that never applies is an error.
	pub fn strict(self, name: &'static str, nodes: u8) -> Property<'static, Walk, Graph> {
		match self {
			Self::Reach(reach) => reach.strict(name, nodes),
			Self::Deadline(deadline) => deadline.strict(name),
			Self::Past(rule) => rule.strict(name),
		}
	}

	/// The nodes it applies at, unless it always does.
	pub fn trigger(self, nodes: u8) -> Option<u64> {
		match self {
			Self::Reach(reach) => (!reach.everywhere(nodes)).then_some(reach.from),
			Self::Deadline(deadline) => deadline.from,
			Self::Past(rule) => Some(rule.when()),
		}
	}

	/// Which of the nine it is.
	pub fn index(self, nodes: u8) -> usize {
		match self {
			Self::Reach(reach) => usize::from(!reach.everywhere(nodes)) + 2 * usize::from(reach.steps.is_some()),
			Self::Deadline(deadline) => 4 + usize::from(deadline.from.is_some()),
			Self::Past(past::Rule::Once(..)) => 6,
			Self::Past(past::Rule::Historically(..)) => 7,
			Self::Past(past::Rule::Since(..)) => 8,
		}
	}

	/// The length of a shortest path that breaks it, by brute force over every state.
	pub fn shortest(self, init: &Walk, paths: &[Vec<Option<usize>>]) -> Option<usize> {
		match self {
			Self::Reach(reach) => recover::nearest(paths, reach.wedged(paths)),
			Self::Deadline(deadline) => deadline.counted(&init.spec),
			Self::Past(rule) => rule.shortest(&init.spec),
		}
	}

	/// Check that `result` breaks it by a shortest path, or passes if none does.
	pub fn agrees(
		self,
		init: &Walk,
		paths: &[Vec<Option<usize>>],
		result: Result<Report<Trace<Walk>>, Error<Trace<Walk>>>,
	) {
		match self {
			Self::Reach(reach) => {
				recover::agrees(init, paths, reach.wedged(paths), result);
			}
			Self::Deadline(deadline) => deadline::agrees(init, deadline, deadline.counted(&init.spec), result),
			Self::Past(rule) => {
				past::agrees(init, rule, result);
			}
		}
	}
}
