//! Send each graph to the native Rattle checker. Compare complete lines so even
//! one extra event, missing output or reordered witness identifies its input.
use std::fmt::Write as _;
use std::io::Write as _;
use std::process::{Command, Stdio};
use std::sync::Arc;

use klaw::{Error, Exceeded, Machine, Report, Stats, Trace, Violation, checker};
use safety::{Limits, Shape, Walk, cover};

#[path = "common/safety.rs"]
pub mod safety;
#[path = "common/schedule.rs"]
pub mod schedule;

#[derive(Default)]
struct Cases {
	input: String,
	expected: Vec<String>,
}

impl Cases {
	fn push(&mut self, input: &str, expected: String) {
		writeln!(self.input, "{input}").unwrap();
		self.expected.push(expected);
	}

	fn compare(self) {
		assert!(!self.expected.is_empty());
		let mut child = Command::new(".tmp/proofs/klaw_parity")
			.stdin(Stdio::piped())
			.stdout(Stdio::piped())
			.spawn()
			.expect("run just rattle-parity to build the executable");
		child.stdin.take().unwrap().write_all(self.input.as_bytes()).unwrap();
		let output = child.wait_with_output().unwrap();
		assert!(output.status.success(), "Rattle exited with {}", output.status);
		let text = String::from_utf8(output.stdout).unwrap();
		let mut lines = text.lines();
		for (request, expected) in self.input.lines().zip(&self.expected) {
			assert_eq!(lines.next(), Some(expected.as_str()), "{request}");
		}
		assert_eq!(lines.next(), None, "unexpected extra result");
		eprintln!("{} requests matched", self.expected.len());
	}
}

trait Node: Machine + std::fmt::Debug {
	fn position(&self) -> (u8, u8);
}

impl Node for Walk {
	fn position(&self) -> (u8, u8) {
		(self.at, self.copy)
	}
}

impl Node for schedule::At {
	fn position(&self) -> (u8, u8) {
		(self.node, 0)
	}
}

fn stats(s: Stats) -> String {
	format!(
		" {} {} {} {} {} {}",
		s.distinct, s.generated, s.depth, s.queue, s.refused, s.quiet
	)
}

fn trace<M: Node>(path: &Trace<M>) -> String {
	let mut out = format!(" {:?} {}", path.events, path.init.position().0);
	let mut replay = path.replay();
	while let Some(e) = replay.step() {
		let (at, copy) = replay.state().position();
		write!(out, " {e:?}>{at}/{copy}{:?}", replay.outputs()).unwrap();
	}
	out
}

fn violation<M: Node>(v: &Violation<Trace<M>>) -> String {
	format!(
		" VIOLATION {:?} {}{}{}",
		v.kind,
		v.rule,
		v.stats.map(stats).unwrap_or_default(),
		trace(v.trace())
	)
}

fn exceeded<M: Node>(e: &Exceeded<Trace<M>>) -> String {
	format!(
		" EXCEEDED {:?} {:?}{}{}",
		e.bound,
		e.levels,
		stats(e.stats),
		trace(&e.trace)
	)
}

fn check<M: Node>(result: Result<Report<'_, M>, Error<Trace<M>>>) -> String {
	match result {
		Ok(r) => {
			let mut out = format!(" PASS{}", stats(r.stats));
			for w in r.witnesses() {
				write!(out, " {}{}", w.name, trace(&w.path)).unwrap();
			}
			out
		}
		Err(Error::Violation(v)) => violation(&v),
		Err(Error::Exceeded(e)) => exceeded(&e),
		Err(Error::Uncovered(u)) => {
			let mut out = format!(" UNCOVERED {:?}{}", u.missing, stats(u.stats));
			for r in u.reached {
				write!(out, " {}@{}", r.name, r.depth).unwrap();
			}
			out
		}
		Err(e) => panic!("{e}"),
	}
}

fn find<M: Node>(result: Result<Option<Trace<M>>, Box<Exceeded<Trace<M>>>>) -> String {
	match result {
		Ok(Some(path)) => format!(" FOUND{}", trace(&path)),
		Ok(None) => " NONE".into(),
		Err(e) => exceeded(&e),
	}
}

fn searches(cases: &mut Cases, graph: &Arc<safety::Graph>, shape: Shape, limits: Limits, coverage: bool) {
	let bound = |n: Option<usize>| n.map_or("-".to_owned(), |n| n.to_string());
	let mut args = format!(
		"{shape:?} {} {}|search {} {} {} {} {}",
		bound(limits.states),
		bound(limits.depth),
		graph.invariant,
		graph.quiet,
		graph.goal,
		graph.flips,
		graph.idle
	);
	for (from, to, tag) in &graph.edges {
		write!(args, " {from} {to} {tag} true {} {}", graph.step, graph.transition).unwrap();
	}
	let mut ask = |mode: &str, expected| cases.push(&format!("{mode} {args}"), expected);
	let make = || {
		let mut c = checker(Walk::new(graph));
		if let Some(n) = limits.states {
			c = c.max_states(n);
		}
		if let Some(d) = limits.depth {
			c = c.max_depth(d);
		}
		c
	};
	macro_rules! run {
		($builder:expr) => {{
			if coverage {
				let modes = ["coverage", "coverage_quiet", "coverage_back", "coverage_step"];
				for (mode, names) in modes.into_iter().zip(safety::SETS) {
					ask(mode, check(cover!($builder, names).check()));
				}
			} else {
				let [state, quiet, step] = safety::NEVER;
				let goal = |s: &Walk| safety::bit(s.graph.goal, s.at);
				ask("check", check($builder.check()));
				ask(
					"never",
					check(
						$builder
							.cover(state, |_| false)
							.cover_quiet(quiet, |_| false)
							.cover_step(step, |_, _, _| false)
							.check(),
					),
				);
				ask("find", find($builder.find(goal)));
				ask("find_quiet", find($builder.find_quiet(goal)));
				ask(
					"find_step",
					find($builder.find_step(|s, e, _| s.edge(*e).is_some_and(|(i, _)| s.graph.step_goal(i)))),
				);
			}
		}};
	}
	match shape {
		Shape::Plain => run!(make()),
		Shape::Mirrored => run!(make().canonical(|s| s.at)),
		Shape::Idling => run!(make().quotient(|s| s.at)),
	}
}

fn schedule_text(graph: &schedule::Graph, goal: u8) -> String {
	let mut text = format!("walk {} {} {goal} 0 false", graph.invariant, graph.quiet);
	for edge in &graph.edges {
		write!(
			text,
			" {} {} 0 {} {} {}",
			edge.from, edge.to, edge.everywhere, edge.step, edge.transition
		)
		.unwrap();
	}
	text
}

#[test]
#[ignore = "requires the x86_64-linux snek executable built by just rattle-parity"]
fn safety_and_coverage() {
	for shape in [Shape::Plain, Shape::Mirrored, Shape::Idling] {
		let mut cases = Cases::default();
		for (_, graph, _, limits) in safety::graphs(shape) {
			searches(&mut cases, &graph, shape, limits, false);
		}
		cases.compare();
	}
	let mut cases = Cases::default();
	for (_, graph, mirrored) in safety::coverage_graphs() {
		searches(
			&mut cases,
			&graph,
			Shape::Plain,
			Limits {
				states: Some(3),
				depth: Some(2),
			},
			true,
		);
		searches(
			&mut cases,
			&mirrored,
			Shape::Mirrored,
			Limits {
				states: None,
				depth: None,
			},
			true,
		);
	}
	cases.compare();
}

impl Node for schedule::Count {
	fn position(&self) -> (u8, u8) {
		(self.n, 0)
	}
}

// A script names operations only, never their expected results. Every operation
// compares the committed prefix (including replay) and the last call's outputs.
#[derive(Default)]
struct Script {
	commands: String,
	expected: String,
}

impl Script {
	fn record<M: Node>(&mut self, cursor: &klaw::Walk<M>, result: Result<(), klaw::WalkError<M>>) {
		use klaw::WalkError;
		let out = &mut self.expected;
		match result {
			Ok(()) => out.push_str(" OK"),
			Err(WalkError::Violation(v)) => out.push_str(&violation(&v)),
			Err(WalkError::Disabled(r)) => write!(out, " DISABLED {} {:?} {:?}", r.step, r.event, r.offered).unwrap(),
			Err(WalkError::NotQuiet(n)) => write!(out, " ENABLED {} {:?}", n.taken, n.event).unwrap(),
			Err(e) => panic!("{e}"),
		}
		self.position(cursor);
	}

	fn position<M: Node>(&mut self, cursor: &klaw::Walk<M>) {
		write!(
			self.expected,
			" @{} {} {:?}{}",
			cursor.state().position().0,
			cursor.taken(),
			cursor.outputs(),
			trace(cursor.as_trace())
		)
		.unwrap();
	}

	fn quiet<M: Node>(&mut self, cursor: &mut klaw::Walk<M>) {
		self.commands.push_str(" quiet");
		let result = cursor.check_quiet();
		self.record(cursor, result);
	}

	fn step<M: Node<Event: Copy + PartialEq>>(&mut self, cursor: &mut klaw::Walk<M>, event: M::Event) {
		write!(self.commands, " step {event:?}").unwrap();
		let result = cursor.step(event).map(|_| ());
		self.record(cursor, result);
	}

	fn batch<M: Node<Event: Copy + PartialEq>>(&mut self, cursor: &mut klaw::Walk<M>, events: &[M::Event]) {
		write!(self.commands, " run {}", events.len()).unwrap();
		for event in events {
			write!(self.commands, " {event:?}").unwrap();
		}
		let result = cursor.run(events.iter().copied()).map(|_| ());
		self.record(cursor, result);
	}

	fn submit(self, cases: &mut Cases, graph: &str) {
		cases.push(&format!("walk{}|{graph}", self.commands), self.expected);
	}

	fn explore(&mut self, graph: &schedule::Graph, cursor: &mut klaw::Walk<schedule::At>) {
		self.quiet(cursor);
		if cursor.taken() == schedule::LENGTH {
			return;
		}
		for (i, edge) in graph.edges.iter().enumerate() {
			if edge.from != cursor.state().node || graph.breaks(i).is_some() {
				self.step(cursor, i);
				continue;
			}
			self.commands.push_str(" save");
			let mut branch = cursor.clone();
			self.step(&mut branch, i);
			self.explore(graph, &mut branch);
			self.commands.push_str(" reset");
			self.batch(&mut schedule::walk_of(graph), &branch.as_trace().events);
			self.commands.push_str(" restore");
		}
	}
}

#[test]
#[ignore = "requires the x86_64-linux snek executable built by just rattle-parity"]
fn walks_and_searches_agree() {
	let mut cases = Cases::default();
	for seed in 0..schedule::GRAPHS {
		let graph = schedule::Graph::new(seed);
		let input = schedule_text(&graph, 0);
		let mut script = Script::default();
		let mut cursor = schedule::walk_of(&graph);
		if schedule::bit(graph.invariant, 0) {
			script.quiet(&mut cursor);
			script.step(&mut cursor, 0);
			script.batch(&mut cursor, &[]);
		} else {
			script.explore(&graph, &mut cursor);
		}
		let result = checker(schedule::At::new(graph.clone())).check();
		if let Err(Error::Violation(v)) = &result {
			script.commands.push_str(" reset");
			let mut from_root = schedule::walk_of(&graph);
			script.batch(&mut from_root, &v.trace().events);
			if v.rule == "quiet" {
				script.quiet(&mut from_root);
			}
		}
		script.submit(&mut cases, &input);
		cases.push(&format!("check Plain - -|{input}"), check(result));

		let graph = graph.lawful();
		let make = || checker(schedule::At::new(graph.clone()));
		for node in 0..schedule::NODES {
			let input = schedule_text(&graph, 1 << node);
			for (mode, result) in [
				("find", make().find(|s| s.node == node)),
				("find_quiet", make().find_quiet(|s| s.node == node)),
				("find_into", make().find_step(|_, _, t| t.node == node)),
			] {
				if let Ok(Some(path)) = &result {
					let mut script = Script::default();
					let mut cursor = schedule::walk_of(&graph);
					for &event in &path.events {
						script.step(&mut cursor, event);
					}
					if mode == "find_quiet" {
						script.quiet(&mut cursor);
					}
					if !script.commands.is_empty() {
						script.submit(&mut cases, &input);
					}
				}
				cases.push(&format!("{mode} Plain - -|{input}"), find(result));
			}
		}
	}
	cases.compare();
}

#[test]
#[ignore = "requires the x86_64-linux snek executable built by just rattle-parity"]
fn rollback_and_contracts() {
	use std::panic::{AssertUnwindSafe, catch_unwind};
	let mut cases = Cases::default();
	let mut script = Script::default();
	let mut cursor = klaw::walk(schedule::Count { n: 0, impure: false });
	script.batch(&mut cursor, &[1, 2, 1]);
	script.step(&mut cursor, 9);
	script.quiet(&mut cursor);
	script.step(&mut cursor, 1);
	script.quiet(&mut cursor);
	script.submit(&mut cases, "count");

	let impure = schedule::Count { n: 2, impure: true };
	let mut cursor = klaw::walk(impure.clone());
	let mut script = Script::default();
	for command in [" step 1", " quiet"] {
		let panic = catch_unwind(AssertUnwindSafe(|| {
			if command == " quiet" {
				drop(cursor.check_quiet());
			} else {
				drop(cursor.step(1));
			}
		}))
		.expect_err("refusal after acting");
		assert!(
			panic
				.downcast_ref::<String>()
				.unwrap()
				.contains("refused 1 but changed")
		);
		script.commands.push_str(command);
		script.expected.push_str(" CONTRACT RefusedAfterActing");
		script.position(&cursor);
	}
	script.submit(&mut cases, "impure");

	let panic = catch_unwind(|| drop(checker(impure.clone()).check())).expect_err("impure checker");
	assert!(
		panic
			.downcast_ref::<String>()
			.unwrap()
			.contains("refused 1 but changed")
	);
	cases.push("check Plain - -|impure", " CONTRACT RefusedAfterActing".into());
	let panic = catch_unwind(|| drop(checker(impure).cover("x", |_| true).cover_quiet("x", |_| false).check()))
		.expect_err("duplicate goals");
	assert!(
		panic
			.downcast_ref::<String>()
			.unwrap()
			.contains("duplicate coverage goal")
	);
	cases.push("duplicate Plain - -|impure", " CONTRACT DuplicateGoal".into());
	cases.compare();
}
