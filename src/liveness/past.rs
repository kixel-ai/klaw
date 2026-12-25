//! Finding the nearest state a rule about the past breaks in, forward from every state whose past
//! first fails it.
//!
//! A past fails or keeps a rule, one bit a monitor beside the machine would carry. Only the states
//! reached with it failed matter, and each is found at its least depth, so the search takes no
//! product of the two.

use super::graph::StateGraph;
use super::lasso::{Levels, Path, Stems};

/// What a rule asks of the states up to the one its first predicate holds in.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Past {
	/// The second holds in one.
	Once,
	/// The second holds in all.
	Historically,
	/// The third holds in one, and the second in all after it.
	Since,
}

impl Past {
	/// Whether a past already failed still is at a state marked `mark`.
	fn stays(self, mark: u32) -> bool {
		match self {
			Self::Once => mark & 2 == 0,
			Self::Historically => true,
			Self::Since => mark & 4 == 0,
		}
	}

	/// Whether every past fails at `state`, marked `mark`, however it is reached.
	fn fails(self, state: u32, mark: u32) -> bool {
		match self {
			// Nothing came before the initial state.
			Self::Once => state == 0 && mark & 2 == 0,
			Self::Historically => mark & 2 == 0,
			Self::Since => mark & 4 == 0 && (state == 0 || mark & 2 == 0),
		}
	}
}

/// A shortest path to a state the first predicate of `property` holds in with its past failed.
pub(super) fn broken(graph: &StateGraph, property: usize, past: Past, levels: &Levels) -> Option<Path> {
	let mark = |s: u32| graph.marks[property].get(s as usize);
	let ends = |s: u32| mark(s) & 1 == 1;
	graph.states().find(|&s| ends(s) && past.stays(mark(s)))?;

	let starts = graph.states().filter(|&s| past.fails(s, mark(s)));
	let (stems, end) = Stems::search(graph, levels, starts, |s| past.stays(mark(s)), ends);
	let (start, stem) = stems.path(graph, end?);
	Some(Path {
		start,
		stem,
		cycle: None,
	})
}
