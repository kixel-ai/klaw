//! Worker-owned queues. Each grain is claimed once, so draining grains in claim
//! order also drains every worker's queues in insertion order.

use std::collections::{VecDeque, vec_deque};

use super::key::{Candidates, Projected, Token};
use super::{BufferedQuiet, GoalPanic, Scratch, Settled, Verdict};
use crate::panic::Payload;

pub(super) struct Batch<E, H> {
	pub(super) arenas: Vec<Arena<E, H>>,
	// (first parent, worker), one entry per grain rather than per parent.
	order: Vec<(usize, usize)>,
	at: usize,
	left: usize,
}

impl<E, H> Default for Batch<E, H> {
	fn default() -> Self {
		Self {
			arenas: Vec::new(),
			order: Vec::new(),
			at: 0,
			left: 0,
		}
	}
}

impl<E, H> Batch<E, H> {
	pub(super) fn collect(&mut self) {
		self.order.clear();
		self.at = 0;
		self.left = 0;
		for (worker, arena) in self.arenas.iter_mut().enumerate() {
			self.left += arena.parents.len();
			self.order.extend(arena.runs.drain(..).map(|first| (first, worker)));
		}
		self.order.sort_unstable_by_key(|&(first, _)| std::cmp::Reverse(first));
		debug_assert_eq!(self.order.last().map(|x| x.0), (self.left > 0).then_some(0));
	}

	pub(super) fn len(&self) -> usize {
		self.left
	}

	pub(super) fn next(&mut self) -> Extended<'_, E, H> {
		if self.left == 0 {
			return Extended {
				children: Children { arena: None, left: 0 },
				end: End::default(),
			};
		}
		let &(_, worker) = self.order.last().expect("claimed grain");
		self.at += 1;
		self.left -= 1;
		if self.order.len() > 1 && self.order[self.order.len() - 2].0 == self.at {
			self.order.pop();
		}
		let arena = &mut self.arenas[worker];
		let count = arena.parents.pop_front().expect("claimed parent");
		let (left, end) = if count == u32::MAX {
			arena.endings.pop_front().expect("buffered parent")
		} else {
			(count as usize, End::default())
		};
		Extended {
			children: Children {
				arena: Some(arena),
				left,
			},
			end,
		}
	}
}

pub(super) struct Arena<E, H> {
	pub(super) path: Vec<E>,
	pub(super) scratch: Scratch<E>,
	pub(super) runs: Vec<usize>,
	parents: VecDeque<u32>,
	endings: VecDeque<(usize, End<H>)>,
	children: VecDeque<u32>,
	waiting: VecDeque<(Token, usize)>,
	details: VecDeque<Detail<H>>,
	offers: VecDeque<E>,
}

impl<E, H> Default for Arena<E, H> {
	fn default() -> Self {
		Self {
			path: Vec::new(),
			scratch: Scratch::default(),
			runs: Vec::new(),
			parents: VecDeque::new(),
			endings: VecDeque::new(),
			children: VecDeque::new(),
			waiting: VecDeque::new(),
			details: VecDeque::new(),
			offers: VecDeque::new(),
		}
	}
}

pub(super) struct End<H> {
	pub(super) quiet: Option<Settled<H>>,
	pub(super) panic: Option<Payload>,
	pub(super) goal_panic: Option<GoalPanic>,
}

impl<H> Default for End<H> {
	fn default() -> Self {
		Self {
			quiet: None,
			panic: None,
			goal_panic: None,
		}
	}
}

pub(super) struct Extended<'a, E, H> {
	pub(super) children: Children<'a, E, H>,
	pub(super) end: End<H>,
}

struct Detail<H> {
	verdict: Verdict<H>,
	key: Option<Projected>,
	quiet: Option<BufferedQuiet<H>>,
	count: usize,
}

// Common verdicts take only an offer count. The escape also handles counts
// too large for this encoding, without imposing limits on speculative work.
const DISABLED: u32 = u32::MAX;
const DETAIL: u32 = DISABLED - 1;
const WAITING: u32 = DETAIL - 1;

impl<E, H> Arena<E, H> {
	#[cfg(test)]
	pub(super) fn last_panicked(&self) -> bool {
		self.parents.back() == Some(&u32::MAX) && self.endings.back().is_some_and(|(_, end)| end.panic.is_some())
	}
	pub(super) fn finish(&mut self, count: usize, end: End<H>) {
		if end.quiet.is_none() && end.panic.is_none() && end.goal_panic.is_none() && count < u32::MAX as usize {
			self.parents.push_back(count as u32);
		} else {
			self.endings.push_back((count, end));
			self.parents.push_back(u32::MAX);
		}
	}

	pub(super) fn push(&mut self, verdict: Verdict<H>, key: Option<Projected>, quiet: Option<BufferedQuiet<H>>) {
		let count = self.scratch.offered.len();
		let tag = match (verdict, key, quiet) {
			(Verdict::Disabled, None, None) => DISABLED,
			(Verdict::Accepted(goals), None, None) if goals.is_empty() && count < WAITING as usize => count as u32,
			(Verdict::Accepted(goals), Some(Projected::Waiting(token)), None) if goals.is_empty() => {
				self.waiting.push_back((token, count));
				WAITING
			}
			(verdict, key, quiet) => {
				self.details.push_back(Detail {
					verdict,
					key,
					quiet,
					count,
				});
				DETAIL
			}
		};
		self.offers.extend(self.scratch.offered.drain(..));
		self.children.push_back(tag);
	}
}

pub(super) struct Children<'a, E, H> {
	arena: Option<&'a mut Arena<E, H>>,
	left: usize,
}

pub(super) struct Child<'a, E, H> {
	pub(super) verdict: Verdict<H>,
	pub(super) key: Option<Projected>,
	pub(super) keys: &'a mut Candidates,
	pub(super) quiet: Option<BufferedQuiet<H>>,
	pub(super) offers: vec_deque::Drain<'a, E>,
}

impl<E, H> Children<'_, E, H> {
	pub(super) fn next(&mut self) -> Option<Child<'_, E, H>> {
		self.left = self.left.checked_sub(1)?;
		let arena = self.arena.as_mut().expect("worker result");
		let tag = arena.children.pop_front().expect("worker child");
		let detail = match tag {
			WAITING => {
				let (token, count) = arena.waiting.pop_front().expect("projected key");
				Detail {
					verdict: Verdict::Accepted(Vec::new()),
					key: Some(Projected::Waiting(token)),
					quiet: None,
					count,
				}
			}
			DETAIL => arena.details.pop_front().expect("worker detail"),
			DISABLED => Detail {
				verdict: Verdict::Disabled,
				key: None,
				quiet: None,
				count: 0,
			},
			count => Detail {
				verdict: Verdict::Accepted(Vec::new()),
				key: None,
				quiet: None,
				count: count as usize,
			},
		};
		Some(Child {
			verdict: detail.verdict,
			key: detail.key,
			keys: &mut arena.scratch.keys,
			quiet: detail.quiet,
			offers: arena.offers.drain(..detail.count),
		})
	}
}

impl<E, H> Drop for Children<'_, E, H> {
	fn drop(&mut self) {
		// The ordered search may probe only the first accepted child.
		while self.left != 0 {
			drop(self.next());
		}
	}
}
