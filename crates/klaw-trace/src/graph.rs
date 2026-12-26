//! A small state graph, explored again for the viewer to draw.

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::hash::Hash;

use klaw::{Machine, WalkError};

use crate::source::Cursor;

pub(crate) struct Graph {
	/// Each state's `Debug` text and depth, the initial one first.
	pub(crate) nodes: Vec<(String, usize)>,
	pub(crate) edges: Vec<Edge>,
	/// The node at each step of the path.
	pub(crate) path: Vec<usize>,
}

#[derive(PartialEq)]
pub(crate) struct Edge {
	pub(crate) from: usize,
	pub(crate) to: usize,
	pub(crate) event: String,
}

/// The graph reachable from `init`, with every state of `path`, or `None` past `max` nodes.
///
/// States whose `key` is equal share a node, shown and stepped from as the first of them found, as
/// a search reduced by that key does.
///
/// Like a check, it takes no step out of a state whose invariant is broken or that only a broken
/// step reaches.
pub(crate) fn explore_by<M, K, F>(
	init: &M,
	max: usize,
	key: F,
	path: Option<&mut dyn Cursor<State = M, Event = M::Event>>,
) -> Option<Graph>
where
	M: Machine + fmt::Debug,
	M::Event: PartialEq,
	K: Eq + Hash,
	F: Fn(&M) -> K,
{
	let mut found = Found::new(max, key);
	found.node(init, 0)?;
	let mut queue = vec![(0, init.clone())];
	let mut queued = vec![true];
	let mut broken = Vec::new();
	let mut events = Vec::new();
	let mut at = 0;
	while let Some((from, state)) = queue.get(at).cloned() {
		at = at.saturating_add(1);
		let depth = found.depth(from).saturating_add(1);
		events.clear();
		state.events(&mut events);
		for event in events.drain(..) {
			let text = format!("{event:?}");
			// Only klaw makes a `Step`, so a walk of one event takes it.
			let mut walk = klaw::walk(state.clone());
			let (next, holds) = match walk.step(event) {
				Ok(next) => (next.clone(), true),
				Err(WalkError::Violation(violation)) if !violation.trace().events.is_empty() => {
					(violation.replay().finish(), false)
				}
				Err(_) => continue,
			};
			if !holds {
				broken.push((from, text, next));
				continue;
			}
			let to = found.node(&next, depth)?;
			found.edge(Edge { from, to, event: text });
			queued.resize(found.nodes.len(), false);
			if let Some(queued) = queued.get_mut(to)
				&& !*queued
			{
				*queued = true;
				queue.push((to, next));
			}
		}
	}
	for (from, event, next) in broken {
		let depth = found.depth(from).saturating_add(1);
		let to = found.node(&next, depth)?;
		found.edge(Edge { from, to, event });
	}

	let mut steps = Vec::new();
	if let Some(path) = path {
		let mut from = found.node(path.state()?, 0)?;
		steps.push(from);
		while let Some(taken) = path.step() {
			let depth = found.depth(from).saturating_add(1);
			let to = found.node(taken.after, depth)?;
			let event = format!("{:?}", taken.event);
			let edge = Edge { from, to, event };
			// A search that checks no rules goes on past a broken one.
			found.edge(edge);
			steps.push(to);
			from = to;
		}
	}
	Some(Graph {
		nodes: found.nodes,
		edges: found.edges,
		path: steps,
	})
}

struct Found<K, F> {
	max: usize,
	key: F,
	index: HashMap<K, usize>,
	nodes: Vec<(String, usize)>,
	edges: Vec<Edge>,
	edge_keys: HashSet<(usize, usize, String)>,
}

impl<K: Eq + Hash, F> Found<K, F> {
	fn new(max: usize, key: F) -> Self {
		Self {
			max,
			key,
			index: HashMap::new(),
			nodes: Vec::new(),
			edges: Vec::new(),
			edge_keys: HashSet::new(),
		}
	}

	fn edge(&mut self, edge: Edge) {
		let key = (edge.from, edge.to, edge.event.clone());
		if self.edge_keys.insert(key) {
			self.edges.push(edge);
		}
	}

	fn depth(&self, node: usize) -> usize {
		self.nodes.get(node).map_or(0, |(_, depth)| *depth)
	}

	/// The node of `state`, added at `depth` if it is new, or `None` if that is one too many.
	fn node<M: fmt::Debug>(&mut self, state: &M, depth: usize) -> Option<usize>
	where
		F: Fn(&M) -> K,
	{
		let key = (self.key)(state);
		if let Some(&node) = self.index.get(&key) {
			return Some(node);
		}
		let node = self.nodes.len();
		if node == self.max {
			return None;
		}
		self.nodes.push((format!("{state:?}"), depth));
		self.index.insert(key, node);
		Some(node)
	}
}
