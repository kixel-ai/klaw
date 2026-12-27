//! Every result klaw returns, exported and compared with klaw's own replay of it.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Debug;
use std::ops::ControlFlow;

use klaw::{
	Bound, Disabled, Error, Fair, Fairness, History, Machine, Property, ReplayCx, Step, TaskStep, Tasks, ViolationKind,
};

use super::*;
use crate::debug::{parse, raw, typed};
use crate::diff::{Change, Op, apply};
use crate::json::Json;

/// A small deterministic generator (SplitMix64).
pub(crate) struct Random(u64);

impl Random {
	pub(crate) fn new(seed: u64) -> Self {
		Self(seed)
	}

	pub(crate) fn below(&mut self, n: usize) -> usize {
		self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
		let mut z = self.0;
		z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
		z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
		((z ^ (z >> 31)) % n as u64) as usize
	}

	pub(crate) fn pick<'a, T>(&mut self, items: &'a [T]) -> &'a T {
		&items[self.below(items.len())]
	}
}

/// Pieces of `Debug` text put together at random, some of which parse.
pub(crate) fn garbage(random: &mut Random) -> String {
	const PIECES: [&str; 34] = [
		"1", "-2", "1.5", "true", "a", "Foo", "Foo { ", "Foo(", "a: ", "b: ", ", ", ", ", " }", " }", ")", ")", "[",
		"]", "]", "{", "}", "}", "(", "\"x\"", "\"", "'\"'", "'", "\\", "..", ",)", ": ", " ", "é", "[]",
	];
	let len = random.below(12);
	(0..len).map(|_| *random.pick(&PIECES)).collect()
}

/// A value of every standard form, whose fields are known without parsing.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Value {
	Unit,
	Number(i32),
	Text(String),
	List(Vec<Value>),
	Map(BTreeMap<String, Value>),
	Set(BTreeSet<Value>),
	Pair((bool, Box<Value>)),
	Node {
		left: Option<Box<Value>>,
		right: Box<Value>,
	},
}

impl Value {
	pub(crate) fn random(random: &mut Random, depth: usize) -> Self {
		let text = |random: &mut Random| {
			let len = random.below(4);
			(0..len)
				.map(|_| *random.pick(&['a', ',', ' ', ':', '"', '}', '\\', '\n', 'é']))
				.collect()
		};
		let len = random.below(4);
		match random.below(if depth == 0 { 3 } else { 8 }) {
			0 => Self::Unit,
			1 => Self::Number(random.below(200) as i32 - 100),
			2 => Self::Text(text(random)),
			3 => Self::List((0..len).map(|_| Self::random(random, depth - 1)).collect()),
			4 => Self::Map(
				(0..len)
					.map(|_| (text(random), Self::random(random, depth - 1)))
					.collect(),
			),
			5 => Self::Set((0..len).map(|_| Self::random(random, depth - 1)).collect()),
			6 => Self::Pair((random.below(2) == 0, Box::new(Self::random(random, depth - 1)))),
			_ => Self::Node {
				left: (len > 1).then(|| Box::new(Self::random(random, depth - 1))),
				right: Box::new(Self::random(random, depth - 1)),
			},
		}
	}

	/// Change something small in it, or nothing.
	pub(crate) fn mutate(&mut self, random: &mut Random) {
		let new = Self::random(random, 1);
		match self {
			Self::Unit | Self::Number(_) | Self::Text(_) => *self = new,
			Self::List(items) => match random.below(3) {
				0 => items.push(new),
				1 => drop(items.pop()),
				_ => items.iter_mut().for_each(|item| item.mutate(random)),
			},
			Self::Map(map) => match random.below(3) {
				0 => drop(map.insert("new".to_owned(), new)),
				1 => drop(map.pop_first()),
				_ => map.values_mut().for_each(|value| value.mutate(random)),
			},
			Self::Set(set) => match random.below(2) {
				0 => drop(set.insert(new)),
				_ => drop(set.pop_first()),
			},
			Self::Pair((_, value)) => value.mutate(random),
			Self::Node { left, right } => match (left, random.below(3)) {
				(Some(left), 0) => left.mutate(random),
				(left, 1) => *left = None,
				_ => right.mutate(random),
			},
		}
	}

	pub(crate) fn fields(&self) -> Json {
		let one = |name: &str, value| typed(name, vec![("0".to_owned(), value)]);
		let entries = |entries| Json::Object(vec![("$entries".to_owned(), Json::Object(entries))]);
		match self {
			Self::Unit => typed("Unit", vec![]),
			Self::Number(n) => one("Number", Json::Number(n.to_string())),
			Self::Text(text) => one("Text", Json::String(text.clone())),
			Self::List(items) => one("List", Json::Array(items.iter().map(Self::fields).collect())),
			Self::Map(map) => one(
				"Map",
				entries(
					map.iter()
						.map(|(key, value)| (format!("{key:?}"), value.fields()))
						.collect(),
				),
			),
			Self::Set(set) => one(
				"Set",
				entries(set.iter().map(|value| (format!("{value:?}"), Json::Null)).collect()),
			),
			Self::Pair((a, b)) => one(
				"Pair",
				typed(
					"()",
					vec![("0".to_owned(), Json::Bool(*a)), ("1".to_owned(), b.fields())],
				),
			),
			Self::Node { left, right } => {
				let left = match left {
					Some(left) => one("Some", left.fields()),
					None => typed("None", vec![]),
				};
				typed(
					"Node",
					vec![("left".to_owned(), left), ("right".to_owned(), right.fields())],
				)
			}
		}
	}
}

/// `value` as JSON tools may write it back, with every object's members in reverse, or sorted.
pub(crate) fn reordered(value: &Json) -> [Json; 2] {
	fn walk(value: &Json, order: fn(&mut json::Fields)) -> Json {
		match value {
			Json::Array(items) => Json::Array(items.iter().map(|item| walk(item, order)).collect()),
			Json::Object(fields) => {
				let mut fields = fields
					.iter()
					.map(|(name, value)| (name.clone(), walk(value, order)))
					.collect();
				order(&mut fields);
				Json::Object(fields)
			}
			value => value.clone(),
		}
	}
	[
		walk(value, |fields| fields.reverse()),
		walk(value, |fields| fields.sort_by(|(a, _), (b, _)| a.cmp(b))),
	]
}

/// What klaw says one step did.
struct Expected {
	event: Option<String>,
	state: Option<String>,
	outputs: Vec<String>,
}

fn replayed<M: Machine + Debug>(mut replay: klaw::Replay<'_, M>) -> Vec<Expected> {
	let mut steps = vec![Expected {
		event: None,
		state: Some(format!("{:?}", replay.state())),
		outputs: vec![],
	}];
	while let Some(event) = replay.step() {
		steps.push(Expected {
			event: Some(format!("{event:?}")),
			state: Some(format!("{:?}", replay.state())),
			outputs: replay.outputs().to_vec(),
		});
	}
	steps
}

fn text(value: &Json, name: &str) -> String {
	value
		.get(name)
		.and_then(Json::str)
		.unwrap_or_else(|| panic!("no {name}"))
		.to_owned()
}

fn count(value: &Json, name: &str) -> usize {
	value
		.get(name)
		.and_then(Json::uint)
		.unwrap_or_else(|| panic!("no {name}"))
}

/// Read a document that must be valid, rendering it every way, whatever order its members are in.
fn read(json: &str) -> Json {
	let document = Json::parse(json).unwrap();
	let summary = Summary::new(json)
		.unwrap_or_else(|error| panic!("{error}\n{json}"))
		.to_string();
	let [reversed, sorted] = reordered(&document).map(|document| written(&document));
	for json in [json, &reversed, &sorted] {
		validate(json).unwrap_or_else(|error| panic!("{error}\n{json}"));
		for format in [Format::Ansi, Format::Markdown, Format::Compact] {
			assert!(!format_diff(json, format).unwrap().is_empty());
		}
		render_html(json).unwrap();
		assert_eq!(Summary::new(json).unwrap().to_string(), summary);
	}
	document
}

/// Check steps against what klaw replays, and each one's changes by making them.
fn same_steps(holder: &Json, expected: &[Expected]) {
	let steps = holder.get("steps").and_then(Json::array).unwrap();
	assert_eq!(steps.len(), expected.len());
	let mut fields: Option<Json> = None;
	for (step, expected) in steps.iter().zip(expected) {
		assert_eq!(step.get("event").and_then(Json::str), expected.event.as_deref());
		let state = step.get("state").unwrap();
		assert_eq!(state.get("debug").and_then(Json::str), expected.state.as_deref());
		let outputs = step.get("outputs").and_then(Json::array).unwrap();
		assert_eq!(
			outputs.iter().filter_map(Json::str).collect::<Vec<_>>(),
			expected.outputs
		);
		let Some(debug) = &expected.state else {
			assert_eq!(*state, Json::Null);
			continue;
		};
		let next = state.get("fields").unwrap();
		assert_eq!(*next, parse(debug));
		if let Some(fields) = &mut fields {
			for change in step.get("diff").and_then(Json::array).unwrap() {
				let name = text(change, "op");
				let (op, _) = Op::ALL.into_iter().find(|(_, known)| *known == name).unwrap();
				let change = Change {
					path: text(change, "path"),
					op,
					before: change.get("before").cloned(),
					after: change.get("after").cloned(),
				};
				apply(fields, &change).unwrap();
			}
			assert_eq!(fields, next);
		}
		fields = Some(next.clone());
	}
}

/// A counter with a slot for every way to fail.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Counter {
	fault: Fault,
	n: u8,
	log: Vec<Option<u8>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Fault {
	None,
	Invariant,
	StepRule,
	Transition,
	Quiet,
	/// Never reaches the top from 1, though 0 can.
	Trap,
	/// Goes around forever.
	Loop,
}

#[derive(Clone, Debug, PartialEq)]
enum Event {
	Inc { by: u8 },
	Reset,
	Idle,
}

const TOP: u8 = 3;

impl Counter {
	fn new(fault: Fault) -> Self {
		Self {
			fault,
			n: 0,
			log: vec![],
		}
	}
}

impl Machine for Counter {
	type Event = Event;

	fn events(&self, out: &mut Vec<Event>) {
		out.extend([Event::Inc { by: 1 }, Event::Reset, Event::Idle]);
	}

	fn step(&self, event: Event, cx: &mut Step<'_, Self>) -> Result<(), Disabled> {
		match event {
			Event::Inc { by } if self.n < TOP && !(self.fault == Fault::Trap && self.n == 2) => {
				cx.require(self.fault != Fault::StepRule || self.n < 2, "StepsLow");
				cx.emit(|| ("bell", self.n));
				if self.n == 1 {
					cx.emit(|| "again");
				}
				let next = cx.mutate();
				next.n += by;
				next.log.push((by > 1).then_some(by));
			}
			Event::Reset if self.fault == Fault::Loop && self.n > 1 => {
				let next = cx.mutate();
				next.n = 0;
				next.log.clear();
			}
			Event::Idle if self.fault == Fault::Trap && self.n == 2 => {}
			_ => return Err(Disabled),
		}
		Ok(())
	}

	fn invariant(&self) -> Result<(), &'static str> {
		if self.fault == Fault::Invariant && self.n == 2 {
			Err("NotTwo")
		} else {
			Ok(())
		}
	}

	fn transition(&self, _: &Event, next: &Self) -> Result<(), &'static str> {
		if self.fault == Fault::Transition && next.n == TOP {
			Err("NeverTop")
		} else {
			Ok(())
		}
	}

	fn quiet(&self) -> Result<(), &'static str> {
		if self.fault == Fault::Quiet {
			Err("Stopped")
		} else {
			Ok(())
		}
	}
}

impl Fair for Counter {
	type Class = ();

	fn fairness(&self, _: &Event, _: &Self, out: &mut Vec<Fairness>) {
		out.push(Fairness::Weak(()));
	}
}

type Checked<'a> = Result<klaw::Report<'a, Counter>, Error<klaw::Trace<Counter>>>;

/// Check a violation's document, returning it.
fn same_violation(result: &Checked<'_>, kind: ViolationKind, name: &str) -> Json {
	let violation = result.as_ref().unwrap_err().violation().unwrap();
	assert_eq!(violation.kind, kind);
	let init = Counter::new(violation.trace().init.fault);
	let document = read(&Exporter::new(result).with_graph(&init, 100).to_json());
	assert_eq!(text(&document, "outcome"), "violation");
	assert_eq!(text(&document, "violation_kind"), name);
	assert_eq!(text(&document, "rule"), violation.rule);
	let stats = violation.stats.unwrap();
	assert_eq!(count(document.get("stats").unwrap(), "distinct"), stats.distinct);
	same_steps(&document, &replayed(violation.replay()));
	let path = document.get("path").unwrap();
	assert_eq!(count(path, "stem"), violation.trace().events.len());
	match violation.cycle() {
		Some(cycle) => {
			assert_eq!(text(path, "kind"), "lasso");
			assert_eq!(count(path, "cycle"), cycle.len());
			assert_eq!(count(path, "cycle_entry_step"), violation.trace().events.len());
		}
		None => assert_eq!(text(path, "kind"), "trace"),
	}
	assert!(document.get("graph").is_some());
	// The error and the violation in it are the same document.
	assert_eq!(to_json(result), to_json(result.as_ref().unwrap_err()));
	assert_eq!(to_json(result), to_json(violation));
	document
}

#[test]
fn broken_rules() {
	for (fault, kind, name) in [
		(Fault::Invariant, ViolationKind::Invariant, "invariant"),
		(Fault::StepRule, ViolationKind::StepRule, "step_rule"),
		(Fault::Transition, ViolationKind::Transition, "transition"),
		(Fault::Quiet, ViolationKind::Quiet, "quiet"),
	] {
		same_violation(&klaw::checker(Counter::new(fault)).check(), kind, name);
	}

	// A walk reports the same path, without having searched.
	let init = Counter::new(Fault::Invariant);
	let result = klaw::checker(init.clone()).check();
	let events = result.as_ref().unwrap_err().violation().unwrap().trace().events.clone();
	let error = klaw::walk(init).run(events).unwrap_err();
	let walked = read(&to_json(error.violation().unwrap()));
	assert_eq!(
		walked.get("steps"),
		Json::parse(&to_json(&result)).unwrap().get("steps")
	);
	assert!(walked.get("stats").is_none());
}

#[test]
fn broken_properties() {
	let trap = || klaw::checker(Counter::new(Fault::Trap));
	let result = trap().properties(&[Property::recoverable("CanTop", |c: &Counter| c.n == TOP)]);
	same_violation(&result, ViolationKind::Recoverability, "recoverability");
	let result = trap().properties(&[Property::eventually_within("SoonTwo", 1, |c: &Counter| c.n == 2)]);
	same_violation(&result, ViolationKind::Deadline, "deadline");
	let result = trap().properties(&[Property::once("OnlyAfterTop", |c: &Counter| c.n == 1, |c| c.n == TOP)]);
	same_violation(&result, ViolationKind::Past, "past");
}

#[test]
fn lassos() {
	let tops = [Property::eventually("Tops", |c: &Counter| c.n == TOP)];
	let result = klaw::checker(Counter::new(Fault::Loop)).live(&tops);
	let cyclic = same_violation(&result, ViolationKind::Liveness, "liveness");
	let path = cyclic.get("path").unwrap();
	assert!(count(path, "cycle") > 0);
	let steps = cyclic.get("steps").and_then(Json::array).unwrap();
	assert_eq!(text(&steps[count(path, "stem")], "segment"), "stem");
	assert_eq!(text(steps.last().unwrap(), "segment"), "cycle");
	assert_eq!(
		steps.last().unwrap().get("state"),
		steps[count(path, "stem")].get("state")
	);

	let stuck = klaw::checker(Counter::new(Fault::Trap)).live(&tops);
	let stuttering = same_violation(&stuck, ViolationKind::Liveness, "liveness");
	assert_eq!(count(stuttering.get("path").unwrap(), "cycle"), 0);
	let printed = format_diff(&to_json(&stuck), Format::Compact).unwrap();
	assert!(printed.contains("then nothing changes, forever\n"), "{printed}");

	// A quotient's cycle returns to a state that only shares the key, whose steps still differ.
	let result = klaw::checker(Counter::new(Fault::Loop))
		.quotient(|c| (c.fault, c.n))
		.live(&tops);
	same_violation(&result, ViolationKind::Liveness, "liveness");
}

#[test]
fn exceeded_searches() {
	let checker = || klaw::checker(Counter::new(Fault::Loop));
	for (result, kind, limit) in [
		(checker().max_states(2).check(), "states", Some(2)),
		(checker().max_depth(1).check(), "depth", Some(1)),
		(
			checker().on_progress(|_| ControlFlow::Break(())).check(),
			"stopped",
			None,
		),
	] {
		let Err(Error::Exceeded(exceeded)) = &result else {
			panic!("expected a bound to pass");
		};
		let document = read(&to_json(&result));
		assert_eq!(to_json(&**exceeded), to_json(&result));
		assert_eq!(text(&document, "outcome"), "exceeded");
		let bound = document.get("bound").unwrap();
		assert_eq!(text(bound, "kind"), kind);
		assert_eq!(bound.get("limit").and_then(Json::uint), limit);
		let levels = document.get("levels").and_then(Json::array).unwrap();
		assert_eq!(
			levels.iter().filter_map(Json::uint).collect::<Vec<_>>(),
			exceeded.levels
		);
		same_steps(&document, &replayed(exceeded.trace.replay()));
	}
}

#[test]
fn passes_and_witnesses() {
	let init = Counter::new(Fault::None);
	let result = klaw::checker(init.clone())
		.cover("top", |c| c.n == TOP)
		.cover_step("second", |_, _, c| c.n == 2)
		.check();
	let report = result.as_ref().unwrap();
	let json = Exporter::new(&result)
		.model_name("counter")
		.elapsed_ms(12)
		.matching("exact")
		.with_graph(&init, 4)
		.to_json();
	let document = read(&json);
	assert_eq!(text(&document, "outcome"), "passed");
	assert_eq!(text(&document, "model"), "counter");
	assert_eq!(text(&document, "matching"), "exact");
	assert_eq!(count(&document, "elapsed_ms"), 12);
	same_steps(&document, &[]);
	let witnesses = document.get("witnesses").and_then(Json::array).unwrap();
	for (json, name) in witnesses.iter().zip(["top", "second"]) {
		assert_eq!(text(json, "name"), name);
		let trace = report.witness(name).unwrap();
		same_steps(json, &replayed(trace.replay()));
		// A witness by itself is a path that breaks nothing.
		let alone = read(&to_json(trace));
		assert_eq!(text(alone.get("path").unwrap(), "kind"), "witness");
		assert_eq!(alone.get("steps"), json.get("steps"));
	}
	assert_eq!(witnesses.len(), 2);
	assert_eq!(
		count(document.get("stats").unwrap(), "generated"),
		report.stats.generated
	);
	let graph = document.get("graph").unwrap();
	assert_eq!(
		graph.get("nodes").and_then(Json::array).unwrap().len(),
		report.stats.distinct
	);
	assert_eq!(
		graph.get("edges").and_then(Json::array).unwrap().len(),
		report.stats.generated
	);

	// One state too many.
	let json = Exporter::new(&result).with_graph(&init, 3).to_json();
	assert!(read(&json).get("graph").is_none());

	let result = klaw::checker(init)
		.cover("one", |c| c.n == 1)
		.cover("nine", |c| c.n == 9)
		.check();
	let document = read(&to_json(&result));
	assert_eq!(text(&document, "outcome"), "uncovered");
	let missing = document.get("missing").and_then(Json::array).unwrap();
	assert_eq!(missing, [Json::String("nine".into())]);
	assert_eq!(
		count(&document.get("reached").and_then(Json::array).unwrap()[0], "depth"),
		1
	);
}

#[test]
fn dynamic_names_are_exported_and_validated() {
	let name = |i| format!("peer-\"{i}\"\n雪");
	let search = || klaw::checker(Counter::new(Fault::None)).cover(name(TOP), |c| c.n == TOP);
	let result = search().check();
	let document = read(&to_json(&result));
	let witnesses = document.get("witnesses").and_then(Json::array).unwrap();
	assert_eq!(text(&witnesses[0], "name"), name(TOP));

	let missing = search().cover_quiet(name(TOP + 1), |_| false).check();
	let document = read(&to_json(&missing));
	assert_eq!(
		document.get("missing").and_then(Json::array).unwrap(),
		[Json::String(name(TOP + 1))]
	);
	let reached = document.get("reached").and_then(Json::array).unwrap();
	assert_eq!(text(&reached[0], "name"), name(TOP));

	let property = Property::recoverable(name(TOP), |c: &Counter| c.n == TOP);
	let result = klaw::checker(Counter::new(Fault::Trap)).properties(&[property]);
	let document = read(&to_json(&result));
	assert_eq!(text(&document, "rule"), name(TOP));
}

/// A search that checks no rules may pass through states a check stops at.
#[test]
fn a_graph_follows_its_path_past_a_broken_rule() {
	let init = Counter::new(Fault::Invariant);
	let trace = klaw::checker(init.clone()).find(|c| c.n == TOP).unwrap().unwrap();
	let document = read(&Exporter::new(&trace).with_graph(&init, 100).to_json());
	let path = document
		.get("graph")
		.unwrap()
		.get("path")
		.and_then(Json::array)
		.unwrap();
	assert_eq!(path.len(), 4);
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct GraphBranch(u8);

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum GraphEvent {
	BadJump,
	A,
	B,
	C,
}

impl Machine for GraphBranch {
	type Event = GraphEvent;

	fn events(&self, out: &mut Vec<Self::Event>) {
		match self.0 {
			0 => out.extend([GraphEvent::BadJump, GraphEvent::A]),
			1 => out.extend([GraphEvent::B, GraphEvent::B]),
			2 => out.push(GraphEvent::C),
			_ => {}
		}
	}

	fn step(&self, event: Self::Event, cx: &mut Step<'_, Self>) -> Result<(), Disabled> {
		let next = match (self.0, event) {
			(0, GraphEvent::BadJump) => 2,
			(0, GraphEvent::A) => 1,
			(1, GraphEvent::B) => 2,
			(2, GraphEvent::C) => 3,
			_ => return Err(Disabled),
		};
		cx.mutate().0 = next;
		Ok(())
	}

	fn transition(&self, event: &Self::Event, _: &Self) -> Result<(), &'static str> {
		if self.0 == 0 && *event == GraphEvent::BadJump {
			Err("bad jump")
		} else {
			Ok(())
		}
	}
}

#[test]
fn graph_depths_survive_broken_steps_and_duplicate_events() {
	let init = GraphBranch(0);
	let result = klaw::checker(init.clone()).check();
	let document = read(&Exporter::new(&result).with_graph(&init, 10).to_json());
	let graph = document.get("graph").unwrap();
	let nodes = graph.get("nodes").and_then(Json::array).unwrap();
	assert_eq!(
		nodes
			.iter()
			.map(|node| node.get("depth").and_then(Json::uint).unwrap())
			.collect::<Vec<_>>(),
		[0, 1, 2, 3],
	);
	let edges = graph.get("edges").and_then(Json::array).unwrap();
	assert_eq!(edges.len(), 4);
	assert_eq!(edges.iter().filter(|edge| text(edge, "event") == "B").count(), 1);
}

/// A lamp whose identity leaves out how often it was switched.
#[derive(Clone, Debug)]
struct Lamp {
	on: bool,
	switched: u32,
}

impl PartialEq for Lamp {
	fn eq(&self, other: &Self) -> bool {
		self.on == other.on
	}
}

impl Eq for Lamp {}

impl std::hash::Hash for Lamp {
	fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
		self.on.hash(state);
	}
}

impl Machine for Lamp {
	type Event = ();

	fn events(&self, out: &mut Vec<()>) {
		out.push(());
	}

	fn step(&self, (): (), cx: &mut Step<'_, Self>) -> Result<(), Disabled> {
		let next = cx.mutate();
		next.on = !next.on;
		next.switched += 1;
		Ok(())
	}
}

impl Fair for Lamp {
	type Class = ();

	fn fairness(&self, _: &(), _: &Self, out: &mut Vec<Fairness>) {
		out.push(Fairness::Weak(()));
	}
}

#[test]
fn equal_states_that_print_apart_share_a_node() {
	let init = Lamp { on: false, switched: 0 };
	let result = klaw::checker(init.clone()).live(&[Property::settles("Settles", |lamp: &Lamp| lamp.on)]);
	let document = read(&Exporter::new(&result).with_graph(&init, 10).to_json());
	let steps = document.get("steps").and_then(Json::array).unwrap();
	assert_ne!(steps[0].get("state"), steps.last().unwrap().get("state"));
	let nodes = document
		.get("graph")
		.unwrap()
		.get("nodes")
		.and_then(Json::array)
		.unwrap();
	assert_eq!(nodes.len(), 2);
}

/// The depth of each node a graph drew, by the state it shows.
fn drawn_nodes(graph: &Json) -> Vec<(String, usize)> {
	let nodes = graph.get("nodes").and_then(Json::array).unwrap();
	nodes
		.iter()
		.map(|node| (text(node, "debug"), count(node, "depth")))
		.collect()
}

fn drawn_edges(graph: &Json) -> Vec<(usize, usize, String)> {
	let edges = graph.get("edges").and_then(Json::array).unwrap();
	edges
		.iter()
		.map(|edge| (count(edge, "from"), count(edge, "to"), text(edge, "event")))
		.collect()
}

fn drawn_path(graph: &Json) -> Vec<usize> {
	let path = graph.get("path").and_then(Json::array).unwrap();
	path.iter().filter_map(Json::uint).collect()
}

/// Resends a packet that may be lost, numbering each try without bound.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Sender {
	seq: u64,
	in_flight: bool,
	acked: bool,
}

impl Sender {
	fn key(&self) -> (bool, bool) {
		(self.in_flight, self.acked)
	}
}

#[derive(Clone, Debug, PartialEq)]
enum Packet {
	Send,
	Lose,
	Deliver,
}

impl Machine for Sender {
	type Event = Packet;

	fn events(&self, out: &mut Vec<Packet>) {
		out.extend([Packet::Send, Packet::Lose, Packet::Deliver]);
	}

	fn step(&self, event: Packet, cx: &mut Step<'_, Self>) -> Result<(), Disabled> {
		match event {
			Packet::Send if !self.in_flight && !self.acked => {
				let next = cx.mutate();
				next.seq += 1;
				next.in_flight = true;
			}
			Packet::Lose | Packet::Deliver if self.in_flight => {
				let next = cx.mutate();
				next.in_flight = false;
				next.acked = event == Packet::Deliver;
			}
			_ => return Err(Disabled),
		}
		Ok(())
	}

	fn quiet(&self) -> Result<(), &'static str> {
		if self.acked { Ok(()) } else { Err("GaveUp") }
	}
}

impl Fair for Sender {
	type Class = ();

	fn fairness(&self, _: &Packet, _: &Self, out: &mut Vec<Fairness>) {
		out.push(Fairness::Weak(()));
	}
}

#[test]
fn a_reduced_graph_closes_a_quotient_lasso() {
	let init = Sender {
		seq: 0,
		in_flight: false,
		acked: false,
	};
	let result = klaw::checker(init.clone())
		.quotient(Sender::key)
		.audit_limit(100)
		.live(&[Property::eventually("Acked", |s: &Sender| s.acked)]);
	assert!(result.as_ref().unwrap_err().violation().unwrap().is_lasso());

	// Its states never end, so no bound draws them all.
	let exact = read(&Exporter::new(&result).with_graph(&init, 16).to_json());
	assert!(exact.get("graph").is_none());

	let document = read(&Exporter::new(&result).with_graph_by(&init, 16, Sender::key).to_json());
	let graph = document.get("graph").unwrap();
	assert_eq!(drawn_nodes(graph).len(), 3);
	let entry = count(document.get("path").unwrap(), "cycle_entry_step");
	let path = drawn_path(graph);
	assert!(path.len() > entry + 1);
	assert_eq!(path.last(), Some(&path[entry]));
	// The path closes, though the state it ends in is another.
	let steps = document.get("steps").and_then(Json::array).unwrap();
	assert_ne!(steps.last().unwrap().get("state"), steps[entry].get("state"));

	// The bound counts keys.
	let graph = |max| {
		let json = Exporter::new(&result).with_graph_by(&init, max, Sender::key).to_json();
		read(&json).get("graph").cloned()
	};
	assert!(graph(3).is_some());
	assert!(graph(2).is_none());
}

/// Walks a small graph, counting its steps without bound.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Rover {
	edges: std::rc::Rc<[Vec<usize>]>,
	at: usize,
	steps: u64,
}

impl Machine for Rover {
	type Event = usize;

	fn events(&self, out: &mut Vec<usize>) {
		out.extend(0..self.edges[self.at].len());
	}

	fn step(&self, event: usize, cx: &mut Step<'_, Self>) -> Result<(), Disabled> {
		let to = *self.edges[self.at].get(event).ok_or(Disabled)?;
		let next = cx.mutate();
		next.at = to;
		next.steps += 1;
		Ok(())
	}

	fn quiet(&self) -> Result<(), &'static str> {
		Ok(())
	}
}

impl Fair for Rover {
	type Class = ();

	fn fairness(&self, _: &usize, _: &Self, out: &mut Vec<Fairness>) {
		out.push(Fairness::Weak(()));
	}
}

/// Every reduced graph is the one its machine walks, found here by relaxing its table.
#[test]
fn reduced_graphs_match_brute_force() {
	const NODES: usize = 6;
	let mut random = Random::new(7);
	let mut lassos = 0;
	for _ in 0..200 {
		let edges: Vec<Vec<usize>> = (0..NODES)
			.map(|_| (0..random.below(4)).map(|_| random.below(NODES)).collect())
			.collect();
		let mut depths = [usize::MAX; NODES];
		depths[0] = 0;
		for _ in 0..NODES {
			for (from, tos) in edges.iter().enumerate() {
				for &to in tos {
					depths[to] = depths[to].min(depths[from].saturating_add(1));
				}
			}
		}
		let reached: BTreeSet<_> = (0..NODES).filter(|&n| depths[n] < usize::MAX).collect();
		let expected: BTreeSet<_> = reached
			.iter()
			.flat_map(|&from| (edges[from].iter().enumerate()).map(move |(event, &to)| (from, to, event.to_string())))
			.collect();

		let init = Rover {
			edges: edges.into(),
			at: 0,
			steps: 0,
		};
		let result = klaw::checker(init.clone())
			.quotient(|rover| rover.at)
			.audit_limit(100)
			.live(&[Property::eventually("Arrives", |rover: &Rover| rover.at == NODES - 1)]);
		let json = Exporter::new(&result)
			.with_graph_by(&init, reached.len(), |rover: &Rover| rover.at)
			.to_json();
		let document = read(&json);
		let graph = document.get("graph").unwrap();
		// A node shows a whole state, whose `at` is its key.
		let at = |debug: &str| count(&parse(debug), "at");
		let nodes: Vec<_> = drawn_nodes(graph).iter().map(|(debug, _)| at(debug)).collect();
		assert_eq!(nodes[0], 0);
		assert_eq!(nodes.len(), reached.len());
		assert_eq!(nodes.iter().copied().collect::<BTreeSet<_>>(), reached);
		for (node, (_, depth)) in nodes.iter().zip(drawn_nodes(graph)) {
			assert_eq!(depth, depths[*node]);
		}
		let drawn = drawn_edges(graph);
		assert_eq!(drawn.len(), expected.len());
		let drawn = drawn
			.into_iter()
			.map(|(from, to, event)| (nodes[from], nodes[to], event));
		assert_eq!(drawn.collect::<BTreeSet<_>>(), expected);

		let steps = document.get("steps").and_then(Json::array).unwrap();
		let path = drawn_path(graph);
		assert_eq!(path.len(), steps.len());
		for (step, &node) in steps.iter().zip(&path) {
			assert_eq!(at(&text(step.get("state").unwrap(), "debug")), nodes[node]);
		}
		if let Err(error) = &result {
			let violation = error.violation().unwrap();
			assert_eq!(path.last(), Some(&path[violation.trace().events.len()]));
			lassos += usize::from(violation.cycle().is_some_and(|cycle| !cycle.is_empty()));
		}
	}
	assert!(lassos > 10, "{lassos}");
}

/// Two switches, told apart only by their places.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Switches([bool; 2]);

impl Machine for Switches {
	type Event = usize;

	fn events(&self, out: &mut Vec<usize>) {
		out.extend([1, 0]);
	}

	fn step(&self, event: usize, cx: &mut Step<'_, Self>) -> Result<(), Disabled> {
		if self.0[event] {
			return Err(Disabled);
		}
		cx.mutate().0[event] = true;
		Ok(())
	}

	fn quiet(&self) -> Result<(), &'static str> {
		Err("Full")
	}
}

#[test]
fn a_canonical_search_draws_its_reduced_graph() {
	let sorted = |switches: &Switches| {
		let mut switches = switches.0;
		switches.sort_unstable();
		switches
	};
	let init = Switches([false; 2]);
	let result = klaw::checker(init.clone()).canonical(sorted).check();
	let document = read(&Exporter::new(&result).with_graph_by(&init, 3, sorted).to_json());
	let graph = document.get("graph").unwrap();
	let stats = result.unwrap_err().violation().unwrap().stats.unwrap();
	assert_eq!(drawn_nodes(graph).len(), stats.distinct);
	assert_eq!(drawn_edges(graph).len(), stats.generated);
	assert_eq!(drawn_path(graph), [0, 1, 2]);
}

/// A walk is the path it took, and a `find` gives a witness or the bound it passed.
#[test]
fn walks_and_finds() {
	let init = Counter::new(Fault::Invariant);
	let mut walk = klaw::walk(init.clone());
	walk.step(Event::Inc { by: 1 }).unwrap();
	let document = read(&Exporter::new(&walk).with_graph(&init, 100).to_json());
	assert_eq!(text(document.get("path").unwrap(), "kind"), "witness");
	assert_eq!(drawn_path(document.get("graph").unwrap()), [0, 1]);
	same_steps(&document, &replayed(walk.as_trace().replay()));
	assert_eq!(to_json(&walk), to_json(walk.as_trace()));

	let exceeded = klaw::checker(Counter::new(Fault::Loop))
		.max_depth(1)
		.find(|c| c.n == TOP)
		.unwrap_err();
	let document = read(&to_json(&exceeded));
	assert_eq!(text(&document, "outcome"), "exceeded");
	assert_eq!(text(document.get("bound").unwrap(), "kind"), "depth");
	same_steps(&document, &replayed(exceeded.trace.replay()));

	let model = Handoff { notify: true };
	let exceeded = klaw::history(Handoff { notify: true })
		.max_depth(9)
		.max_histories(2)
		.find(|_, _| false)
		.unwrap_err();
	let document = read(&to_json(&Observed::new(&model, &exceeded)));
	assert_eq!(text(&document, "outcome"), "exceeded");
	assert_eq!(text(document.get("bound").unwrap(), "kind"), "histories");
	same_steps(&document, &observed(&model, &exceeded.trace));
}

/// Two tasks, the first waking the second only if it runs last.
#[derive(Debug)]
struct Handoff {
	notify: bool,
}

#[derive(Debug)]
#[expect(dead_code, reason = "only printed")]
struct Seen {
	tasks: Tasks<'static>,
	polls: usize,
}

impl History for Handoff {
	type Event = TaskStep;
	type Observation = Seen;

	fn events(&self, _: &[TaskStep], seen: &Seen, out: &mut Vec<TaskStep>) {
		seen.tasks.offer(out);
	}

	fn replay(&self, history: &[TaskStep], _: &mut ReplayCx) -> Result<Seen, Disabled> {
		use std::cell::{Cell, RefCell};
		use std::rc::Rc;
		use std::task::{Poll, Waker};

		let ready = Rc::new(Cell::new(false));
		let waker = Rc::new(RefCell::new(None::<Waker>));
		let mut tasks = Tasks::new();
		tasks.spawn_background(std::future::pending());
		tasks.spawn({
			let (ready, waker, notify) = (ready.clone(), waker.clone(), self.notify);
			async move {
				ready.set(true);
				let waker = waker.borrow_mut().take();
				if let (true, Some(waker)) = (notify, waker) {
					waker.wake();
				}
			}
		});
		tasks.spawn(std::future::poll_fn(move |cx| {
			if ready.get() {
				return Poll::Ready(());
			}
			*waker.borrow_mut() = Some(cx.waker().clone());
			Poll::Pending
		}));
		tasks.replay(history)?;
		Ok(Seen {
			tasks,
			polls: history.len(),
		})
	}

	fn invariant(&self, seen: &Seen) -> Result<(), &'static str> {
		seen.tasks.check_stuck()
	}

	fn quiet(&self, seen: &Seen) -> Result<(), &'static str> {
		seen.tasks.check_settled()
	}
}

fn observed(model: &Handoff, events: &[TaskStep]) -> Vec<Expected> {
	(0..=events.len())
		.map(|n| Expected {
			event: n.checked_sub(1).map(|last| format!("{:?}", events[last])),
			state: Some(format!(
				"{:?}",
				model.replay(&events[..n], &mut ReplayCx::default()).unwrap()
			)),
			outputs: vec![],
		})
		.collect()
}

#[test]
fn histories_and_tasks() {
	let model = Handoff { notify: false };
	let result = klaw::history(Handoff { notify: false }).max_depth(6).check();
	let violation = result.as_ref().unwrap_err().violation().unwrap();
	assert_eq!(violation.rule, "LostWakeup");
	let events = violation.trace();

	// Klaw keeps only the events.
	let document = read(&to_json(&result));
	let mut expected = observed(&model, events);
	for step in &mut expected {
		step.state = None;
	}
	same_steps(&document, &expected);

	let seen = Observed::new(&model, &result);
	let exporter = Exporter::new(&seen)
		.actors(["scheduler"])
		.with_tasks(|seen| tasks::snapshot(&seen.tasks))
		.with_flow(|_, event, _| match event {
			TaskStep::Poll(id) => vec![Flow::new("scheduler", id.to_string(), "poll")],
			TaskStep::Cancel(id) => vec![Flow::new("scheduler", id.to_string(), "cancel").dropped()],
		});
	let document = read(&exporter.to_json());
	same_steps(&document, &observed(&model, events));
	let steps = document.get("steps").and_then(Json::array).unwrap();
	for (n, step) in steps.iter().enumerate() {
		let pool = model.replay(&events[..n], &mut ReplayCx::default()).unwrap().tasks;
		let tasks = step.get("tasks").and_then(Json::array).unwrap();
		assert_eq!(tasks.len(), 3);
		for (id, task) in pool.ids().zip(tasks) {
			assert_eq!(count(task, "id"), id.index());
			assert_eq!(text(task, "role") == "background", id.index() == 0);
			assert_eq!(
				text(task, "state"),
				format!("{:?}", pool.state(id).unwrap()).to_lowercase()
			);
			assert_eq!(*task.get("orphaned").unwrap(), Json::Bool(pool.orphaned() == Some(id)));
		}
	}
	// A model may show only some of its tasks.
	let foreground = Exporter::new(&seen).with_tasks(|seen| {
		let mut tasks = tasks::snapshot(&seen.tasks);
		tasks.retain(|task| !task.background);
		tasks
	});
	let json = foreground.to_json();
	read(&json);
	let error = validate(&json.replacen(r#""id":2"#, r#""id":1"#, 1)).unwrap_err();
	assert_eq!(error.at, "steps[0].tasks[1].id");
	let orphaned = steps.last().unwrap().get("tasks").and_then(Json::array).unwrap()[2].get("orphaned");
	assert_eq!(orphaned, Some(&Json::Bool(true)));
	let actors = document.get("actors").and_then(Json::array).unwrap();
	assert_eq!(actors[0], Json::String("scheduler".into()));
	assert!(actors.contains(&Json::String("task 2".into())));

	let fixed = Handoff { notify: true };
	let search = klaw::history(Handoff { notify: true }).max_depth(6);
	let result = search.cover("done".to_owned(), |_, seen| seen.tasks.all_done()).check();
	let witness = result.as_ref().unwrap().witness("done").unwrap();
	let document = read(&to_json(&Observed::new(&fixed, &result)));
	let witnesses = document.get("witnesses").and_then(Json::array).unwrap();
	assert_eq!(text(&witnesses[0], "name"), "done");
	same_steps(&witnesses[0], &observed(&fixed, witness));

	let result = klaw::history(Handoff { notify: true })
		.max_depth(9)
		.max_histories(2)
		.check();
	let document = read(&to_json(&result));
	assert_eq!(text(document.get("bound").unwrap(), "kind"), "histories");
	assert!(matches!(result, Err(Error::Exceeded(e)) if e.bound == Bound::Histories(2)));
}

/// A document with every member, to corrupt.
fn full() -> String {
	let init = Counter::new(Fault::Loop);
	let result = klaw::checker(init.clone()).live(&[Property::eventually("Tops", |c: &Counter| c.n == TOP)]);
	Exporter::new(&result)
		.model_name("counter")
		.with_flow(|_, event, _| match event {
			Event::Inc { .. } => vec![Flow::new("a", "b", "inc")],
			_ => vec![],
		})
		.with_graph(&init, 100)
		.to_json()
}

/// Every value in `document`, by the member names and indices leading to it.
fn places(value: &Json, at: Vec<usize>, out: &mut Vec<Vec<usize>>) {
	out.push(at.clone());
	let children: Vec<&Json> = match value {
		Json::Array(items) => items.iter().collect(),
		Json::Object(fields) => fields.iter().map(|(_, value)| value).collect(),
		_ => vec![],
	};
	for (i, child) in children.into_iter().enumerate() {
		let mut at = at.clone();
		at.push(i);
		places(child, at, out);
	}
}

fn at<'a>(mut value: &'a mut Json, place: &[usize]) -> &'a mut Json {
	for &i in place {
		value = match value {
			Json::Array(items) => &mut items[i],
			Json::Object(fields) => &mut fields[i].1,
			_ => panic!("no such place"),
		};
	}
	value
}

fn written(value: &Json) -> String {
	let mut text = String::new();
	json::Emitter::new(&mut text).value(value).unwrap();
	text
}

/// Changing the type of any value, or dropping or adding a member, is noticed.
#[test]
fn corrupt_documents_are_refused() {
	let document = read(&full());
	let mut all = Vec::new();
	places(&document, vec![], &mut all);
	assert!(all.len() > 100);
	for place in &all {
		let mut corrupt = document.clone();
		*at(&mut corrupt, place) = Json::Array(vec![Json::Null]);
		assert!(validate(&written(&corrupt)).is_err(), "{place:?}");

		let mut corrupt = document.clone();
		if let Json::Object(fields) = at(&mut corrupt, place) {
			fields.push(("$extra".to_owned(), Json::Bool(true)));
			assert!(validate(&written(&corrupt)).is_err(), "{place:?}");
		}
		let members = at(&mut document.clone(), place).object().map_or(0, Vec::len);
		for i in 0..members {
			let mut corrupt = document.clone();
			let Json::Object(fields) = at(&mut corrupt, place) else {
				unreachable!()
			};
			let (name, _) = fields.remove(i);
			// Only what a search may not know is optional.
			let optional = ["model", "stats", "graph", "flow"].contains(&name.as_str());
			assert_eq!(
				validate(&written(&corrupt)).is_ok(),
				optional,
				"{place:?} without {name}"
			);
		}
	}
}

#[test]
fn parts_that_disagree_are_refused() {
	let json = full();
	for (from, to, at) in [
		("klaw.trace.v1", "klaw.trace.v2", "format"),
		(r#""outcome":"violation""#, r#""outcome":"passed""#, "rule"),
		(r#""liveness""#, r#""invariant""#, "path.kind"),
		(r#""liveness""#, r#""luck""#, "violation_kind"),
		(r#""stem":0"#, r#""stem":1"#, "path.cycle_entry_step"),
		(r#""cycle":3"#, r#""cycle":2"#, "steps"),
		(r#""index":1"#, r#""index":2"#, "steps[1].index"),
		(r#""segment":"cycle""#, r#""segment":"stem""#, "steps[1].segment"),
		(r#""event":null"#, r#""event":"Reset""#, "steps[0].event"),
		(r#""before":0,"after":1"#, r#""before":0,"after":2"#, "steps[1].diff"),
		(r#""before":0,"after":1"#, r#""before":3,"after":1"#, "steps[1].diff[0]"),
		(r#""op":"added""#, r#""op":"changed""#, "steps[1].diff[1].before"),
		(r#""actors":["a","b"]"#, r#""actors":["a"]"#, "steps[1].flow[0].to"),
		(r#""actors":["a","b"]"#, r#""actors":["a","b","a"]"#, "actors"),
		(r#""path":[0,1,2,0]"#, r#""path":[0,1,2]"#, "graph.path"),
		(r#""path":[0,1,2,0]"#, r#""path":[0,2,1,0]"#, "graph.path[1]"),
		(r#""from":0,"to":1"#, r#""from":0,"to":2"#, "graph.path[1]"),
		(r#""from":0,"to":1"#, r#""from":0,"to":9"#, "graph.edges[0].to"),
		(r#""depth":2}"#, r#""depth":1000000}"#, "graph.nodes[2].depth"),
	] {
		assert!(json.contains(from), "{from} in {json}");
		let error = validate(&json.replacen(from, to, 1)).unwrap_err();
		assert_eq!(error.at, at, "{error}");
	}
}

/// Prints only some fields, and different ones as it goes.
#[derive(Clone, PartialEq, Eq, Hash)]
struct Partial(u8);

impl fmt::Debug for Partial {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		let n = self.0;
		let mut partial = f.debug_struct("Partial");
		partial.field("wide", &(n, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11));
		if n != 1 {
			partial.field("point", &BTreeMap::from([("z", Lamp { on: true, switched: 7 })]));
		}
		if n > 0 {
			partial.field("added", &std::time::Duration::from_millis(n.into()));
		}
		partial.finish_non_exhaustive()
	}
}

impl Machine for Partial {
	type Event = ();

	fn events(&self, out: &mut Vec<()>) {
		out.push(());
	}

	fn step(&self, (): (), cx: &mut Step<'_, Self>) -> Result<(), Disabled> {
		cx.mutate().0 += 1;
		Ok(())
	}

	fn invariant(&self) -> Result<(), &'static str> {
		if self.0 < 3 { Ok(()) } else { Err("Small") }
	}
}

#[test]
fn members_come_in_any_order() {
	let json = to_json(&klaw::checker(Partial(0)).check());
	let document = read(&json);
	let printed = |lamp: &str| {
		format!(
			"Small broken after 3 steps (4 distinct)\n\
			 0: Partial {{ wide: (0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11), point: {{\"z\": Lamp {{ on: true, switched: 7 }}}}, .. }}\n\
			 1: () | wide.0: 0 → 1 | point: -{{\"z\": {lamp}}} | added: +1ms\n\
			 2: () | wide.0: 1 → 2 | added: 1ms → 2ms | point: +{{\"z\": {lamp}}}\n\
			 3: () | wide.0: 2 → 3 | added: 2ms → 3ms\n"
		)
	};
	let compact = |json: &str| format_diff(json, Format::Compact).unwrap();
	assert_eq!(compact(&json), printed("Lamp { on: true, switched: 7 }"));
	let [reversed, sorted] = reordered(&document);
	// A struct's fields print in the order given.
	assert_eq!(compact(&written(&reversed)), printed("Lamp { switched: 7, on: true }"));
	assert_eq!(compact(&written(&sorted)), printed("Lamp { on: true, switched: 7 }"));
}

/// A 32-bit reader, such as a browser, takes the counts of a 64-bit search.
#[test]
fn counts_may_be_wider_than_a_pointer() {
	let documents = |n: &str| {
		let stats = format!(r#"{{"distinct":{n},"generated":{n},"depth":{n},"queue":{n},"refused":{n},"quiet":{n}}}"#);
		let step = format!(
			r#"{{"index":0,"segment":"stem","event":null,"state":null,"diff":[],"outputs":[],
			"tasks":[{{"id":{n},"role":"background","state":"parked","orphaned":false}}]}}"#
		);
		[
			format!(
				r#"{{"format":"klaw.trace.v1","outcome":"exceeded","bound":{{"kind":"states","limit":{n}}},
				"levels":[1,{n}],"elapsed_ms":{n},"stats":{stats},"path":{{"kind":"trace","stem":0}},"steps":[{step}]}}"#
			),
			format!(
				r#"{{"format":"klaw.trace.v1","outcome":"uncovered","missing":["a"],"reached":[{{"name":"b","depth":{n}}}],
				"path":{{"kind":"none"}},"steps":[]}}"#
			),
		]
	};
	for n in [5_000_000_000, u64::MAX] {
		let [exceeded, uncovered] = documents(&n.to_string());
		read(&exceeded);
		read(&uncovered);
		let verdict = format!("No verdict: exceeded the bound of {n} (states)");
		assert_eq!(
			format_diff(&exceeded, Format::Compact).unwrap(),
			format!("{verdict} ({n} distinct)\n0: the empty history | tasks: task {n} parked (bg)\n")
		);
		assert!(render_html(&exceeded).unwrap().contains(&format!("<title>{verdict}")));
		assert_eq!(
			Summary::new(&exceeded).unwrap().to_string(),
			format!(
				"verdict: {verdict}\nbound: states {n}\nlevels: 1 {n}\nelapsed: {n} ms\n\
				 stats: {n} distinct, {n} generated, {n} depth, {n} queue, {n} refused, {n} quiet\n\
				 events:\n  0: the empty history\n"
			)
		);
		let summary = Summary::new(&uncovered).unwrap().to_string();
		assert!(summary.contains(&format!("reached: b at depth {n}\n")), "{summary}");
	}
	for json in documents("18446744073709551616") {
		assert_eq!(validate(&json).unwrap_err().reason, "expected a count");
	}
}

/// A state whose text attacks whatever shows it.
#[derive(Clone, PartialEq, Eq, Hash)]
struct Hostile(bool);

const PAYLOAD: &str = "</script><script>alert(1)</script><!-- \x1b[31m `code` **bold** \r\n- item";

impl fmt::Debug for Hostile {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		write!(f, "{PAYLOAD}{}", self.0)
	}
}

impl Machine for Hostile {
	type Event = String;

	fn events(&self, out: &mut Vec<String>) {
		out.push(PAYLOAD.to_owned());
	}

	fn step(&self, _: String, cx: &mut Step<'_, Self>) -> Result<(), Disabled> {
		cx.mutate().0 = !self.0;
		Ok(())
	}

	fn invariant(&self) -> Result<(), &'static str> {
		if self.0 { Err(PAYLOAD) } else { Ok(()) }
	}
}

#[test]
fn text_cannot_escape_its_place() {
	let result = klaw::checker(Hostile(false)).check();
	let json = Exporter::new(&result).model_name(PAYLOAD).to_json();
	let document = read(&json);
	let fields = document.get("steps").and_then(Json::array).unwrap()[0]
		.get("state")
		.unwrap()
		.get("fields");
	assert_eq!(fields, Some(&raw(&format!("{:?}", Hostile(false)))));

	let page = render_html(&json).unwrap();
	// The document and the viewer, and nothing the state wrote.
	assert_eq!(page.matches("<script").count(), 2);
	assert_eq!(page.matches("</script").count(), 2);
	assert!(!page.contains("<!--"));
	let embedded = page
		.split_once(r#"id="klaw-trace">"#)
		.unwrap()
		.1
		.split_once("</script>")
		.unwrap()
		.0;
	assert_eq!(Json::parse(embedded).unwrap(), document);

	for format in [Format::Markdown, Format::Compact] {
		let text = format_diff(&json, format).unwrap();
		assert!(text.chars().all(|c| c == '\n' || !c.is_control()));
		assert!(!text.contains("\n- item"));
	}
	let ansi = format_diff(&json, Format::Ansi).unwrap();
	assert!(ansi.contains("\\u{1b}[31m"));
}

#[test]
fn formats() {
	let result = klaw::checker(Counter::new(Fault::Invariant)).check();
	let json = Exporter::new(&result).model_name("a_b").to_json();
	assert_eq!(
		format_diff(&json, Format::Compact).unwrap(),
		"a_b: NotTwo broken after 2 steps (3 distinct)\n\
		 0: Counter { fault: Invariant, n: 0, log: [] }\n\
		 1: Inc { by: 1 } | n: 0 → 1 | log[0]: +None | emits (\"bell\", 0)\n\
		 2: Inc { by: 1 } | n: 1 → 2 | log[1]: +None | emits (\"bell\", 1) | emits \"again\"\n"
	);
	assert_eq!(
		format_diff(&json, Format::Markdown).unwrap(),
		"a\\_b: **NotTwo broken after 2 steps** (3 distinct)\n\n\
		 - 0: `Counter { fault: Invariant, n: 0, log: [] }`\n\
		 - 1: `Inc { by: 1 }`\n  - `n`: `0` → `1`\n  - `log[0]`: +`None`\n  - emits `(\"bell\", 0)`\n\
		 - 2: `Inc { by: 1 }`\n  - `n`: `1` → `2`\n  - `log[1]`: +`None`\n  - emits `(\"bell\", 1)`\n  - emits `\"again\"`\n"
	);
	let ansi = format_diff(&json, Format::Ansi).unwrap();
	assert!(ansi.contains("\n   n: \x1b[31m0\x1b[0m → \x1b[32m1\x1b[0m\n"), "{ansi}");
	assert_eq!(format_diff("{}", Format::Compact).unwrap_err().at, "format");
	assert!(render_html("[").is_err());
}

#[test]
fn step_markdown_keeps_backticks_inside_the_state() {
	let json = r#"{
		"format":"klaw.trace.v1","outcome":"passed","path":{"kind":"witness","stem":0},
		"steps":[{"index":0,"segment":"stem","event":null,"diff":[],"outputs":[],
			"state":{"debug":"```","fields":{"$raw":"```"}}}]
	}"#;
	let text = format_step(json, 0, Format::Markdown, None).unwrap();
	assert!(text.ends_with("**state**\n````text\n```\n````\n"), "{text}");
}

#[test]
fn format_step_orders_tuple_fields_by_index() {
	let json = r#"{
		"format":"klaw.trace.v1","outcome":"passed","path":{"kind":"witness","stem":0},
		"steps":[{"index":0,"segment":"stem","event":null,"diff":[],"outputs":[],
			"state":{"debug":"Pair(1, 2)","fields":{"$type":"Pair","1":2,"0":1}}}]
	}"#;
	let text = format_step(json, 0, Format::Compact, None).unwrap();
	assert!(text.ends_with("state:\nPair(1, 2)\n"), "{text}");
}

#[test]
fn diff_and_step_show_tasks_and_flow_in_every_format() {
	let json = r#"{
		"format":"klaw.trace.v1","outcome":"passed",
		"actors":["sender","receiver","self","<actor>"],
		"path":{"kind":"witness","stem":2},
		"steps":[
			{"index":0,"segment":"stem","event":null,"state":null,"diff":[],"outputs":[],
			 "tasks":[
				{"id":0,"role":"foreground","state":"ready","orphaned":false},
				{"id":1,"role":"background","state":"ready","orphaned":false}
			 ]},
			{"index":1,"segment":"stem","event":"Go","state":null,"diff":[],"outputs":[],
			 "tasks":[
				{"id":0,"role":"foreground","state":"parked","orphaned":false},
				{"id":1,"role":"background","state":"ready","orphaned":false},
				{"id":2,"role":"foreground","state":"parked","orphaned":true}
			 ],
			 "flow":[
				{"from":"sender","to":"receiver","label":"deliver `* _ <x>","dropped":false},
				{"from":"self","to":"self","label":"loop","dropped":false},
				{"from":"self","to":"self","label":"lost loop","dropped":true},
				{"from":"<actor>","to":"sender","label":"\u001b[31m--","dropped":true}
			 ]},
			{"index":2,"segment":"stem","event":"Done","state":null,"diff":[],"outputs":[],
			 "tasks":[
				{"id":0,"role":"foreground","state":"done","orphaned":false},
				{"id":1,"role":"background","state":"done","orphaned":false},
				{"id":2,"role":"foreground","state":"parked","orphaned":true}
			 ]}
		]
	}"#;
	for format in [Format::Ansi, Format::Markdown, Format::Compact] {
		let text = format_diff(json, format).unwrap();
		assert!(text.contains("tasks:"), "{text}");
		assert!(text.contains("task 0"), "{text}");
		assert!(text.contains("task 2"), "{text}");
		assert!(text.contains("sender"), "{text}");
		assert!(text.contains("receiver"), "{text}");
		assert!(text.contains("self"), "{text}");
		assert!(text.contains("dropped"), "{text}");
	}
	let compact = format_diff(json, Format::Compact).unwrap();
	assert!(compact.contains("task 0: ready → parked"), "{compact}");
	assert!(compact.contains("sender → receiver: deliver `* _ <x>"), "{compact}");
	assert!(compact.contains("self ↻ loop"), "{compact}");
	assert!(compact.contains("self ↻ lost loop (dropped)"), "{compact}");
	assert!(
		compact.contains("<actor> ✕ sender: \\u{1b}[31m-- (dropped)"),
		"{compact}"
	);
	let markdown = format_diff(json, Format::Markdown).unwrap();
	assert!(markdown.contains("deliver \\`\\* \\_ \\<x\\>"), "{markdown}");
	assert!(markdown.contains("\\<actor\\>"), "{markdown}");
	let ansi = format_diff(json, Format::Ansi).unwrap();
	assert!(ansi.contains("\\u{1b}[31m--"), "{ansi}");

	let step = format_step(json, 1, Format::Compact, None).unwrap();
	assert!(step.contains("2: foreground parked (orphaned)"), "{step}");
	assert!(step.contains("self ↻ loop"), "{step}");
	assert!(step.contains("self ↻ lost loop (dropped)"), "{step}");
	assert!(step.contains("<actor> ✕ sender: \\u{1b}[31m-- (dropped)"), "{step}");
	let ansi = format_step(json, 1, Format::Ansi, None).unwrap();
	assert!(ansi.contains("\x1b[31m2: foreground parked (orphaned)"), "{ansi}");
}

#[test]
fn files() {
	let trace = klaw::walk(Counter::new(Fault::None)).into_trace();
	let path = std::env::temp_dir().join(format!("klaw-trace-{}.json", std::process::id()));
	write_json(&path, &trace).unwrap();
	assert_eq!(std::fs::read_to_string(&path).unwrap(), to_json(&trace));
	std::fs::remove_file(&path).unwrap();
	assert!(write_json(path.join("missing"), &trace).is_err());

	struct Full;
	impl io::Write for Full {
		fn write(&mut self, _: &[u8]) -> io::Result<usize> {
			Err(io::ErrorKind::StorageFull.into())
		}
		fn flush(&mut self) -> io::Result<()> {
			Ok(())
		}
	}
	let error = Exporter::new(&trace).write_to(Full).unwrap_err();
	assert_eq!(error.kind(), io::ErrorKind::StorageFull);
	assert_eq!(save_if_env("KLAW_TRACE_NEVER_SET", &trace).unwrap(), None);
}

/// Runs this test again with the variable set, as the environment of a test is shared.
#[test]
fn saves_where_the_environment_says() {
	const VAR: &str = "KLAW_TRACE_TEST_OUT";
	let trace = klaw::walk(Counter::new(Fault::None)).into_trace();
	if let Some(path) = save_if_env(VAR, &trace).unwrap() {
		assert_eq!(std::fs::read_to_string(path).unwrap(), to_json(&trace));
		return;
	}
	let path = std::env::temp_dir().join(format!("klaw-trace-env-{}.json", std::process::id()));
	let status = std::process::Command::new(std::env::current_exe().unwrap())
		.args(["--exact", "test::saves_where_the_environment_says"])
		.env(VAR, &path)
		.status()
		.unwrap();
	assert!(status.success());
	assert_eq!(std::fs::read_to_string(&path).unwrap(), to_json(&trace));
	std::fs::remove_file(path).unwrap();
}

#[test]
fn malformed_goals_and_graphs_are_refused() {
	let graph_empty = r#"{"format":"klaw.trace.v1","outcome":"passed","path":{"kind":"none"},"steps":[],"graph":{"nodes":[],"edges":[],"path":[]}}"#;
	let graph_sparse = r#"{"format":"klaw.trace.v1","outcome":"passed","path":{"kind":"none"},"steps":[],"graph":{"nodes":[{"debug":"a","depth":0},{"debug":"b","depth":0},{"debug":"c","depth":2}],"edges":[],"path":[]}}"#;
	assert!(validate(graph_empty).is_err());
	assert!(validate(graph_sparse).is_err());

	let uncovered = |missing: &str, reached: &str| {
		format!(
			r#"{{"format":"klaw.trace.v1","outcome":"uncovered","missing":{missing},"reached":{reached},"path":{{"kind":"none"}},"steps":[]}}"#
		)
	};
	assert!(validate(&uncovered(r#"["a","a"]"#, "[]")).is_err());
	assert!(
		validate(&uncovered(
			r#"["a"]"#,
			r#"[{"name":"b","depth":0},{"name":"b","depth":1}]"#
		))
		.is_err()
	);
	assert!(validate(&uncovered(r#"["a"]"#, r#"[{"name":"a","depth":0}]"#)).is_err());

	let result = klaw::checker(Counter::new(Fault::None))
		.cover("one", |c| c.n == 1)
		.cover("two", |c| c.n == 2)
		.check();
	let witnesses = Exporter::new(&result).to_json();
	let duplicate = witnesses.replacen(r#""name":"two""#, r#""name":"one""#, 1);
	assert!(validate(&duplicate).is_err());
}

#[test]
fn set_diffs_do_not_emit_empty_code_spans() {
	let json = r#"{
		"format":"klaw.trace.v1",
		"outcome":"passed",
		"path":{"kind":"witness","stem":2},
		"steps":[
			{"index":0,"segment":"stem","event":null,
			 "state":{"debug":"SetState { set: {1} }","fields":{"$type":"SetState","set":{"$entries":{"1":null}}}},
			 "diff":[],"outputs":[]},
			{"index":1,"segment":"stem","event":"Add",
			 "state":{"debug":"SetState { set: {1, 2} }","fields":{"$type":"SetState","set":{"$entries":{"1":null,"2":null}}}},
			 "diff":[{"path":"set[\"2\"]","op":"added","after":null}],"outputs":[]},
			{"index":2,"segment":"stem","event":"Remove",
			 "state":{"debug":"SetState { set: {1} }","fields":{"$type":"SetState","set":{"$entries":{"1":null}}}},
			 "diff":[{"path":"set[\"2\"]","op":"removed","before":null}],"outputs":[]}
		]
	}"#;
	let markdown = format_diff(json, Format::Markdown).unwrap();
	assert!(markdown.contains("+"), "{markdown}");
	assert!(markdown.contains("-"), "{markdown}");
	assert!(!markdown.contains("`  `"), "{markdown}");
	let ansi = format_diff(json, Format::Ansi).unwrap();
	assert!(!ansi.contains("\x1b[32m\x1b[0m"), "{ansi:?}");
	assert!(!ansi.contains("\x1b[31m\x1b[0m"), "{ansi:?}");
}

#[test]
fn html_renders_edge_case_traces() {
	let empty_flow = r#"{
		"format":"klaw.trace.v1","outcome":"passed",
		"path":{"kind":"witness","stem":1},
		"steps":[
			{"index":0,"segment":"stem","event":null,"state":null,"diff":[],"outputs":[]},
			{"index":1,"segment":"stem","event":"Go","state":null,"diff":[],"outputs":[],"flow":[]}
		]
	}"#;
	let one_tuple = r#"{
		"format":"klaw.trace.v1","outcome":"passed",
		"path":{"kind":"witness","stem":0},
		"steps":[
			{"index":0,"segment":"stem","event":null,
			 "state":{"debug":"TupleState { value: (1,) }","fields":{"$type":"TupleState","value":{"$type":"()","0":1}}},
			 "diff":[],"outputs":[]}
		]
	}"#;
	let parallel = r#"{
		"format":"klaw.trace.v1","outcome":"passed",
		"path":{"kind":"none"},"steps":[],
		"graph":{"nodes":[{"debug":"S","depth":0},{"debug":"T","depth":1}],
		          "edges":[{"from":0,"to":1,"event":"A"},{"from":0,"to":1,"event":"B"}],"path":[]}
	}"#;
	let non_injective_witness = r#"{
		"format":"klaw.trace.v1","outcome":"passed",
		"path":{"kind":"none"},"steps":[],
		"witnesses":[{"name":"goal","steps":[
			{"index":0,"segment":"stem","event":null,"state":{"debug":"S","fields":{"$type":"S"}},"diff":[],"outputs":[]},
			{"index":1,"segment":"stem","event":"Go","state":{"debug":"S","fields":{"$type":"S"}},"diff":[],"outputs":[]}
		]}],
		"graph":{"nodes":[{"debug":"S","depth":0},{"debug":"S","depth":1},{"debug":"S","depth":1}],
		          "edges":[{"from":0,"to":1,"event":"Go"},{"from":0,"to":2,"event":"Go"}],"path":[]}
	}"#;
	for json in [empty_flow, one_tuple, parallel, non_injective_witness] {
		render_html(json).unwrap();
	}
}
