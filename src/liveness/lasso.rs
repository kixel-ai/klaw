//! Finding a lasso that breaks a property among a state graph's fair components.

use std::collections::VecDeque;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering::Relaxed;

use super::fair::{self, Groups, SEARCHED};
use super::flood::{flood, spreads};
use super::graph::StateGraph;
use super::store::Id;

/// A property's form, whose predicates the graph's marks and steps answer.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Form {
	Eventually,
	Settles,
	LeadsTo,
	StepsSettle,
}

impl Form {
	/// Whether its counterexample may pass every state, so every such property shares the
	/// whole graph's fair components.
	pub(super) fn everywhere(self) -> bool {
		matches!(self, Self::Settles | Self::StepsSettle)
	}

	/// Whether a counterexample, once started, may pass a state marked `mark`.
	fn stays(self, mark: u32) -> bool {
		match self {
			Self::Eventually => mark & 1 == 0,
			Self::LeadsTo => mark & 2 == 0,
			Self::Settles | Self::StepsSettle => true,
		}
	}
}

/// What a cycle must pass through to break a property, beyond staying in its region.
#[derive(Clone, Copy)]
enum Need {
	Nothing,
	/// A state whose mark this holds of.
	State(fn(u32) -> bool),
	/// An edge the property's step predicate fails on.
	Edge,
}

/// How a lasso's stem reaches its cycle's component. On equal length, through a trigger,
/// whose cycle needs nothing more.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Stem {
	/// The search's shortest path to a trigger, then the region.
	Triggered,
	/// The search's shortest path, for a cycle that passes a trigger itself.
	Direct,
}

/// A requirement a cycle meets by passing through it.
#[derive(Clone, Copy, PartialEq)]
enum Visit {
	/// A step taking this class.
	Takes(usize),
	/// A state not enabling this class.
	Disables(usize),
	/// What the property needs.
	Needed,
}

/// A counterexample as hops along recorded edges, each the edge's index.
pub(super) struct Path {
	/// The state the stem leaves the search's tree at, reached by its shortest path.
	pub(super) start: u32,
	pub(super) stem: Vec<usize>,
	/// The hops it repeats forever, or `None` where the stem alone breaks the property.
	pub(super) cycle: Option<Vec<usize>>,
}

/// The first state at each distance from the initial one: a breadth-first search visits
/// states in order of distance.
pub(super) struct Levels(Vec<u32>);

impl Levels {
	/// From each state's parent, in visiting order; the initial state is its own.
	pub(super) fn new(parents: impl Iterator<Item = u32>) -> Self {
		let mut levels = vec![0];
		for (state, parent) in (0..).zip(parents).skip(1) {
			if parent >= *levels.last().expect("the initial state") {
				levels.push(state);
			}
		}
		Self(levels)
	}

	pub(super) fn depth(&self, state: u32) -> u32 {
		(self.0.partition_point(|&first| first <= state) - 1) as u32
	}
}

/// The fair components of the whole graph, all of which the initial state reaches.
pub(super) fn everywhere(graph: &StateGraph, threads: usize) -> Groups {
	let mut groups = vec![Some(Id::new(SEARCHED)); graph.len()];
	fair::split(graph, &mut groups, threads);
	groups
}

/// The first edge from `from` to `to`.
fn edge(graph: &StateGraph, from: u32, to: u32) -> usize {
	let mut out = graph.out(from);
	out.find(|&e| graph.to(e) == to).expect("a step in")
}

/// One step past `dist`.
///
/// # Panics
///
/// If that is 2^32 - 1 steps or more, which an [`Id`] cannot hold. A stem may pass a state twice,
/// once on the search's path and once in the region, so it can outgrow the state count.
pub(super) fn farther(dist: Id) -> Id {
	let next = dist.get() + 1;
	assert!(next < u32::MAX, "a stem would take 2^32 - 1 steps or more");
	Id::new(next)
}

/// Shortest stems: the search's shortest path to a start, then hops within a region.
pub(super) struct Stems {
	/// The length of a shortest stem to each state, if any that the search went as far as.
	dist: Vec<Option<Id>>,
	/// The state its last hop leaves, if it hops.
	via: Vec<Option<Id>>,
}

impl Stems {
	/// Breadth first through the states `stays` holds of, joined by each of `starts`, in index
	/// order, once the search's shortest path reaches it. Stops at a nearest state `ends` holds
	/// of, if any, returning it.
	pub(super) fn search(
		graph: &StateGraph,
		levels: &Levels,
		starts: impl Iterator<Item = u32>,
		stays: impl Fn(u32) -> bool,
		ends: impl Fn(u32) -> bool,
	) -> (Self, Option<u32>) {
		let mut dist: Vec<Option<Id>> = vec![None; graph.len()];
		let mut via: Vec<Option<Id>> = vec![None; graph.len()];
		let mut queue: VecDeque<u32> = VecDeque::new();
		let mut seeds = starts.map(|s| (s, levels.depth(s))).peekable();
		let end = loop {
			let next = queue.front().map(|&q| dist[q as usize].expect("queued").get());
			if let Some((s, depth)) = seeds.next_if(|&(_, depth)| next.is_none_or(|next| depth <= next)) {
				if dist[s as usize].is_none() {
					dist[s as usize] = Some(Id::new(depth));
					queue.push_back(s);
				}
				continue;
			}
			let Some(u) = queue.pop_front() else {
				break None;
			};
			if ends(u) {
				break Some(u);
			}
			let through = dist[u as usize].expect("queued");
			for e in graph.out(u) {
				let to = graph.to(e);
				if dist[to as usize].is_none() && stays(to) {
					dist[to as usize] = Some(farther(through));
					via[to as usize] = Some(Id::new(u));
					queue.push_back(to);
				}
			}
		};
		(Self { dist, via }, end)
	}

	/// The start of the stem to `end`, and the edges it hops from there.
	pub(super) fn path(&self, graph: &StateGraph, end: u32) -> (u32, Vec<usize>) {
		let mut start = end;
		let mut stem = Vec::new();
		while let Some(from) = self.via[start as usize] {
			stem.push(edge(graph, from.get(), start));
			start = from.get();
		}
		stem.reverse();
		(start, stem)
	}
}

/// The search for a counterexample to one property.
pub(super) struct Search<'g> {
	pub(super) graph: &'g StateGraph,
	/// The property's index into the graph's marks and steps, and its form.
	pub(super) property: usize,
	pub(super) form: Form,
	pub(super) levels: &'g Levels,
	/// How many threads to go through the graph on, which changes nothing found.
	pub(super) threads: usize,
}

impl Search<'_> {
	fn mark(&self, state: u32) -> u32 {
		self.graph.marks[self.property].get(state as usize)
	}

	/// Whether `edge` keeps the property's step predicate.
	fn keeps(&self, edge: usize) -> bool {
		self.graph.holds(self.property, edge)
	}

	/// Whether a counterexample, once started, may pass `state`.
	pub(super) fn stays(&self, state: u32) -> bool {
		self.form.stays(self.mark(state))
	}

	/// Where a counterexample may start, in index order, which is depth order.
	pub(super) fn starts(&self) -> impl Iterator<Item = u32> {
		let within = match self.form {
			Form::LeadsTo => self.graph.states(),
			_ => 0..1,
		};
		within.filter(|&s| match self.form {
			Form::LeadsTo => self.mark(s) == 1,
			_ => self.stays(s),
		})
	}

	/// A shortest-stemmed lasso, if any breaks the property. `shared` is what [`everywhere`]
	/// returns, which a form that is itself [`everywhere`](Form::everywhere) needs and any
	/// other is quicker with.
	pub(super) fn run(&self, shared: Option<&Groups>) -> Option<Path> {
		if self.form.everywhere() {
			let groups = shared.expect("the whole graph's components");
			let (need, breaks) = match self.form {
				Form::Settles => {
					let need = |mark| mark & 1 == 0;
					(Need::State(need), self.holding(groups, |s| need(self.mark(s))))
				}
				_ => (
					Need::Edge,
					self.holding(groups, |s| {
						self.graph
							.out(s)
							.any(|e| !self.keeps(e) && groups[self.graph.to(e) as usize] == groups[s as usize])
					}),
				),
			};
			let breaks = breaks?;
			// A behavior may pass every state, so the search's own path to the first state of a
			// breaking component, which depth order makes the nearest, is a shortest stem.
			let entry = (self.graph.states())
				.find(|&s| groups[s as usize].is_some_and(|g| breaks[g.get() as usize]))
				.expect("a breaking component");
			return Some(Path {
				start: entry,
				stem: Vec::new(),
				cycle: Some(self.cycle(groups, entry, need)),
			});
		}

		// A fair cycle in the region is in a fair component of the whole graph.
		let fair = |s: u32| shared.is_none_or(|groups| groups[s as usize].is_some());
		if !self.graph.states().any(|s| fair(s) && self.stays(s)) {
			return None;
		}
		let mut groups = self.reached();
		for (s, group) in (0..).zip(&mut groups) {
			if !fair(s) {
				*group = None;
			}
		}
		fair::split(self.graph, &mut groups, self.threads);
		groups.iter().any(Option::is_some).then(|| self.shortest(&groups))
	}

	/// The states a counterexample may pass, grouped as [`SEARCHED`].
	fn reached(&self) -> Groups {
		if spreads(self.graph, self.threads) {
			let words = self.graph.len().div_ceil(64);
			let reached: Vec<_> = (0..words).map(|_| AtomicU64::new(0)).collect();
			// Read first, as most edges hit states reached already.
			let reach = |s: u32| {
				let word = &reached[s as usize >> 6];
				let bit = 1u64 << (s & 63);
				word.load(Relaxed) & bit == 0 && word.fetch_or(bit, Relaxed) & bit == 0
			};
			let starts = self.starts().filter(|&s| reach(s)).collect();
			flood(self.threads, starts, |s, next| {
				let to = self.graph.out(s).map(|e| self.graph.to(e));
				next.extend(to.filter(|&to| self.stays(to) && reach(to)));
			});
			let searched = Id::new(SEARCHED);
			let len = self.graph.len();
			let mut groups = vec![None; len];
			let fill_range = |slice: &mut [Option<Id>], base: usize| {
				let start_word = base >> 6;
				for (wi, chunk) in slice.chunks_mut(64).enumerate() {
					let mut w = reached[start_word + wi].load(Relaxed);
					if w == u64::MAX && chunk.len() == 64 {
						chunk.fill(Some(searched));
					} else {
						while w != 0 {
							let bit = w.trailing_zeros() as usize;
							chunk[bit] = Some(searched);
							w &= w - 1;
						}
					}
				}
			};
			if len >= (1 << 20) {
				let chunk = (len.div_ceil(self.threads.min(8)) + 63) & !63;
				std::thread::scope(|scope| {
					for (i, slice) in groups.chunks_mut(chunk.max(64)).enumerate() {
						let base = i * chunk.max(64);
						scope.spawn(move || fill_range(slice, base));
					}
				});
			} else {
				fill_range(&mut groups, 0);
			}
			return groups;
		}
		let mut groups = vec![None; self.graph.len()];
		let mut open = Vec::new();
		for start in self.starts() {
			if groups[start as usize].is_some() {
				continue;
			}
			groups[start as usize] = Some(Id::new(SEARCHED));
			open.push(start);
			while let Some(s) = open.pop() {
				for e in self.graph.out(s) {
					let to = self.graph.to(e);
					if groups[to as usize].is_none() && self.stays(to) {
						groups[to as usize] = Some(Id::new(SEARCHED));
						open.push(to);
					}
				}
			}
		}
		groups
	}

	/// Which groups have a state `holds` holds of, if any does.
	fn holding(&self, groups: &Groups, holds: impl Fn(u32) -> bool) -> Option<Vec<bool>> {
		let mut found = Vec::new();
		for (s, group) in (0..).zip(groups) {
			if let Some(group) = group
				&& holds(s)
			{
				if found.is_empty() {
					// At most one group a state, and the first.
					found = vec![false; groups.len() + 1];
				}
				found[group.get() as usize] = true;
			}
		}
		(!found.is_empty()).then_some(found)
	}

	/// The lasso with the shortest stem into any of `groups`, the fair components of the states a
	/// counterexample may pass, of which there is one. Not for a form that may pass
	/// [`everywhere`](Form::everywhere).
	fn shortest(&self, groups: &Groups) -> Path {
		let graph = self.graph;
		let fair = |s: u32| groups[s as usize].is_some();
		let (stems, _) = Stems::search(graph, self.levels, self.starts(), |s| self.stays(s), fair);
		// The search stopped at a nearest state, having given every other as near its distance.
		let mut best = (graph.states().filter(|&s| fair(s)))
			.filter_map(|s| Some((stems.dist[s as usize]?.get(), Stem::Triggered, s)))
			.min()
			.expect("a counterexample reaches one");
		// A cycle may pass the trigger itself, which every later state leaves unanswered, so a
		// component holding one is reached by any shortest path. Each such component is here:
		// its trigger is a start, from which the region reaches all of it.
		if self.form == Form::LeadsTo
			&& let Some(triggers) = self.holding(groups, |s| self.mark(s) & 1 == 1)
		{
			// Depths ascend with the index, so the first state is the nearest.
			let entry = graph
				.states()
				.find(|&s| groups[s as usize].is_some_and(|g| triggers[g.get() as usize]));
			best = entry
				.map(|s| (self.levels.depth(s), Stem::Direct, s))
				.into_iter()
				.fold(best, Ord::min);
		}

		let (_, how, entry) = best;
		let ((start, stem), need) = match how {
			Stem::Triggered => (stems.path(graph, entry), Need::Nothing),
			Stem::Direct => ((entry, Vec::new()), Need::State(|mark| mark & 1 == 1)),
		};
		drop(stems);
		Path {
			start,
			stem,
			cycle: Some(self.cycle(groups, entry, need)),
		}
	}

	/// A cycle from `entry` through its fair component that meets every requirement: a step
	/// of each fair class taken inside, a state disabling each weakly fair class enabled
	/// somewhere inside but never taken there, and what the property needs.
	fn cycle(&self, groups: &Groups, entry: u32, need: Need) -> Vec<usize> {
		let graph = self.graph;
		let inside = |s: u32| groups[s as usize] == groups[entry as usize];
		let members: Vec<u32> = graph.states().filter(|&s| inside(s)).collect();
		let mut taken = vec![false; graph.strong.len()];
		let mut enabled = vec![false; graph.strong.len()];
		for &s in &members {
			for e in graph.out(s) {
				for c in graph.classes(e) {
					enabled[c] = true;
					taken[c] |= inside(graph.to(e));
				}
			}
		}
		// In class order, not a map's, so a run is reproducible.
		let mut todo: Vec<Visit> = (0..graph.strong.len())
			.filter_map(|c| match (taken[c], enabled[c]) {
				(true, _) => Some(Visit::Takes(c)),
				// Only weak classes are left enabled but untaken in a fair component.
				(false, true) => Some(Visit::Disables(c)),
				(false, false) => None,
			})
			.collect();
		if !matches!(need, Need::Nothing) {
			todo.push(Visit::Needed);
		}

		let at_state = |s: u32, v: Visit| match v {
			Visit::Disables(c) => !graph.enables(s, c),
			Visit::Needed => matches!(need, Need::State(holds) if holds(self.mark(s))),
			Visit::Takes(_) => false,
		};
		let at_edge = |e: usize, v: Visit| match v {
			Visit::Takes(c) => graph.takes(e, c),
			Visit::Needed => matches!(need, Need::Edge) && !self.keeps(e),
			Visit::Disables(_) => false,
		};

		let mut cycle = Vec::new();
		let mut at = entry;
		todo.retain(|&v| !at_state(at, v));
		let mut parent: Vec<Option<Id>> = vec![None; groups.len()];
		while !(todo.is_empty() && at == entry) {
			// Breadth first from `at` to the nearest state or step meeting something left, or
			// back to `entry` once nothing is.
			for &s in &members {
				parent[s as usize] = None;
			}
			let mut queue = VecDeque::from([at]);
			let mut end = None;
			'search: while let Some(u) = queue.pop_front() {
				let done = if todo.is_empty() {
					u == entry
				} else {
					todo.iter().any(|&v| at_state(u, v))
				};
				if u != at && done {
					end = Some((u, None));
					break;
				}
				for e in graph.out(u) {
					let to = graph.to(e);
					if !inside(to) {
						continue;
					}
					if todo.iter().any(|&v| at_edge(e, v)) {
						end = Some((u, Some(e)));
						break 'search;
					}
					if to != at && parent[to as usize].is_none() {
						parent[to as usize] = Some(Id::new(u));
						queue.push_back(to);
					}
				}
			}
			let (mut s, last) = end.expect("a fair component is strongly connected and meets every requirement");
			let mut states = vec![s];
			let mut hops = Vec::new();
			while s != at {
				let from = parent[s as usize].expect("on the search's path").get();
				hops.push(edge(graph, from, s));
				states.push(from);
				s = from;
			}
			hops.reverse();
			states.reverse();
			if let Some(e) = last {
				hops.push(e);
				states.push(graph.to(e));
			}
			todo.retain(|&v| !states.iter().any(|&s| at_state(s, v)) && !hops.iter().any(|&e| at_edge(e, v)));
			at = *states.last().expect("the state it left");
			cycle.append(&mut hops);
		}
		cycle
	}
}
