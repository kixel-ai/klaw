//! The state graphs klaw.kixel.me draws of `examples/job_cancel.rs`, checked against klaw's own
//! search. `site/build.py` runs [`export_json`] to read them.

use std::collections::HashMap;

use klaw::{Bound, Error, Machine, checker};

#[expect(dead_code, reason = "the example's `main` runs only as an example")]
#[path = "../examples/job_cancel.rs"]
mod job_cancel;

use job_cancel::{Event, Job, check};

/// The fields that are set, which label the state in the drawn graph.
fn flags<const FIXED: bool>(job: &Job<FIXED>) -> Vec<&'static str> {
	[
		(job.running, "running"),
		(job.cancel_req, "cancel_req"),
		(job.canceled, "canceled"),
		(job.completed, "completed"),
	]
	.into_iter()
	.filter_map(|(set, name)| set.then_some(name))
	.collect()
}

struct Node<const FIXED: bool> {
	state: Job<FIXED>,
	depth: usize,
	/// The edge that first reached this state, or `None` for the initial state.
	parent: Option<usize>,
	quiet: bool,
}

struct Edge {
	from: usize,
	to: usize,
	event: Event,
	/// Whether an earlier edge had already reached `to`.
	joins: bool,
}

/// Every reachable state and step. klaw keeps no graph, so this searches the same machine again,
/// and [`graph_matches_klaw`] checks it against klaw's own counts and trace.
struct Graph<const FIXED: bool> {
	nodes: Vec<Node<FIXED>>,
	edges: Vec<Edge>,
}

impl<const FIXED: bool> Graph<FIXED> {
	fn new() -> Self {
		let init = Job::default();
		let mut index = HashMap::from([(init.clone(), 0)]);
		let mut graph = Self {
			nodes: vec![Node {
				state: init,
				depth: 0,
				parent: None,
				quiet: false,
			}],
			edges: Vec::new(),
		};
		let mut from = 0;
		while from < graph.nodes.len() {
			let (state, depth) = (graph.nodes[from].state.clone(), graph.nodes[from].depth);
			let mut events = Vec::new();
			state.events(&mut events);
			let steps = graph.edges.len();
			for event in events {
				let Ok(next) = state.next(event) else {
					continue;
				};
				let new = graph.nodes.len();
				let to = *index.entry(next.clone()).or_insert(new);
				if to == new {
					graph.nodes.push(Node {
						state: next,
						depth: depth + 1,
						parent: Some(graph.edges.len()),
						quiet: false,
					});
				}
				graph.edges.push(Edge {
					from,
					to,
					event,
					joins: to != new,
				});
			}
			graph.nodes[from].quiet = graph.edges.len() == steps;
			from += 1;
		}
		graph
	}

	fn depth(&self) -> usize {
		self.nodes.iter().map(|node| node.depth).max().unwrap_or(0)
	}

	fn quiet(&self) -> usize {
		self.nodes.iter().filter(|node| node.quiet).count()
	}

	/// The first broken rule in breadth-first order, and the edges of a shortest path to it.
	fn violation(&self) -> Option<(&'static str, Vec<usize>)> {
		let (mut at, rule) = self
			.nodes
			.iter()
			.enumerate()
			.find_map(|(i, node)| Some((i, node.state.invariant().err()?)))?;
		let mut path = Vec::new();
		while let Some(edge) = self.nodes[at].parent {
			path.push(edge);
			at = self.edges[edge].from;
		}
		path.reverse();
		Some((rule, path))
	}

	/// Every string here is a Rust identifier, whose `Debug` output is also valid JSON.
	fn json(&self) -> String {
		let nodes: Vec<_> = self
			.nodes
			.iter()
			.map(|node| format!(r#"{{"depth":{},"flags":{:?}}}"#, node.depth, flags(&node.state)))
			.collect();
		let edges: Vec<_> = self
			.edges
			.iter()
			.map(|edge| {
				format!(
					r#"{{"from":{},"to":{},"event":"{:?}","joins":{}}}"#,
					edge.from, edge.to, edge.event, edge.joins
				)
			})
			.collect();
		let violation = self.violation().map_or("null".into(), |(rule, path)| {
			format!(r#"{{"rule":{rule:?},"path":{path:?}}}"#)
		});
		format!(
			r#"{{"nodes":[{}],"edges":[{}],"violation":{violation}}}"#,
			nodes.join(","),
			edges.join(",")
		)
	}
}

#[test]
fn graph_matches_klaw() {
	let violation = check::<false>().unwrap_err().into_violation().unwrap();
	let broken = Graph::<false>::new();
	let (rule, path) = broken.violation().expect("klaw found one");
	assert_eq!(rule, violation.rule);
	let events: Vec<_> = path.iter().map(|&edge| broken.edges[edge].event).collect();
	assert_eq!(events, violation.trace().events);
	let last = &broken.nodes[broken.edges[*path.last().unwrap()].to];
	assert_eq!(last.state, violation.trace().replay().finish());
	assert_eq!(flags(&last.state), ["cancel_req", "canceled", "completed"]);
	assert_eq!((broken.nodes.len(), broken.depth()), (9, 4));
	// A violation carries no counts, so bound the search: klaw needs all 9 states to find it.
	let bounded = |states| checker(Job::<false>::default()).max_states(states).check();
	assert_eq!(bounded(9).unwrap_err().rule(), Some(rule));
	let Err(Error::Exceeded(exceeded)) = bounded(8) else {
		panic!("klaw found the violation within 8 states");
	};
	assert_eq!(exceeded.bound, Bound::States(8));
	assert_eq!(exceeded.levels, [1, 2, 3, 2]);

	let stats = check::<true>().unwrap().stats;
	assert_eq!(
		(stats.distinct, stats.generated, stats.depth, stats.quiet),
		(8, 10, 3, 2)
	);
	let fixed = Graph::<true>::new();
	assert!(fixed.violation().is_none());
	assert_eq!(
		(fixed.nodes.len(), fixed.edges.len(), fixed.depth(), fixed.quiet()),
		(stats.distinct, stats.generated, stats.depth, stats.quiet)
	);
	assert_eq!(fixed.edges.iter().filter(|edge| edge.joins).count(), 3);
}

/// Writes both graphs to the path in `KLAW_SITE_GRAPH_OUT`.
#[test]
#[ignore = "run by site/build.py"]
fn export_json() {
	// Never publish a graph that klaw disagrees with.
	graph_matches_klaw();
	let out = std::env::var_os("KLAW_SITE_GRAPH_OUT").expect("KLAW_SITE_GRAPH_OUT names the file to write");
	let (broken, fixed) = (Graph::<false>::new().json(), Graph::<true>::new().json());
	std::fs::write(out, format!(r#"{{"broken":{broken},"fixed":{fixed}}}"#)).unwrap();
}
