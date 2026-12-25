//! The fair components of a state graph: the sets of states a fair behavior can stay in
//! forever, visiting each infinitely often.

use std::sync::atomic::AtomicU32;
use std::sync::atomic::Ordering::Relaxed;

use super::flood::{blocks, flood, spreads};
use super::graph::StateGraph;
use super::store::Id;

/// Each state's group: the component, or the set awaiting a split, it is in, or none once no
/// fair cycle in the searched states passes it.
pub(super) type Groups = Vec<Option<Id>>;

/// The group of every state to search, before any is split.
pub(super) const SEARCHED: u32 = 0;

/// Split the states grouped as [`SEARCHED`] into their fair components, each its own group,
/// ungrouping the rest, on up to `threads` threads. The components are the same on any number, but
/// not how their groups are numbered.
pub(super) fn split(graph: &StateGraph, groups: &mut Groups, threads: usize) {
	let mut split = Split {
		graph,
		groups,
		last: SEARCHED,
		tally: Tally::new(graph.strong.len()),
	};
	let searched = Some(Id::new(SEARCHED));

	let left;
	let index;
	if spreads(graph, threads) {
		// The entered first, as threads can peel those in any order.
		let counts = peel(graph, split.groups, threads);
		if split.number(&counts) == 0 {
			return;
		}
		left = split.ends();
		index = counts.into_iter().map(AtomicU32::into_inner).collect();
	} else {
		let ended = split.ends();
		if ended == 0 {
			return;
		}
		(left, index) = split.starts(ended);
	}
	if left == 0 {
		return;
	}

	let mut set = Vec::with_capacity(left);
	set.extend(graph.states().filter(|&s| split.groups[s as usize] == searched));
	let mut tarjan = Tarjan {
		index,
		stack: Vec::new(),
		calls: Vec::new(),
	};
	let mut work = vec![set];
	while let Some(set) = work.pop() {
		tarjan.run(graph, set, &mut split, &mut work);
	}
}

/// The count of a state not to peel, as it saturated: Tarjan's algorithm settles it instead.
const STUCK: u32 = u32::MAX - 1;

/// The count [`peel`] leaves of a state it peeled that is fair alone. It leaves zero of any other
/// it peeled.
const FAIR: u32 = u32::MAX;

/// Peel every searched state no searched step enters once those before it are peeled, returning a
/// count for each: [`FAIR`] or zero if peeled, else how many steps enter it yet, up to [`STUCK`].
/// Which are peeled depends on no order, so the threads take each level of them in any.
fn peel(graph: &StateGraph, groups: &Groups, threads: usize) -> Vec<AtomicU32> {
	let searched = |s: u32| groups[s as usize] == Some(Id::new(SEARCHED));
	let counts: Vec<_> = (0..graph.len()).map(|_| AtomicU32::new(0)).collect();
	blocks(threads, graph.len(), |range| {
		for s in range.map(|s| s as u32).filter(|&s| searched(s)) {
			for to in graph.out(s).map(|e| graph.to(e)).filter(|&to| searched(to)) {
				let count = &counts[to as usize];
				let mut n = count.load(Relaxed);
				while n < STUCK
					&& let Err(now) = count.compare_exchange_weak(n, n + 1, Relaxed, Relaxed)
				{
					n = now;
				}
			}
		}
	});
	let first = blocks(threads, graph.len(), |range| {
		range
			.map(|s| s as u32)
			.filter(|&s| searched(s) && counts[s as usize].load(Relaxed) == 0)
			.collect::<Vec<_>>()
	});
	flood(threads, first.concat(), |s, next| {
		// No step enters it any more, so no other thread reads its count.
		if alone(graph, s) {
			counts[s as usize].store(FAIR, Relaxed);
		}
		for to in graph.out(s).map(|e| graph.to(e)).filter(|&to| searched(to)) {
			let count = &counts[to as usize];
			// None is added to by now, so none becomes stuck after it is read.
			if count.load(Relaxed) != STUCK && count.fetch_sub(1, Relaxed) == 1 {
				next.push(to);
			}
		}
	});
	counts
}

/// Whether a component of `state` alone, that no step leads back into, is fair: it enables no class.
fn alone(graph: &StateGraph, state: u32) -> bool {
	graph.out(state).all(|e| !graph.has_classes(e))
}

struct Split<'g> {
	graph: &'g StateGraph,
	groups: &'g mut Groups,
	/// The last group made. A split drops a state from every later component, so there are at
	/// most as many components as states, and each takes a group.
	last: u32,
	tally: Tally,
}

impl Split<'_> {
	fn fresh(&mut self) -> Id {
		self.last += 1;
		Id::new(self.last)
	}

	/// Settle a component of one state that no step leads back into.
	fn alone(&mut self, state: u32) {
		let fair = alone(self.graph, state);
		self.groups[state as usize] = fair.then(|| self.fresh());
	}

	fn searched(&self, state: u32) -> bool {
		self.groups[state as usize] == Some(Id::new(SEARCHED))
	}

	/// Settle the states [`peel`] left `counts` of, in index order so that no schedule shows,
	/// returning how many are left to search.
	fn number(&mut self, counts: &[AtomicU32]) -> usize {
		let mut left = 0;
		for (s, count) in (0..).zip(counts) {
			if self.searched(s) {
				match count.load(Relaxed) {
					FAIR => self.groups[s as usize] = Some(self.fresh()),
					0 => self.groups[s as usize] = None,
					_ => left += 1,
				}
			}
		}
		left
	}

	/// Settle states no searched step leaves, each a component alone, returning how many are left
	/// to search. Steps mostly lead to later states, so going backward each state's successors are
	/// mostly settled before it.
	fn ends(&mut self) -> usize {
		let graph = self.graph;
		let mut left = 0;
		for s in graph.states().rev() {
			if !self.searched(s) {
				continue;
			}
			if graph.out(s).any(|e| self.searched(graph.to(e))) {
				left += 1;
			} else {
				self.alone(s);
			}
		}
		left
	}

	/// Settle, of the `left` to search, every state no searched step enters once those before it
	/// are settled, returning how many are left and what is left of the counts, to reuse.
	fn starts(&mut self, mut left: usize) -> (usize, Vec<u32>) {
		let graph = self.graph;
		// A count that saturates never reaches zero, leaving its state to Tarjan's algorithm.
		let mut counts = vec![0u32; graph.len()];
		for s in graph.states().filter(|&s| self.searched(s)) {
			for e in graph.out(s) {
				let to = graph.to(e) as usize;
				counts[to] = counts[to].saturating_add(1);
			}
		}
		let mut stack: Vec<u32> = graph
			.states()
			.filter(|&s| self.searched(s) && counts[s as usize] == 0)
			.collect();
		while let Some(s) = stack.pop() {
			self.alone(s);
			left -= 1;
			for e in graph.out(s) {
				let to = graph.to(e);
				if self.searched(to) && counts[to as usize] != u32::MAX {
					counts[to as usize] -= 1;
					if counts[to as usize] == 0 {
						stack.push(to);
					}
				}
			}
		}
		(left, counts)
	}

	/// Settle a component, or return what remains of it to split again.
	fn settle(&mut self, component: &[u32]) -> Option<Vec<u32>> {
		let graph = self.graph;
		if let &[state] = component
			&& graph.out(state).all(|e| graph.to(e) != state)
		{
			self.alone(state);
			return None;
		}
		let group = self.fresh();
		for &s in component {
			self.groups[s as usize] = Some(group);
		}
		self.tally.count(graph, component, group, self.groups);
		let starved = self.tally.starve(&graph.strong, component.len());
		let rest = match starved {
			Starved::Nothing => None,
			Starved::Weak => {
				// Every subcycle starves the class too.
				for &s in component {
					self.groups[s as usize] = None;
				}
				None
			}
			Starved::Strong => {
				// No fair cycle passes a state enabling a starved strong class; split the rest.
				let starved = &self.tally.starved;
				let mut rest = Vec::new();
				for &s in component {
					if graph.out(s).any(|e| graph.classes(e).any(|c| starved[c])) {
						self.groups[s as usize] = None;
					} else {
						rest.push(s);
					}
				}
				(!rest.is_empty()).then_some(rest)
			}
		};
		self.tally.clear();
		rest
	}
}

/// The classes a component enables but never takes inside, if one rules a fair cycle through
/// some of its states out.
enum Starved {
	Nothing,
	/// A weakly fair one, enabled in every state.
	Weak,
	/// Strongly fair ones alone, marked in [`Tally::starved`].
	Strong,
}

/// Per class, what one component's states and internal steps show.
struct Tally {
	/// States enabling it.
	enabled: Vec<usize>,
	/// Whether a step inside takes it.
	taken: Vec<bool>,
	/// The last state counted as enabling it.
	last: Vec<Option<Id>>,
	/// Whether it is strongly fair and starved.
	starved: Vec<bool>,
	/// The classes seen, to clear.
	touched: Vec<usize>,
}

impl Tally {
	fn new(classes: usize) -> Self {
		Self {
			enabled: vec![0; classes],
			taken: vec![false; classes],
			last: vec![None; classes],
			starved: vec![false; classes],
			touched: Vec::new(),
		}
	}

	fn count(&mut self, graph: &StateGraph, component: &[u32], group: Id, groups: &Groups) {
		for &s in component {
			let state = Some(Id::new(s));
			for e in graph.out(s) {
				for c in graph.classes(e) {
					if self.last[c].is_none() {
						self.touched.push(c);
					}
					if self.last[c] != state {
						self.last[c] = state;
						self.enabled[c] += 1;
					}
					if !self.taken[c] {
						self.taken[c] = groups[graph.to(e) as usize] == Some(group);
					}
				}
			}
		}
	}

	fn starve(&mut self, strong: &[bool], states: usize) -> Starved {
		let mut found = Starved::Nothing;
		for &c in &self.touched {
			if self.taken[c] {
				continue;
			}
			if strong[c] {
				self.starved[c] = true;
				found = Starved::Strong;
			} else if self.enabled[c] == states {
				return Starved::Weak;
			}
		}
		found
	}

	fn clear(&mut self) {
		for c in self.touched.drain(..) {
			self.enabled[c] = 0;
			self.taken[c] = false;
			self.last[c] = None;
			self.starved[c] = false;
		}
	}
}

/// Tarjan's strongly connected components, iteratively, over one group's states, in Pearce's
/// form: one number a state, and only finished states on the stack.
struct Tarjan {
	/// The least number, from one, of an unsettled state each opened state is known to reach;
	/// zero before it is opened.
	index: Vec<u32>,
	/// Finished states whose component is still open.
	stack: Vec<u32>,
	calls: Vec<Call>,
}

/// An open state.
struct Call {
	state: u32,
	/// Whether it may yet be the first of its component opened.
	root: bool,
	/// Its next edge to follow.
	edge: usize,
}

impl Tarjan {
	/// Settle each component of `set`, whose states are all the ones in their group, along
	/// edges inside it, adding what to split again to `work`.
	fn run(&mut self, graph: &StateGraph, set: Vec<u32>, split: &mut Split<'_>, work: &mut Vec<Vec<u32>>) {
		let id = split.groups[set[0] as usize];
		for &s in &set {
			self.index[s as usize] = 0;
		}
		let mut opened = 0;
		for &first in &set {
			// Settled with a component already.
			if self.index[first as usize] != 0 {
				continue;
			}
			opened += 1;
			self.index[first as usize] = opened;
			let mut call = Call::new(graph, first);
			'call: loop {
				let v = call.state as usize;
				let end = graph.out(call.state).end;
				while call.edge < end {
					let w = graph.to(call.edge);
					call.edge += 1;
					// A settled component's states have left the group.
					if split.groups[w as usize] != id {
						continue;
					}
					if self.index[w as usize] == 0 {
						opened += 1;
						self.index[w as usize] = opened;
						self.calls.push(std::mem::replace(&mut call, Call::new(graph, w)));
						continue 'call;
					}
					if self.index[w as usize] < self.index[v] {
						self.index[v] = self.index[w as usize];
						call.root = false;
					}
				}
				self.stack.push(call.state);
				if call.root {
					// The component is `v` and the finished states numbered since it opened.
					let least = self.index[v];
					let below = self.stack[..self.stack.len() - 1]
						.iter()
						.rposition(|&w| self.index[w as usize] < least);
					let begin = below.map_or(0, |i| i + 1);
					work.extend(split.settle(&self.stack[begin..]));
					self.stack.truncate(begin);
				}
				let Some(mut parent) = self.calls.pop() else {
					break;
				};
				let u = parent.state as usize;
				if !call.root && self.index[v] < self.index[u] {
					self.index[u] = self.index[v];
					parent.root = false;
				}
				call = parent;
			}
		}
	}
}

impl Call {
	fn new(graph: &StateGraph, state: u32) -> Self {
		Self {
			state,
			root: true,
			edge: graph.out(state).start,
		}
	}
}
