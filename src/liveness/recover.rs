//! Finding the first state a target is out of reach of, backward from every state it holds in.

use super::graph::StateGraph;

/// The states each state's edges in come from, one for each edge.
pub(super) struct Reverse {
	/// Each state's first edge in, then the end of the last state's.
	offsets: Vec<usize>,
	from: Vec<u32>,
}

impl Reverse {
	pub(super) fn new(graph: &StateGraph) -> Self {
		// Counted two places on, so that filling moves each start to the next state's.
		let mut offsets = vec![0; graph.len() + 2];
		let mut edges = 0;
		for s in graph.states() {
			for e in graph.out(s) {
				offsets[graph.to(e) as usize + 2] += 1;
				edges += 1;
			}
		}
		for i in 2..offsets.len() {
			offsets[i] += offsets[i - 1];
		}
		let mut from = vec![0; edges];
		for s in graph.states() {
			for e in graph.out(s) {
				let next = &mut offsets[graph.to(e) as usize + 1];
				from[*next] = s;
				*next += 1;
			}
		}
		Self { offsets, from }
	}

	pub(super) fn into(&self, state: u32) -> &[u32] {
		&self.from[self.offsets[state as usize]..self.offsets[state as usize + 1]]
	}
}

/// The first state, and so a nearest to the initial one, that the first predicate of `property`
/// holds in and from which no path, of at most `steps` steps if bounded, reaches one its second
/// holds in. `reverse` is asked for only if some state must search for its target.
pub(super) fn wedged<'r>(
	graph: &StateGraph,
	property: usize,
	steps: Option<usize>,
	reverse: impl FnOnce() -> &'r Reverse,
) -> Option<u32> {
	let mark = |s: u32| graph.marks[property].get(s as usize);
	graph.states().find(|&s| mark(s) == 1)?;

	let mut reaches: Vec<bool> = graph.states().map(|s| mark(s) & 2 != 0).collect();
	let mut level: Vec<u32> = graph.states().filter(|&s| reaches[s as usize]).collect();
	let mut taken = 0;
	if !level.is_empty() && steps != Some(0) {
		let reverse = reverse();
		while !level.is_empty() && steps != Some(taken) {
			let mut next = Vec::new();
			for s in level {
				for &from in reverse.into(s) {
					if !std::mem::replace(&mut reaches[from as usize], true) {
						next.push(from);
					}
				}
			}
			level = next;
			taken += 1;
		}
	}
	graph.states().find(|&s| mark(s) & 1 == 1 && !reaches[s as usize])
}
