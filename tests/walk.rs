use std::fmt;
use std::hash::{Hash, Hasher};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;

use klaw::{Checker, Disabled, Error, Machine, Step, Walk, WalkError, checker, walk};

const NODES: u8 = 4;
const EDGES: u64 = 5;
/// The schedules tried on each graph have up to this many events.
const LENGTH: usize = 3;
const GRAPHS: u64 = 2000;

#[derive(Clone, Copy, Debug)]
struct Edge {
	from: u8,
	to: u8,
	/// Whether every node offers the edge, leaving `step` to refuse it, rather than `events`
	/// offering it only where it starts, leaving `step` to accept it anywhere.
	everywhere: bool,
	/// Whether the step breaks its own rule.
	step: bool,
	/// Whether the step breaks the transition rule.
	transition: bool,
}

/// A graph and where its rules break, each mask holding a bit per node.
#[derive(Clone, Debug)]
struct Graph {
	edges: Vec<Edge>,
	invariant: u8,
	quiet: u8,
}

fn bit(mask: u8, node: u8) -> bool {
	mask >> node & 1 == 1
}

/// A splitmix64 generator, so each graph is drawn the same way every run.
struct Random(u64);

impl Random {
	fn below(&mut self, n: u64) -> u64 {
		self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
		let mut z = self.0;
		z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
		z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
		(z ^ (z >> 31)) % n
	}

	/// A mask with each node's bit set one time in `n`.
	fn mask(&mut self, n: u64) -> u8 {
		(0..NODES).fold(0, |mask, node| mask | u8::from(self.below(n) == 0) << node)
	}
}

impl Graph {
	fn new(seed: u64) -> Self {
		let mut random = Random(seed);
		let edges = (0..=random.below(EDGES))
			.map(|_| Edge {
				from: random.below(NODES.into()) as u8,
				to: random.below(NODES.into()) as u8,
				everywhere: random.below(2) == 0,
				step: random.below(8) == 0,
				transition: random.below(8) == 0,
			})
			.collect();
		Self {
			edges,
			invariant: random.mask(8),
			quiet: random.mask(2),
		}
	}

	/// The graph with no rule to break.
	fn lawful(&self) -> Self {
		let mut graph = self.clone();
		for edge in &mut graph.edges {
			(edge.step, edge.transition) = (false, false);
		}
		(graph.invariant, graph.quiet) = (0, 0);
		graph
	}

	/// The first rule that taking `edge` breaks, in the order a check reports them.
	fn breaks(&self, edge: usize) -> Option<&'static str> {
		let edge = self.edges[edge];
		match edge {
			_ if edge.step => Some("step"),
			_ if edge.transition => Some("transition"),
			_ if bit(self.invariant, edge.to) => Some("invariant"),
			_ => None,
		}
	}

	fn enabled(&self, node: u8) -> Option<usize> {
		self.edges.iter().position(|edge| edge.from == node)
	}
}

/// A node of a [`Graph`], each event an edge's index.
#[derive(Clone)]
struct At {
	node: u8,
	graph: Arc<Graph>,
}

impl At {
	fn new(graph: Graph) -> Self {
		Self {
			node: 0,
			graph: Arc::new(graph),
		}
	}
}

impl fmt::Debug for At {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		write!(f, "{}", self.node)
	}
}

impl PartialEq for At {
	fn eq(&self, other: &Self) -> bool {
		self.node == other.node
	}
}

impl Eq for At {}

impl Hash for At {
	fn hash<H: Hasher>(&self, hasher: &mut H) {
		self.node.hash(hasher);
	}
}

impl Machine for At {
	type Event = usize;

	fn events(&self, out: &mut Vec<usize>) {
		let offered = |edge: &Edge| edge.everywhere || edge.from == self.node;
		out.extend((0..self.graph.edges.len()).filter(|&index| offered(&self.graph.edges[index])));
	}

	fn step(&self, index: usize, cx: &mut Step<'_, Self>) -> Result<(), Disabled> {
		let edge = self.graph.edges[index];
		if edge.everywhere && edge.from != self.node {
			return Err(Disabled);
		}
		match index % 3 {
			// A step that stays put by changing nothing.
			0 if edge.to == self.node => {}
			1 => cx.replace(Self {
				node: edge.to,
				graph: self.graph.clone(),
			}),
			_ => cx.mutate().node = edge.to,
		}
		cx.emit(|| index);
		cx.emit(|| "sent");
		cx.require(!edge.step, "step");
		Ok(())
	}

	fn transition(&self, &index: &usize, next: &Self) -> Result<(), &'static str> {
		let edge = self.graph.edges[index];
		assert_eq!((self.node, next.node), (edge.from, edge.to));
		if edge.transition { Err("transition") } else { Ok(()) }
	}

	fn invariant(&self) -> Result<(), &'static str> {
		match bit(self.graph.invariant, self.node) {
			true => Err("invariant"),
			false => Ok(()),
		}
	}

	fn quiet(&self) -> Result<(), &'static str> {
		match bit(self.graph.quiet, self.node) {
			true => Err("quiet"),
			false => Ok(()),
		}
	}
}

fn outputs(events: &[usize]) -> Vec<String> {
	events
		.iter()
		.flat_map(|event| [event.to_string(), r#""sent""#.to_owned()])
		.collect()
}

/// `error` must be `rule` broken by exactly `events`.
fn assert_broken(error: &WalkError<At>, rule: &str, events: &[usize]) {
	assert_eq!(error.rule(), Some(rule));
	assert_eq!(error.violation().expect("a rule").trace().events, events);
	let header = format!("{rule} broken after {} steps:\n", events.len());
	assert!(error.to_string().starts_with(&header), "{error}");
}

/// What the walks tried reached, so the test cannot pass by missing a case.
#[derive(Default)]
struct Seen {
	passed: usize,
	unoffered: usize,
	refused: usize,
	broken: [usize; 3],
	quiet: usize,
	unquiet: usize,
	enabled: usize,
}

/// Try every event, and every schedule of up to `left` more, from `walk`, which took `path`,
/// comparing each result to the graph's edge list.
fn explore(graph: &Graph, walk: &mut Walk<At>, path: &mut Vec<usize>, left: usize, seen: &mut Seen) {
	let node = path.last().map_or(0, |&edge| graph.edges[edge].to);
	let unmoved = |walk: &Walk<At>, path: &[usize]| {
		assert_eq!((walk.state().node, walk.taken()), (node, path.len()));
		assert_eq!(walk.trace().events, path);
	};

	match (walk.check_quiet(), graph.enabled(node)) {
		(Err(WalkError::NotQuiet(found)), Some(_)) => {
			assert_eq!(found.taken, path.len());
			assert_eq!(graph.edges[found.event].from, node);
			seen.enabled += 1;
		}
		(Err(error), None) if bit(graph.quiet, node) => {
			assert_broken(&error, "quiet", path);
			seen.unquiet += 1;
		}
		(Ok(()), None) if !bit(graph.quiet, node) => seen.quiet += 1,
		(result, enabled) => panic!("{result:?} where {enabled:?} is enabled in {graph:?}"),
	}
	unmoved(walk, path);

	if left == 0 {
		return;
	}
	for (index, edge) in graph.edges.iter().enumerate() {
		// On `walk` itself, so what a failed event leaves behind meets the next one.
		if edge.from != node {
			let Err(WalkError::Disabled(refusal)) = walk.step(index) else {
				panic!("took a disabled event");
			};
			assert_eq!((refusal.step, refusal.event), (path.len() + 1, index));
			assert_eq!(refusal.offered.is_none(), edge.everywhere);
			match edge.everywhere {
				true => seen.refused += 1,
				false => seen.unoffered += 1,
			}
			assert!(walk.outputs().is_empty());
			unmoved(walk, path);
			continue;
		}
		if let Some(rule) = graph.breaks(index) {
			let error = walk.step(index).unwrap_err();
			path.push(index);
			assert_broken(&error, rule, path);
			let mut replay = error.violation().expect("a rule").replay();
			while replay.step().is_some() {}
			assert_eq!(
				(replay.state().node, replay.outputs()),
				(edge.to, &outputs(&[index])[..])
			);
			path.pop();
			let rules = ["step", "transition", "invariant"];
			seen.broken[rules.iter().position(|&r| r == rule).expect("a step's rule")] += 1;
			assert!(walk.outputs().is_empty());
			unmoved(walk, path);
			continue;
		}
		let mut next = walk.clone();
		assert_eq!(next.step(index).expect("an enabled event").node, edge.to);
		assert_eq!(next.outputs(), outputs(&[index]));
		seen.passed += 1;
		path.push(index);
		explore(graph, &mut next, path, left - 1, seen);
		// One call takes the whole path, to the same place.
		let mut batch = walk_of(graph);
		assert_eq!(batch.run(path.iter().copied()).expect("the same path").node, edge.to);
		assert_eq!(batch.outputs(), outputs(path));
		assert_eq!(batch.into_trace().replay().finish().node, edge.to);
		path.pop();
	}
	unmoved(walk, path);
}

fn walk_of(graph: &Graph) -> Walk<At> {
	walk(At::new(graph.clone()))
}

#[test]
fn takes_exactly_the_graph_s_steps() {
	let mut seen = Seen::default();
	for seed in 0..GRAPHS {
		let graph = Graph::new(seed);
		if bit(graph.invariant, 0) {
			// Broken before any event, whatever is asked first and however often.
			let mut walk = walk_of(&graph);
			assert_broken(&walk.check_quiet().unwrap_err(), "invariant", &[]);
			assert_broken(&walk.step(0).unwrap_err(), "invariant", &[]);
			assert_broken(&walk.run([]).unwrap_err(), "invariant", &[]);
			assert_eq!(walk.taken(), 0);
			continue;
		}
		explore(&graph, &mut walk_of(&graph), &mut Vec::new(), LENGTH, &mut seen);
	}
	let Seen {
		passed,
		unoffered,
		refused,
		broken: [step, transition, invariant],
		quiet,
		unquiet,
		enabled,
	} = seen;
	let counts = [
		passed, unoffered, refused, step, transition, invariant, quiet, unquiet, enabled,
	];
	assert!(
		counts.iter().all(|&count| count > 100),
		"a case is barely covered: {counts:?}"
	);
}

/// A walk along any trace a check reports ends as the check did, and along any a search finds
/// reaches the state it replays to.
#[test]
fn agrees_with_the_checker() {
	let mut verdicts = std::collections::BTreeMap::new();
	for seed in 0..GRAPHS {
		let graph = Graph::new(seed);
		let verdict = match checker(At::new(graph.clone())).check() {
			Ok(_) => "passed".into(),
			Err(Error::Violation(violation)) => {
				let events = &violation.trace().events;
				let mut walk = walk_of(&graph);
				let error = match walk.run(events.iter().copied()) {
					// A quiet rule breaks where the walk ends, not by stepping there.
					Ok(_) => {
						assert_eq!(violation.rule, "quiet");
						walk.check_quiet().unwrap_err()
					}
					Err(error) => {
						assert_eq!(walk.taken(), events.len().saturating_sub(1));
						error
					}
				};
				assert_eq!(error.to_string(), violation.to_string());
				violation.rule
			}
			Err(error) => panic!("{error}"),
		};
		*verdicts.entry(verdict).or_insert(0) += 1;

		// A search checks no rules, so walk the graph without them.
		let graph = graph.lawful();
		let search = || -> Checker<'_, At> { checker(At::new(graph.clone())) };
		for node in 0..NODES {
			let found = [
				search().find(|at| at.node == node),
				search().find_quiet(|at| at.node == node),
				search().find_step(|_, _, next| next.node == node),
			];
			for (kind, trace) in found.into_iter().enumerate() {
				let Some(trace) = trace.unwrap() else { continue };
				let mut walk = walk_of(&graph);
				let mut replay = trace.replay();
				while let Some(&event) = replay.step() {
					assert_eq!(walk.step(event).unwrap(), replay.state());
					assert_eq!(walk.outputs(), replay.outputs());
				}
				assert_eq!(walk.state().node, node);
				if kind == 1 {
					walk.check_quiet().unwrap();
				}
			}
		}
	}
	let verdicts: Vec<_> = verdicts.into_keys().collect();
	assert_eq!(verdicts, ["invariant", "passed", "quiet", "step", "transition"]);
}

/// Counts up to 2, each event a step, with a refusal that can break the contract.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Count {
	n: u8,
	impure: bool,
}

impl Machine for Count {
	type Event = u8;

	fn events(&self, out: &mut Vec<u8>) {
		out.extend([1, 2]);
	}

	fn step(&self, by: u8, cx: &mut Step<'_, Self>) -> Result<(), Disabled> {
		if self.impure {
			cx.mutate();
		}
		if self.n + by > 2 {
			return Err(Disabled);
		}
		cx.mutate().n += by;
		cx.emit(|| self.n + by);
		Ok(())
	}
}

#[test]
fn a_failed_batch_keeps_the_steps_that_passed() {
	let mut walk = walk(Count { n: 0, impure: false });
	let error = walk.run([1, 2, 1]).unwrap_err();
	assert_eq!(error.to_string(), "step 2: `step` refuses 2");
	assert_eq!((walk.state().n, walk.outputs()), (1, &["1".to_owned()][..]));

	let WalkError::Disabled(refusal) = walk.step(9).unwrap_err() else {
		panic!("took an event never offered");
	};
	assert_eq!(
		(refusal.step, refusal.event, refusal.offered.as_deref()),
		(2, 9, Some(&[1, 2][..]))
	);
	assert_eq!(refusal.to_string(), "step 2: `events` does not offer 9, only [1, 2]");

	let error = walk.check_quiet().unwrap_err();
	assert_eq!(error.to_string(), "not quiet after 1 steps: 1 is enabled");
	assert_eq!(walk.step(1).unwrap().n, 2);
	// A machine that says nothing of where it may stop deadlocks there, as in a check.
	assert_eq!(walk.check_quiet().unwrap_err().rule(), Some("Deadlock"));
	assert_eq!(walk.outputs(), ["2"]);
	assert_eq!(walk.into_state().n, 2);
}

#[test]
fn walk_error_accessors_and_borrowed_trace_are_ergonomic() {
	let graph = Graph {
		edges: vec![Edge {
			from: 0,
			to: 1,
			everywhere: false,
			step: false,
			transition: false,
		}],
		invariant: 0,
		quiet: 0,
	};
	let mut walk = walk_of(&graph);
	assert_eq!(walk.as_trace().events, []);

	let refused = walk.step(9).unwrap_err();
	assert_eq!(refused, refused.clone());
	assert!(refused.refusal().is_some());
	assert!(refused.not_quiet().is_none());
	assert!(refused.violation().is_none());
	assert!(refused.into_violation().is_none());

	let not_quiet = walk.check_quiet().unwrap_err();
	assert_eq!(not_quiet.not_quiet().unwrap().taken, 0);
	assert!(not_quiet.refusal().is_none());

	let broken_graph = Graph {
		invariant: 1 << 1,
		..graph
	};
	let mut broken = walk_of(&broken_graph);
	let violation = broken.step(0).unwrap_err();
	assert_eq!(violation, violation.clone());
	assert_eq!(violation.into_violation().unwrap().rule, "invariant");

	assert_eq!(walk.step(0).unwrap().node, 1);
	assert_eq!(walk.as_trace().events, [0]);
	assert_eq!(walk.as_trace(), &walk.trace());
}

#[test]
fn a_refusal_after_acting_panics() {
	let ask: [fn(&mut Walk<Count>); 2] = [|walk| drop(walk.step(1)), |walk| drop(walk.check_quiet())];
	for ask in ask {
		let mut walk = walk(Count { n: 2, impure: true });
		let payload = catch_unwind(AssertUnwindSafe(|| ask(&mut walk))).expect_err("accepted an impure refusal");
		let message = payload.downcast_ref::<String>().expect("a string payload");
		assert_eq!(
			message,
			"klaw: `step` panicked on 1 after events []: `step` refused 1 but changed the machine; refuse with Err(Disabled) before touching cx, or try on a clone and call cx.replace(next)"
		);
	}
}

/// Counts by one or two, panicking in one callback where it meets 3.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Fragile {
	n: u8,
	/// The callback to panic in.
	bad: &'static str,
}

impl Fragile {
	fn meets(&self, callback: &str, n: u8) {
		assert!(self.bad != callback || n != 3, "{callback} boom");
	}
}

impl Machine for Fragile {
	type Event = u8;

	fn events(&self, out: &mut Vec<u8>) {
		self.meets("events", self.n);
		if self.n < 3 {
			out.extend([1, 2]);
		}
	}

	fn step(&self, by: u8, cx: &mut Step<'_, Self>) -> Result<(), Disabled> {
		self.meets("step", self.n + by);
		cx.mutate().n += by;
		Ok(())
	}

	fn transition(&self, _: &u8, next: &Self) -> Result<(), &'static str> {
		self.meets("transition", next.n);
		Ok(())
	}

	fn invariant(&self) -> Result<(), &'static str> {
		self.meets("invariant", self.n);
		Ok(())
	}

	fn quiet(&self) -> Result<(), &'static str> {
		self.meets("quiet", self.n);
		Ok(())
	}
}

/// A panic names the callback, the event, and the events before it, as a check does.
#[test]
fn a_panic_names_where_the_walk_was() {
	fn message(ask: impl FnOnce()) -> String {
		let payload = catch_unwind(AssertUnwindSafe(ask)).expect_err("nothing panicked");
		*payload.downcast::<String>().expect("a string payload")
	}
	let to_three = |bad| message(|| drop(walk(Fragile { n: 0, bad }).run([1, 2])));
	let at_three = |bad| {
		let mut walk = walk(Fragile { n: 0, bad });
		walk.run([1, 2]).unwrap();
		walk
	};
	for (bad, context) in [
		("step", "`step` panicked on 2 after events [1]"),
		("transition", "`transition` panicked on 2 after events [1]"),
		("invariant", "`invariant` panicked after events [1, 2]"),
	] {
		assert_eq!(to_three(bad), format!("klaw: {context}: {bad} boom"));
	}
	let expected = "klaw: `events` panicked after events [1, 2]: events boom";
	assert_eq!(message(|| drop(at_three("events").step(1))), expected);
	assert_eq!(message(|| drop(at_three("events").check_quiet())), expected);
	assert_eq!(
		message(|| drop(at_three("quiet").check_quiet())),
		"klaw: `quiet` panicked after events [1, 2]: quiet boom"
	);
	assert_eq!(
		message(|| drop(walk(Fragile { n: 3, bad: "invariant" }).run([]))),
		"klaw: `invariant` panicked after events []: invariant boom"
	);
}
