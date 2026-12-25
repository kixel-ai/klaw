//! Finding a path that misses a deadline: one that takes as many steps as allowed, or ends in a
//! state no step leaves, before it reaches the target.

use std::collections::VecDeque;

use super::lasso::{Path, Search};
use super::recover::Reverse;
use super::store::Id;

/// A shortest path from the initial state through a start of `search` that then, without passing
/// a state its form leaves, takes `steps` steps, or fewer to a state with none out. `reverse` is
/// asked for only if there is a start.
pub(super) fn missed<'r>(search: &Search<'_>, steps: usize, reverse: impl FnOnce() -> &'r Reverse) -> Option<Path> {
	search.starts().next()?;
	let graph = search.graph;
	let reverse = reverse();
	let region = || graph.states().filter(|&s| search.stays(s));

	// The most steps each state can take in the region, if fewer than `steps`. A state is ranked
	// once every state it leads to in the region is, so one that can reach a cycle never is.
	let mut left = vec![0u32; graph.len()];
	for s in region() {
		let inside = graph.out(s).filter(|&e| search.stays(graph.to(e))).count();
		left[s as usize] = u32::try_from(inside).expect("fewer than 2^32 steps from a state");
	}
	let ends = region().filter(|&s| left[s as usize] == 0).collect();
	let most = rank(search, steps, reverse, ends, |s| {
		left[s as usize] -= 1;
		left[s as usize] == 0
	});
	drop(left);

	// The fewest steps from each state to one stuck in the region, if fewer than `steps`.
	let stuck = region().filter(|&s| graph.out(s).is_empty()).collect();
	let stall = rank(search, steps, reverse, stuck, |_| true);

	let total = |s: u32, more: usize| (search.levels.depth(s) as usize).saturating_add(more);
	// Depths ascend with the index, so the first start is the nearest.
	let late = search
		.starts()
		.find(|&s| most[s as usize].is_none())
		.map(|s| (total(s, steps), s, true, steps));
	let (_, start, late, length) = search
		.starts()
		.filter_map(|s| {
			let more = stall[s as usize]?.get() as usize;
			Some((total(s, more), s, false, more))
		})
		.chain(late)
		.min()?;

	let mut at = start;
	let mut stem = Vec::new();
	for left in (0..length).rev() {
		let ahead = |s: u32| {
			if late {
				most[s as usize].is_none_or(|most| most.get() as usize >= left)
			} else {
				stall[s as usize].is_some_and(|fewest| fewest.get() as usize == left)
			}
		};
		let mut out = graph.out(at);
		let edge = out
			.find(|&e| search.stays(graph.to(e)) && ahead(graph.to(e)))
			.expect("a step onward in the region");
		stem.push(edge);
		at = graph.to(edge);
	}
	Some(Path {
		start,
		stem,
		cycle: None,
	})
}

/// Rank `first` zero, and each other state of the region one past the state whose step in, going
/// backward breadth first, `admits` it, leaving out ranks of `steps` or more. `admits` is asked
/// once for each step from an unranked state to a ranked one.
fn rank(
	search: &Search<'_>,
	steps: usize,
	reverse: &Reverse,
	first: Vec<u32>,
	mut admits: impl FnMut(u32) -> bool,
) -> Vec<Option<Id>> {
	let mut ranks = vec![None; search.graph.len()];
	if steps == 0 {
		return ranks;
	}
	for &s in &first {
		ranks[s as usize] = Some(Id::new(0));
	}
	let mut queue = VecDeque::from(first);
	while let Some(s) = queue.pop_front() {
		let next = ranks[s as usize].expect("queued").get() + 1;
		// Ranks ascend along the queue.
		if next as usize >= steps {
			break;
		}
		for &from in reverse.into(s) {
			if ranks[from as usize].is_none() && search.stays(from) && admits(from) {
				ranks[from as usize] = Some(Id::new(next));
				queue.push_back(from);
			}
		}
	}
	ranks
}
