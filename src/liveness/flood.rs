//! Going through a state graph on several threads, where what is found depends on no order.

use std::ops::Range;

use super::gather::collect;
use super::graph::StateGraph;

/// How many states a thread takes at once. A thread costs tens of microseconds to start, and a
/// state tens of nanoseconds, so fewer are not worth another. Tests spread any two.
const BLOCK: usize = if cfg!(test) { 1 } else { 1 << 12 };

/// Whether `graph` is worth more than one of `threads` threads.
pub(super) fn spreads(graph: &StateGraph, threads: usize) -> bool {
	threads > 1 && graph.len() >= BLOCK
}

/// What `make` returns for each block of the indices below `len`, in order, on up to `threads`
/// threads.
pub(super) fn blocks<T: Send>(threads: usize, len: usize, make: impl Fn(Range<usize>) -> T + Sync) -> Vec<T> {
	collect(threads, len.div_ceil(BLOCK), |i| {
		make(i * BLOCK..len.min((i + 1) * BLOCK))
	})
}

/// Visit each state of `level`, then of the level after, which is what each `visit` pushes, until
/// one is empty, on up to `threads` threads.
pub(super) fn flood(threads: usize, mut level: Vec<u32>, visit: impl Fn(u32, &mut Vec<u32>) + Sync) {
	while !level.is_empty() {
		let next = blocks(threads, level.len(), |range| {
			let mut next = Vec::new();
			level[range].iter().for_each(|&s| visit(s, &mut next));
			next
		});
		level = next.concat();
	}
}
