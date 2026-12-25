//! Gathering the state graphs several threads wrote, each of the states it expanded, into the one
//! that one thread writes. The threads fill each array apart, a chunk at a time, and it is freed
//! from every thread's graph before the next is gathered.

use std::ops::Range;
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use std::thread;

use super::graph::{self, Sets, StateGraph};
use super::store::{Chunks, Offsets, Packed};

/// What one thread wrote.
pub(super) struct Page {
	/// Its steps lead to states by the numbers they were given as they were found, and take
	/// classes by its own.
	pub(super) graph: StateGraph,
	/// Which states those of `graph` are, in order.
	pub(super) runs: Vec<Run>,
	/// The number the threads share for each of its classes.
	pub(super) classes: Vec<usize>,
	/// The [`order`](crate::parallel::record::order) of the first step given each label of `graph`,
	/// counted from one, or `None` for one no step was.
	pub(super) firsts: Vec<Option<u64>>,
}

/// How one thread numbers the classes the threads share.
pub(super) struct Ranks {
	/// The rank of each, by the number they share.
	pub(super) of: Vec<usize>,
	/// By rank, whether each is strong.
	pub(super) strong: Vec<bool>,
	/// By rank, the order of the first step to take each, which ascends.
	pub(super) firsts: Vec<u64>,
}

/// The sets of classes one thread labels, and its label for each label of each page. Each page's
/// labels are given again in the order of the first step given each, so just as one thread does.
fn relabel(pages: &[Page], ranks: &Ranks) -> (Sets, Vec<Vec<u32>>) {
	let mut labels: Vec<_> = pages.iter().map(|page| vec![0; page.firsts.len() + 1]).collect();
	let mut firsts: Vec<_> = (pages.iter().enumerate())
		.flat_map(|(page, Page { firsts, .. })| {
			(firsts.iter().zip(1..)).filter_map(move |(first, label)| Some(((*first)?, page, label)))
		})
		.collect();
	firsts.sort_unstable();
	let mut sets = Sets::new();
	let mut classes = Vec::new();
	for (first, page, label) in firsts {
		let Page {
			graph, classes: shared, ..
		} = &pages[page];
		classes.clear();
		classes.extend(graph.sets.classes(label).map(|class| ranks.of[shared[class]]));
		classes.sort_unstable();
		// Those one thread knows by then, this step's included.
		let met = ranks.firsts.partition_point(|&met| met <= first);
		labels[page][label as usize] = sets.label(&classes, met);
	}
	(sets, labels)
}

/// Consecutive states.
#[derive(Clone, Copy)]
pub(super) struct Run {
	pub(super) first: u32,
	pub(super) len: u32,
}

/// A run's states and edges.
struct Span {
	page: usize,
	/// Where they start in the page.
	from: At,
	/// Where they start in the whole.
	to: At,
	len: At,
}

/// A count of states, and one of edges.
#[derive(Clone, Copy)]
struct At {
	states: usize,
	edges: usize,
}

/// The parts of `spans` that `range` of the whole covers, each as a range of its page. `by` says
/// whether of states or edges.
fn over(spans: &[Span], by: fn(&At) -> usize, range: Range<usize>) -> impl Iterator<Item = (&Span, Range<usize>)> {
	// The last starting at or before, which is not empty if others start there too.
	let first = spans
		.partition_point(|span| by(&span.to) <= range.start)
		.saturating_sub(1);
	(spans[first..].iter())
		.take_while(move |span| by(&span.to) < range.end)
		.map(move |span| {
			let to = by(&span.to);
			let part = range.start.max(to)..range.end.min(to + by(&span.len));
			let from = by(&span.from);
			(span, part.start - to + from..part.end.max(part.start) - to + from)
		})
}

/// The graph of every state in `pages`, on up to `threads` threads. State `i` was found as number
/// `numbers[i]`, all below `minted`, and the classes are numbered by `ranks`.
///
/// # Panics
///
/// If `pages` do not hold each state once.
pub(super) fn gather(
	mut pages: Vec<Page>,
	numbers: &Chunks<u32>,
	minted: u64,
	ranks: Ranks,
	threads: usize,
) -> StateGraph {
	let states = numbers.len();
	graph::admit(states - 1);
	let mut spans = Vec::new();
	for (page, Page { graph, runs, .. }) in pages.iter().enumerate() {
		let mut state = 0;
		for run in runs {
			let next = state + run.len as usize;
			let edges = graph.first(state);
			spans.push(Span {
				page,
				from: At { states: state, edges },
				to: At {
					states: run.first as usize,
					edges: 0,
				},
				len: At {
					states: run.len as usize,
					edges: graph.first(next) - edges,
				},
			});
			state = next;
		}
	}
	spans.sort_unstable_by_key(|span| span.to.states);
	let mut whole = At { states: 0, edges: 0 };
	for span in &mut spans {
		assert_eq!(span.to.states, whole.states, "each state is expanded once");
		span.to.edges = whole.edges;
		whole.states += span.len.states;
		whole.edges += span.len.edges;
	}
	assert_eq!(whole.states, states, "each state is expanded once");
	let states_of: fn(&At) -> usize = |at| at.states;
	let edges_of: fn(&At) -> usize = |at| at.edges;

	let offsets = Offsets::gather(states + 1, whole.edges, threads, |range| {
		let end = (range.end > states).then_some(whole.edges);
		over(&spans, states_of, range.start..range.end.min(states))
			.flat_map(|(span, range)| {
				let graph = &pages[span.page].graph;
				range.map(move |state| graph.first(state) - span.from.edges + span.to.edges)
			})
			.chain(end)
	});

	let to = {
		// The index of the state found as each number.
		let index: Vec<_> = (0..minted).map(|_| AtomicU32::new(u32::MAX)).collect();
		collect(threads, states.div_ceil(BLOCK), |i| {
			for state in i * BLOCK..states.min((i + 1) * BLOCK) {
				index[*numbers.get(state) as usize].store(state as u32, Ordering::Relaxed);
			}
		});
		let parts = take(&mut pages, |graph| std::mem::replace(&mut graph.to, Chunks::new()));
		Chunks::gather(whole.edges, threads, |range| {
			over(&spans, edges_of, range).flat_map(|(span, range)| {
				let part = &parts[span.page];
				range.map(|edge| index[*part.get(edge) as usize].load(Ordering::Relaxed))
			})
		})
	};

	// The threads' `parts` of an array, whole, once `value` maps each page's values, which are
	// then at most `most`.
	let packed = |parts: Vec<Packed>, by, most: u32, value: &(dyn Fn(usize, u32) -> u32 + Sync)| {
		let len = parts.iter().map(Packed::len).sum();
		let mut constants = (parts.iter().enumerate())
			.filter(|(_, part)| part.len() > 0)
			.map(|(page, part)| Some(value(page, part.constant()?)));
		if let Some(first) = constants.next().unwrap_or(Some(0))
			&& constants.all(|constant| constant == Some(first))
		{
			return Packed::repeat(first, len);
		}
		drop(constants);
		Packed::gather(len, most, threads, |range| {
			over(&spans, by, range).flat_map(|(span, range)| {
				let part = &parts[span.page];
				range.map(|i| value(span.page, part.get(i)))
			})
		})
	};
	let as_is = |_: usize, value: u32| value;
	let most = |parts: &[Packed]| parts.iter().map(Packed::most).max().unwrap_or(0);

	let (sets, relabeled) = relabel(&pages, &ranks);
	let bound = relabeled.iter().flatten().copied().max().unwrap_or(0);
	let parts = take(&mut pages, |graph| std::mem::replace(&mut graph.labels, Packed::new()));
	let labels = packed(parts, edges_of, bound, &|page, label| relabeled[page][label as usize]);
	let (mut marks, mut steps) = (Vec::new(), Vec::new());
	for property in 0..pages[0].graph.marks.len() {
		let parts = take(&mut pages, |graph| {
			std::mem::replace(&mut graph.marks[property], Packed::new())
		});
		let bound = most(&parts);
		marks.push(packed(parts, states_of, bound, &as_is));
		let parts = take(&mut pages, |graph| {
			std::mem::replace(&mut graph.steps[property], Packed::new())
		});
		let bound = most(&parts);
		steps.push(packed(parts, edges_of, bound, &as_is));
	}
	StateGraph {
		offsets,
		to,
		labels,
		sets,
		strong: ranks.strong,
		marks,
		steps,
	}
}

/// What `take` leaves out of each page's graph.
fn take<T>(pages: &mut [Page], take: impl Fn(&mut StateGraph) -> T) -> Vec<T> {
	pages.iter_mut().map(|page| take(&mut page.graph)).collect()
}

/// How many values a thread takes at once where any number will do.
const BLOCK: usize = 1 << 16;

/// Each `make(i)`, for `i` below `count`, in order, on up to `threads` threads.
pub(super) fn collect<T: Send>(threads: usize, count: usize, make: impl Fn(usize) -> T + Sync) -> Vec<T> {
	let threads = threads.min(count);
	if threads <= 1 {
		return (0..count).map(make).collect();
	}
	let next = AtomicUsize::new(0);
	let work = || {
		std::iter::from_fn(|| Some(next.fetch_add(1, Ordering::Relaxed)).filter(|&i| i < count))
			.map(|i| (i, make(i)))
			.collect::<Vec<_>>()
	};
	let mut made = thread::scope(|scope| {
		let others: Vec<_> = (1..threads).map(|_| scope.spawn(work)).collect();
		let mut made = work();
		for other in others {
			match other.join() {
				Ok(other) => made.extend(other),
				Err(panic) => std::panic::resume_unwind(panic),
			}
		}
		made
	});
	made.sort_unstable_by_key(|&(i, _)| i);
	made.into_iter().map(|(_, value)| value).collect()
}
