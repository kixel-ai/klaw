//! Check a job that can complete after it was canceled, then the same job with the fix.
//!
//! The "How it works" section of <https://klaw.kixel.me> shows this file: `site/build.py` copies
//! the code between the `site:start` and `site:end` markers and draws the graphs `--json` prints.
//!
//! Run with `cargo run --example job_cancel`.

use std::collections::HashMap;

use klaw::{Bound, Disabled, Error, Machine, Report, Step, Trace, checker};

use Event::{Complete, ConfirmCancel, RequestCancel, Start};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Event {
	Start,
	RequestCancel,
	ConfirmCancel,
	Complete,
}

// site:start
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
struct Job<const FIXED: bool> {
	running: bool,
	cancel_req: bool,
	canceled: bool,
	completed: bool,
}

impl<const FIXED: bool> Job<FIXED> {
	fn next(&self, event: Event) -> Result<Self, Disabled> {
		let mut job = self.clone();
		match event {
			Start if !job.running && !job.ended() => job.running = true,
			RequestCancel if !job.cancel_req => job.cancel_req = true,
			ConfirmCancel if job.cancel_req && !job.ended() => job.canceled = true,
			Complete if job.running => {
				job.running = false;
				// The fix skips this for a canceled job.
				if !FIXED || !job.canceled {
					job.completed = true;
				}
			}
			_ => return Err(Disabled),
		}
		Ok(job)
	}
}

impl<const FIXED: bool> Machine for Job<FIXED> {
	type Event = Event;

	fn events(&self, out: &mut Vec<Event>) {
		out.extend([Start, RequestCancel, ConfirmCancel, Complete]);
	}

	fn step(&self, event: Event, cx: &mut Step<'_, Self>) -> Result<(), Disabled> {
		cx.replace(self.next(event)?);
		Ok(())
	}

	fn invariant(&self) -> Result<(), &'static str> {
		if self.completed && self.canceled {
			return Err("CompletedAfterCancel");
		}
		Ok(())
	}

	fn quiet(&self) -> Result<(), &'static str> {
		if self.running || !self.ended() {
			return Err("Deadlock");
		}
		Ok(())
	}
}

fn check<const FIXED: bool>() -> Result<Report<'static, Job<FIXED>>, Error<Trace<Job<FIXED>>>> {
	checker(Job::default()).audit().check()
}
// site:end

impl<const FIXED: bool> Job<FIXED> {
	fn ended(&self) -> bool {
		self.completed || self.canceled
	}

	/// The fields that are set, which label the state in the drawn graph.
	fn flags(&self) -> Vec<&'static str> {
		[
			(self.running, "running"),
			(self.cancel_req, "cancel_req"),
			(self.canceled, "canceled"),
			(self.completed, "completed"),
		]
		.into_iter()
		.filter_map(|(set, name)| set.then_some(name))
		.collect()
	}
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
/// and [`main`] checks it against klaw's own counts and trace.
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
			.map(|node| format!(r#"{{"depth":{},"flags":{:?}}}"#, node.depth, node.state.flags()))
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

fn main() -> Result<(), Box<dyn std::error::Error>> {
	let json = match std::env::args().skip(1).collect::<Vec<_>>().as_slice() {
		[] => false,
		[arg] if arg == "--json" => true,
		args => return Err(format!("expected no argument or --json, got {args:?}").into()),
	};

	// Without the fix, klaw returns a shortest trace to a job both canceled and completed.
	let violation = check::<false>()
		.expect_err("the job completes after it was canceled")
		.into_violation()
		.expect("the search is unbounded");
	assert_eq!(violation.rule, "CompletedAfterCancel");
	assert_eq!(
		violation.trace().events,
		[Start, RequestCancel, ConfirmCancel, Complete]
	);
	assert_eq!(
		violation.trace().replay().finish().flags(),
		["cancel_req", "canceled", "completed"]
	);

	let broken = Graph::<false>::new();
	let (rule, path) = broken.violation().expect("klaw found one");
	assert_eq!(rule, violation.rule);
	let events: Vec<_> = path.iter().map(|&edge| broken.edges[edge].event).collect();
	assert_eq!(events, violation.trace().events);
	assert_eq!((broken.nodes.len(), broken.depth()), (9, 4));
	// A violation carries no counts, so bound the search: klaw needs all 9 states to find it.
	let bounded = |states| checker(Job::<false>::default()).max_states(states).check();
	assert_eq!(bounded(9).unwrap_err().rule(), Some(rule));
	let Err(Error::Exceeded(exceeded)) = bounded(8) else {
		panic!("klaw found the violation within 8 states");
	};
	assert_eq!(exceeded.bound, Bound::States(8));
	assert_eq!(exceeded.levels, [1, 2, 3, 2]);

	// With the fix, every order of the events passes.
	let stats = check::<true>()?.stats;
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

	if json {
		println!(r#"{{"broken":{},"fixed":{}}}"#, broken.json(), fixed.json());
	} else {
		println!("broken: {violation}");
		println!("fixed: every rule holds in all {} states", stats.distinct);
	}
	Ok(())
}
