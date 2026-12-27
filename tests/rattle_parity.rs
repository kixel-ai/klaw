//! Send each graph to the native Rattle checker. Compare complete lines so even
//! one extra event, missing output or reordered witness identifies its input.
use std::fmt::Write as _;
use std::io::Write as _;
use std::process::{Command, Stdio};
use std::sync::Arc;

use klaw::{Counterexample, Error, Exceeded, Machine, Property, Report, Stats, Trace, Violation, checker};
use safety::{Limits, Shape, Walk, cover};

#[path = "common/liveness/mod.rs"]
pub mod liveness;
#[path = "common/safety.rs"]
pub mod safety;
#[path = "common/schedule.rs"]
pub mod schedule;
#[path = "common/support.rs"]
pub mod support;
#[path = "common/tlc.rs"]
pub mod tlc;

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
		assert!(
			output.status.success(),
			"Rattle exited with {}\n{}\ninput:\n{}",
			output.status,
			String::from_utf8_lossy(&output.stderr),
			self.input
		);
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

impl Node for liveness::Walk {
	fn position(&self) -> (u8, u8) {
		(self.at, 0)
	}
}

impl Node for tlc::At<'_> {
	fn position(&self) -> (u8, u8) {
		(self.node, 0)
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
	let mut out = format!(
		" VIOLATION {:?} {}{}{}",
		v.kind,
		v.rule,
		v.stats.map(stats).unwrap_or_default(),
		trace(v.trace())
	);
	if let Counterexample::Lasso { cycle, .. } = &v.path {
		write!(out, " CYCLE {:?} {}", cycle.events, cycle.init.position().0).unwrap();
	}
	out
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

fn live_graph(init: &liveness::Walk) -> String {
	live_graph_with(init, 0, 0, false)
}

fn live_graph_with(init: &liveness::Walk, broken: usize, banned: usize, deadlock: bool) -> String {
	let mut out = String::new();
	write!(out, "{broken} {banned} {deadlock}").unwrap();
	for (i, &(from, to, promises)) in init.spec.steps.iter().enumerate() {
		write!(out, " {from} {to} {}", from == to && i % 2 == 1).unwrap();
		for promise in promises.0 {
			match promise {
				liveness::Promise::Unfair => out.push_str(" - 0 0"),
				liveness::Promise::Weak(class) => write!(out, " W {class} {}", usize::MAX).unwrap(),
				liveness::Promise::Strong(class) => write!(out, " S {class} {}", usize::MAX).unwrap(),
			}
		}
	}
	out
}

fn live_request(_init: &liveness::Walk, prop: liveness::Prop) -> String {
	live_request_keys(prop, None)
}

fn live_request_keys(prop: liveness::Prop, keys: Option<&[u8; 8]>) -> String {
	let (form, p, q, bad) = match prop {
		liveness::Prop::Eventually(p) => ("Eventually", p, 0, 0),
		liveness::Prop::Settles(p) => ("Settles", p, 0, 0),
		liveness::Prop::LeadsTo(p, q) => ("LeadsTo", p, q, 0),
		liveness::Prop::StepsSettle(bad) => ("StepsSettle", 0, 0, bad),
	};
	live_request_full(
		None,
		None,
		"none",
		keys,
		&[("prop", form, p as usize, q as usize, bad as usize)],
	)
}

fn live_request_full(
	states: Option<usize>,
	depth: Option<usize>,
	coverage: &str,
	keys: Option<&[u8; 8]>,
	properties: &[(&str, &str, usize, usize, usize)],
) -> String {
	let bound = |value: Option<usize>| value.map_or_else(|| "-".to_owned(), |n| n.to_string());
	let mut request = format!(
		"live {} {} {coverage} {}",
		bound(states),
		bound(depth),
		keys.map_or(0, |_| 8)
	);
	if let Some(keys) = keys {
		for key in keys {
			write!(request, " {key}").unwrap();
		}
	}
	for &(name, form, p, q, bad) in properties {
		write!(request, " {name} {form} {p} {q} {bad}").unwrap();
	}
	request
}

fn live_parity(cases: &mut Cases, init: liveness::Walk, prop: liveness::Prop) {
	let request = live_request(&init, prop);
	let result = checker(init.clone()).live(&[prop.property()]);
	if let Err(Error::Violation(v)) = &result {
		liveness::validate(&init, prop, v);
	}
	let expected = check(result);
	cases.push(&format!("{request}|{}", live_graph(&init)), expected);
}

fn live_parity_quotient(cases: &mut Cases, copies: liveness::quotient::Copies) {
	let request = live_request_keys(copies.prop, Some(&copies.key));
	let expected = check(copies.checker().live(&[copies.prop.property()]));
	cases.push(&format!("{request}|{}", live_graph(&copies.init)), expected);
}

fn tlc_graph(graph: &tlc::Graph) -> String {
	let mut out = format!(
		"{} {} {}",
		graph.broken,
		graph
			.banned
			.iter()
			.fold(0usize, |m, &(a, b)| m | (1usize << (a * 8 + b))),
		graph.deadlock
	);
	for edge in &graph.edges {
		write!(out, " {} {} false", edge.from, edge.to).unwrap();
		for class in 0..tlc::CLASSES {
			if tlc::has(edge.classes, class as u8) {
				write!(
					out,
					" {} {} {}",
					if graph.strong[class] { "S" } else { "W" },
					class,
					usize::MAX
				)
				.unwrap();
			} else if tlc::has(graph.into[class], edge.to) {
				write!(
					out,
					" {} {} {}",
					if graph.strong[class] { "S" } else { "W" },
					class,
					graph.into[class]
				)
				.unwrap();
			} else {
				out.push_str(" - 0 0");
			}
		}
	}
	out
}

fn tlc_request(graph: &tlc::Graph, name: &str) -> String {
	let bad = graph
		.busy
		.iter()
		.fold(0usize, |mask, &(from, to)| mask | (1usize << (from * 8 + to)));
	format!("live - - none 0 {name} {name} {} {} {bad}", graph.p, graph.q)
}

#[test]
#[ignore = "requires the x86_64-linux snek executable built by just rattle-parity"]
fn liveness_parity_random_graphs() {
	let mut cases = Cases::default();
	let controls = [
		(
			liveness::walk(2, &[(0, 1, liveness::N)]),
			liveness::Prop::Eventually(0b10),
		),
		(
			liveness::walk(3, &[(0, 1, liveness::W), (1, 0, liveness::N), (1, 2, liveness::W)]),
			liveness::Prop::Eventually(0b100),
		),
		(
			liveness::walk(
				4,
				&[
					(0, 1, liveness::N),
					(1, 0, liveness::N),
					(1, 2, liveness::Promise::Strong(2)),
					(0, 3, liveness::Promise::Weak(1)),
					(3, 0, liveness::Promise::Weak(1)),
				],
			),
			liveness::Prop::Eventually(0b100),
		),
		(
			liveness::walk(
				4,
				&[
					(0, 1, liveness::W),
					(1, 2, liveness::W),
					(2, 3, liveness::W),
					(3, 0, liveness::W),
				],
			),
			liveness::Prop::Settles(0b0101),
		),
		(
			liveness::walk(
				4,
				&[
					(0, 1, liveness::W),
					(1, 2, liveness::W),
					(2, 3, liveness::W),
					(3, 0, liveness::W),
				],
			),
			liveness::Prop::StepsSettle(1 << 1 | 1 << (2 * 8 + 3)),
		),
		(
			liveness::walk(2, &[(0, 1, liveness::W), (1, 0, liveness::W)]),
			liveness::Prop::LeadsTo(0b10, 0),
		),
	];
	for (init, prop) in controls {
		live_parity(&mut cases, init, prop);
	}
	// Directed precedence and API cases which random graphs cannot guarantee.
	let ring = liveness::walk(3, &[(0, 1, liveness::W), (1, 2, liveness::W), (2, 0, liveness::W)]);
	let reached = liveness::Prop::Eventually(0b100);
	let bounded = checker(ring.clone()).max_states(2).live(&[reached.property()]);
	cases.push(
		&format!(
			"{}|{}",
			live_request_full(Some(2), None, "none", None, &[("prop", "Eventually", 0b100, 0, 0)]),
			live_graph(&ring)
		),
		check(bounded),
	);
	let covered = checker(ring.clone())
		.cover("two", |s| s.at == 2)
		.live(&[reached.property()]);
	cases.push(
		&format!(
			"{}|{}",
			live_request_full(None, None, "two", None, &[("prop", "Eventually", 0b100, 0, 0)]),
			live_graph(&ring)
		),
		check(covered),
	);
	let missing = checker(ring.clone())
		.cover("two", |s| s.at == 2)
		.cover("never", |_| false)
		.live(&[reached.property()]);
	cases.push(
		&format!(
			"{}|{}",
			live_request_full(None, None, "missing", None, &[("prop", "Eventually", 0b100, 0, 0)]),
			live_graph(&ring)
		),
		check(missing),
	);
	let depth = checker(ring.clone()).max_depth(1).live(&[reached.property()]);
	cases.push(
		&format!(
			"{}|{}",
			live_request_full(None, Some(1), "none", None, &[("prop", "Eventually", 0b100, 0, 0)]),
			live_graph(&ring)
		),
		check(depth),
	);
	let broken = liveness::walk(2, &[(0, 1, liveness::N)]);
	let broken_prop = liveness::Prop::Eventually(0b100);
	let broken_result = checker(broken.clone())
		.cover("two", |s| s.at == 1)
		.cover("never", |_| false)
		.live(&[broken_prop.property()]);
	cases.push(
		&format!(
			"{}|{}",
			live_request_full(None, None, "missing1", None, &[("prop", "Eventually", 0b100, 0, 0)]),
			live_graph(&broken)
		),
		check(broken_result),
	);
	let all = checker(ring.clone())
		.cover_step("go", |_, _, _| true)
		.cover_quiet("end", |_| true)
		.live(&[reached.property()]);
	cases.push(
		&format!(
			"{}|{}",
			live_request_full(None, None, "all", None, &[("prop", "Eventually", 0b100, 0, 0)]),
			live_graph(&ring)
		),
		check(all),
	);
	let mixed_init = liveness::walk(2, &[(0, 1, liveness::W), (1, 0, liveness::W)]);
	fn state_two(s: &liveness::Walk) -> bool {
		s.at == 2
	}
	let mixed_props = [
		Property::eventually("first", state_two as fn(&liveness::Walk) -> bool),
		Property::eventually("second", state_two as fn(&liveness::Walk) -> bool),
	];
	let mixed_result = checker(mixed_init.clone()).live(&mixed_props);
	cases.push(
		&format!(
			"{}|{}",
			live_request_full(
				None,
				None,
				"none",
				None,
				&[
					("first", "Eventually", 0b100, 0, 0),
					("second", "Eventually", 0b100, 0, 0)
				]
			),
			live_graph(&mixed_init)
		),
		check(mixed_result),
	);
	let conflict = liveness::walk(
		2,
		&[(0, 1, liveness::Promises([liveness::W, liveness::S, liveness::N]))],
	);
	cases.push(
		&format!(
			"{}|{}",
			live_request(&conflict, liveness::Prop::Eventually(0)),
			live_graph(&conflict)
		),
		" CONTRACT ConflictingFairness".into(),
	);
	let fork = liveness::walk(
		6,
		&[
			(0, 1, liveness::W),
			(1, 2, liveness::W),
			(0, 3, liveness::W),
			(3, 4, liveness::W),
			(4, 5, liveness::W),
			(5, 4, liveness::W),
		],
	);
	live_parity(&mut cases, fork, liveness::Prop::LeadsTo(0b100010, 0));
	let pair = liveness::quotient::Copies {
		init: liveness::walk(
			3,
			&[
				(0, 1, liveness::W),
				(1, 0, liveness::W),
				(0, 2, liveness::W),
				(1, 2, liveness::W),
			],
		),
		key: [0, 0, 1, 0, 0, 0, 0, 0],
		prop: liveness::Prop::Eventually(0b100),
	};
	live_parity_quotient(&mut cases, pair);
	let steps_pair = liveness::quotient::Copies {
		init: liveness::walk(
			3,
			&[
				(0, 1, liveness::N),
				(0, 2, liveness::N),
				(1, 2, liveness::N),
				(1, 0, liveness::N),
				(2, 0, liveness::N),
				(2, 1, liveness::N),
			],
		),
		key: [0; 8],
		prop: liveness::Prop::StepsSettle(1 << 2 | 1 << 8 | 1 << (2 * 8 + 1)),
	};
	live_parity_quotient(&mut cases, steps_pair);
	for (_, graph, property, _) in tlc::controls() {
		if let Some(property) = property {
			let request = tlc_request(&graph, property);
			let expected = check(checker(tlc::At { node: 0, graph: &graph }).live(&[tlc::property(property)]));
			cases.push(&format!("{request}|{}", tlc_graph(&graph)), expected);
		}
	}
	for (init, prop) in liveness::graphs().take(500) {
		let expected = liveness::oracle(&init.spec, prop);
		let actual = checker(init.clone()).live(&[prop.property()]);
		assert_eq!(actual.is_err(), expected.is_some(), "oracle verdict");
		if let (Some(stem), Err(Error::Violation(v))) = (expected, &actual) {
			assert_eq!(v.trace().events.len(), stem);
		}
		live_parity(&mut cases, init, prop);
	}
	for lifted in liveness::quotient::lifts().take(200) {
		let expected = liveness::oracle(&lifted.init.spec, lifted.prop);
		let actual = lifted.run();
		assert_eq!(actual.map(|(stem, _)| stem), expected, "quotient oracle");
		live_parity_quotient(&mut cases, lifted);
	}
	for seed in 0..tlc::CASES {
		let graph = tlc::Graph::random(seed).lawful();
		for property in tlc::PROPERTIES {
			let request = tlc_request(&graph, property);
			let expected = check(checker(tlc::At { node: 0, graph: &graph }).live(&[tlc::property(property)]));
			cases.push(&format!("{request}|{}", tlc_graph(&graph)), expected);
		}
	}
	// Keep a safety-bearing sample in the live parity suite so broken invariants,
	// actions, and deadlocks retain precedence over temporal verdicts.
	for seed in 0..tlc::CASES {
		let graph = tlc::Graph::random(seed);
		let property = tlc::PROPERTIES[(seed as usize) % tlc::PROPERTIES.len()];
		let request = tlc_request(&graph, property);
		let expected = check(checker(tlc::At { node: 0, graph: &graph }).live(&[tlc::property(property)]));
		cases.push(&format!("{request}|{}", tlc_graph(&graph)), expected);
	}
	cases.compare();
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
