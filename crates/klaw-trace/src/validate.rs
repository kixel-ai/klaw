//! Checks that a document from anywhere is `klaw.trace.v1`, and that its parts agree.

use std::borrow::Cow;
use std::collections::HashSet;

use crate::debug;
use crate::diff::{Change, Op, apply};
use crate::export::KINDS;
use crate::json::Json;
use crate::tasks::STATES;
use crate::{FORMAT, Invalid};

/// The counts of a search, in the order they are written.
pub(crate) const STATS: [&str; 6] = ["distinct", "generated", "depth", "queue", "refused", "quiet"];

/// Read `json`, or say what is wrong with it: a missing, unknown, or mistyped member, or parts
/// that disagree, such as a step whose `diff` does not lead to its `fields`.
pub(crate) fn read(json: &str) -> Result<Json, Invalid> {
	let document = Json::parse(json)?;
	Document::check(&document)?;
	Ok(document)
}

type Checked<T = ()> = Result<T, Invalid>;

/// An object whose members are all known, and where it is.
struct Object<'a> {
	at: String,
	value: &'a Json,
}

impl<'a> Object<'a> {
	/// `value` with every `required` member and no other than the `optional`.
	fn new(at: String, value: &'a Json, required: &[&str], optional: &[&str]) -> Checked<Self> {
		let Some(fields) = value.object() else {
			return Err(Invalid::new(at, "expected an object"));
		};
		for name in required {
			if value.get(name).is_none() {
				return Err(Invalid::new(at, format!("missing `{name}`")));
			}
		}
		for (name, _) in fields {
			if !required.contains(&name.as_str()) && !optional.contains(&name.as_str()) {
				return Err(Invalid::new(at, format!("unknown member `{name}`")));
			}
		}
		Ok(Self { at, value })
	}

	fn at(&self, name: &str) -> String {
		if self.at.is_empty() {
			name.to_owned()
		} else {
			format!("{}.{name}", self.at)
		}
	}

	fn err<T>(&self, name: &str, reason: impl Into<Cow<'static, str>>) -> Checked<T> {
		Err(Invalid::new(self.at(name), reason))
	}

	fn has(&self, name: &str) -> bool {
		self.value.get(name).is_some()
	}

	/// Require `name` exactly where `needed`.
	fn needs(&self, name: &str, needed: bool, when: &str) -> Checked {
		match (self.has(name), needed) {
			(false, true) => self.err(name, format!("missing where {when}")),
			(true, false) => self.err(name, format!("given, though not {when}")),
			_ => Ok(()),
		}
	}

	/// Read an optional member, `None` where it is missing.
	fn maybe<T>(&self, name: &str, expected: &str, read: impl Fn(&'a Json) -> Option<T>) -> Checked<Option<T>> {
		match self.value.get(name) {
			None => Ok(None),
			Some(value) => read(value)
				.map(Some)
				.map_or_else(|| self.err(name, format!("expected {expected}")), Ok),
		}
	}

	fn get<T>(&self, name: &str, expected: &str, read: impl Fn(&'a Json) -> Option<T>) -> Checked<T> {
		self.maybe(name, expected, read)?
			.map_or_else(|| self.err(name, "missing"), Ok)
	}

	fn str(&self, name: &str) -> Checked<&'a str> {
		self.get(name, "a string", Json::str)
	}

	fn uint(&self, name: &str) -> Checked<usize> {
		self.get(name, "a count", Json::uint)
	}

	fn u64(&self, name: &str) -> Checked<u64> {
		self.get(name, "a count", Json::u64)
	}

	fn bool(&self, name: &str) -> Checked<bool> {
		self.get(name, "a bool", |value| match value {
			Json::Bool(value) => Some(*value),
			_ => None,
		})
	}

	fn one_of(&self, name: &str, names: &[&str]) -> Checked<&'a str> {
		let given = self.str(name)?;
		if names.contains(&given) {
			Ok(given)
		} else {
			self.err(name, format!("expected one of {names:?}"))
		}
	}

	/// An array's items, each with where it is.
	fn items(&self, name: &str) -> Checked<impl ExactSizeIterator<Item = (String, &'a Json)> + use<'a>> {
		let items = self.get(name, "an array", Json::array)?;
		let at = self.at(name);
		Ok(items
			.iter()
			.enumerate()
			.map(move |(i, item)| (format!("{at}[{i}]"), item)))
	}

	fn strings(&self, name: &str) -> Checked<Vec<&'a str>> {
		self.items(name)?
			.map(|(at, item)| item.str().ok_or_else(|| Invalid::new(at, "expected a string")))
			.collect()
	}

	fn counts<T>(&self, name: &str, read: impl Fn(&'a Json) -> Option<T>) -> Checked<Vec<T>> {
		self.items(name)?
			.map(|(at, item)| read(item).ok_or_else(|| Invalid::new(at, "expected a count")))
			.collect()
	}
}

struct Document<'a> {
	actors: HashSet<&'a str>,
}

impl<'a> Document<'a> {
	fn check(document: &'a Json) -> Checked {
		// Before the rest, so another version is not called malformed.
		if document.get("format").and_then(Json::str) != Some(FORMAT) {
			return Err(Invalid::new("format", format!("expected {FORMAT:?}")));
		}
		let root = Object::new(
			String::new(),
			document,
			&["format", "outcome", "path", "steps"],
			&[
				"model",
				"rule",
				"violation_kind",
				"bound",
				"matching",
				"elapsed_ms",
				"stats",
				"levels",
				"missing",
				"reached",
				"witnesses",
				"actors",
				"graph",
			],
		)?;
		let outcome = root.one_of("outcome", &["passed", "violation", "exceeded", "uncovered"])?;
		for name in ["rule", "violation_kind"] {
			root.needs(name, outcome == "violation", "`outcome` is \"violation\"")?;
		}
		for name in ["bound", "levels"] {
			root.needs(name, outcome == "exceeded", "`outcome` is \"exceeded\"")?;
		}
		for name in ["missing", "reached"] {
			root.needs(name, outcome == "uncovered", "`outcome` is \"uncovered\"")?;
		}
		for name in ["model", "rule", "matching"] {
			root.maybe(name, "a string", Json::str)?;
		}
		root.maybe("elapsed_ms", "a count", Json::u64)?;
		if let Some(stats) = document.get("stats") {
			let stats = Object::new("stats".to_owned(), stats, &STATS, &[])?;
			STATS.iter().try_for_each(|name| stats.u64(name).map(drop))?;
		}
		if let Some(bound) = document.get("bound") {
			let bound = Object::new("bound".to_owned(), bound, &["kind"], &["limit"])?;
			let kind = bound.one_of("kind", &["states", "depth", "histories", "stopped"])?;
			bound.needs("limit", kind != "stopped", "`kind` has a limit")?;
			bound.maybe("limit", "a count", Json::u64)?;
			root.counts("levels", Json::u64)?;
		}
		if outcome == "uncovered" {
			let missing = root.strings("missing")?;
			if missing.is_empty() {
				return root.err("missing", "an uncovered search missed some goal");
			}
			let mut goals = HashSet::new();
			for goal in &missing {
				if !goals.insert(*goal) {
					return root.err("missing", "a goal is named twice");
				}
			}
			for (at, goal) in root.items("reached")? {
				let goal = Object::new(at, goal, &["name", "depth"], &[])?;
				let name = goal.str("name")?;
				if !goals.insert(name) {
					return goal.err("name", "a goal is already missing or reached");
				}
				goal.u64("depth")?;
			}
		}

		let mut checker = Self { actors: HashSet::new() };
		if root.has("actors") {
			let actors = root.strings("actors")?;
			checker.actors = actors.iter().copied().collect();
			if checker.actors.len() != actors.len() {
				return root.err("actors", "an actor is named twice");
			}
		}

		let path = root.value.get("path").unwrap_or(&Json::Null);
		let path = Object::new(root.at("path"), path, &["kind"], &["stem", "cycle", "cycle_entry_step"])?;
		let live = match root.maybe("violation_kind", "a string", Json::str)? {
			Some(_) => root.one_of("violation_kind", &KINDS)? == "liveness",
			None => false,
		};
		let kind = path.one_of(
			"kind",
			match outcome {
				"violation" if live => &["lasso"],
				"violation" | "exceeded" => &["trace"],
				"uncovered" => &["none"],
				_ => &["none", "witness"],
			},
		)?;
		path.needs("stem", kind != "none", "there is a path")?;
		for name in ["cycle", "cycle_entry_step"] {
			path.needs(name, kind == "lasso", "`kind` is \"lasso\"")?;
		}
		let length = match kind {
			"none" => None,
			_ => Some((
				path.uint("stem")?,
				path.maybe("cycle", "a count", Json::uint)?.unwrap_or(0),
			)),
		};
		if let Some((stem, _)) = length
			&& kind == "lasso"
			&& path.uint("cycle_entry_step")? != stem
		{
			return path.err("cycle_entry_step", "a cycle starts where its stem ends");
		}
		checker.steps(&root, length)?;

		if root.has("witnesses") {
			if outcome != "passed" || kind != "none" {
				return root.err("witnesses", "given, though not every goal was reached");
			}
			let mut names = HashSet::new();
			for (at, witness) in root.items("witnesses")? {
				let witness = Object::new(at, witness, &["name", "steps"], &[])?;
				if !names.insert(witness.str("name")?) {
					return witness.err("name", "a witness is named twice");
				}
				let events = witness.items("steps")?.len().checked_sub(1);
				let Some(events) = events else {
					return witness.err("steps", "missing the initial state");
				};
				checker.steps(&witness, Some((events, 0)))?;
			}
		}
		if let Some(graph) = document.get("graph") {
			graph_matches(graph, &root)?;
		}
		Ok(())
	}

	/// Check the steps of `path`, which has a stem and a cycle of this many events, or no path.
	fn steps(&self, path: &Object<'a>, length: Option<(usize, usize)>) -> Checked {
		let steps = path.items("steps")?;
		let expected = length.map_or(Some(0), |(stem, cycle)| stem.checked_add(cycle)?.checked_add(1));
		if Some(steps.len()) != expected {
			return path.err("steps", "not as many as `path` says, and the initial state");
		}
		let stem = length.map_or(0, |(stem, _)| stem);
		let mut fields: Option<Json> = None;
		for (index, (at, step)) in steps.enumerate() {
			let required = ["index", "segment", "event", "state", "diff", "outputs"];
			let step = Object::new(at, step, &required, &["tasks", "flow"])?;
			if step.uint("index")? != index {
				return step.err("index", format!("expected {index}"));
			}
			let segment = if index > stem { "cycle" } else { "stem" };
			step.one_of("segment", &[segment])?;
			let outputs = step.strings("outputs")?;
			if index == 0 {
				if step.value.get("event") != Some(&Json::Null) {
					return step.err("event", "no event led to the initial state");
				}
				if !outputs.is_empty() || step.has("flow") {
					return step.err("outputs", "no event led to the initial state");
				}
			} else {
				step.str("event")?;
			}
			let state = match step.value.get("state") {
				None | Some(Json::Null) => None,
				Some(state) => {
					let state = Object::new(step.at("state"), state, &["debug", "fields"], &[])?;
					state.str("debug")?;
					let fields = state.get("fields", "a value", Some)?;
					debug::check(fields).or_else(|reason| state.err("fields", reason))?;
					Some(fields)
				}
			};
			if index > 0 && state.is_some() != fields.is_some() {
				return step.err("state", "only some steps have one");
			}
			for (at, change) in step.items("diff")? {
				let change = read_change(at.clone(), change)?;
				match &mut fields {
					Some(fields) => apply(fields, &change).map_err(|reason| Invalid::new(at, reason))?,
					None => return step.err("diff", "no previous state to differ from"),
				}
			}
			if index > 0 && fields.as_ref() != state {
				return step.err("diff", "does not lead from the previous `fields` to these");
			}
			if index == 0 {
				fields = state.cloned();
			}
			self.lanes(&step)?;
		}
		Ok(())
	}

	/// Check a step's tasks and messages.
	fn lanes(&self, step: &Object<'a>) -> Checked {
		if step.has("tasks") {
			let mut ids = HashSet::new();
			for (at, task) in step.items("tasks")? {
				let task = Object::new(at, task, &["id", "role", "state", "orphaned"], &[])?;
				if !ids.insert(task.u64("id")?) {
					return task.err("id", "another task has it");
				}
				let role = task.one_of("role", &["foreground", "background"])?;
				let state = task.one_of("state", &STATES)?;
				if task.bool("orphaned")? && (state != "parked" || role != "foreground") {
					return task.err("orphaned", "only a parked foreground task is");
				}
			}
		}
		if step.has("flow") {
			for (at, flow) in step.items("flow")? {
				let flow = Object::new(at, flow, &["from", "to", "label", "dropped"], &[])?;
				for end in ["from", "to"] {
					if !self.actors.contains(flow.str(end)?) {
						return flow.err(end, "not one of `actors`");
					}
				}
				flow.str("label")?;
				flow.bool("dropped")?;
			}
		}
		Ok(())
	}
}

fn read_change(at: String, change: &Json) -> Checked<Change> {
	let change = Object::new(at, change, &["path", "op"], &["before", "after"])?;
	let names = Op::ALL.map(|(_, name)| name);
	let name = change.one_of("op", &names)?;
	let op = Op::ALL
		.iter()
		.find_map(|(op, known)| (*known == name).then_some(*op))
		.unwrap_or(Op::Changed);
	change.needs("before", op != Op::Added, "there was a value")?;
	change.needs("after", op != Op::Removed, "there is a value")?;
	Ok(Change {
		path: change.str("path")?.to_owned(),
		op,
		before: change.value.get("before").cloned(),
		after: change.value.get("after").cloned(),
	})
}

/// Check that a graph is one, and that the document's main path runs through it.
fn graph_matches(graph: &Json, root: &Object<'_>) -> Checked {
	let graph = Object::new("graph".to_owned(), graph, &["nodes", "edges", "path"], &[])?;
	let nodes = graph.items("nodes")?.len();
	if nodes == 0 {
		return graph.err("nodes", "needs an initial state");
	}
	let mut depths = HashSet::new();
	for (at, node) in graph.items("nodes")? {
		let node = Object::new(at, node, &["debug", "depth"], &[])?;
		node.str("debug")?;
		let depth = node.uint("depth")?;
		depths.insert(depth);
		// A level needs a state above it, so this also bounds the levels a viewer draws.
		if depth >= nodes {
			return node.err("depth", "deeper than there are states");
		}
	}
	if let Some(missing) = (0..=depths.iter().copied().max().unwrap_or(0)).find(|depth| !depths.contains(depth)) {
		return graph.err("nodes", format!("missing depth {missing}"));
	}
	let mut edges = HashSet::new();
	for (at, edge) in graph.items("edges")? {
		let edge = Object::new(at, edge, &["from", "to", "event"], &[])?;
		let ends = (edge.uint("from")?, edge.uint("to")?);
		if ends.0 >= nodes || ends.1 >= nodes {
			return edge.err("to", "no such node");
		}
		edges.insert((ends.0, edge.str("event")?, ends.1));
	}
	let path = graph.counts("path", Json::uint)?;
	let steps = root.items("steps")?;
	if steps.len() != path.len() {
		return graph.err("path", "expected one node for each step");
	}
	let mut previous = None;
	for (i, ((_, step), &node)) in steps.zip(&path).enumerate() {
		let at = format!("path[{i}]");
		// Its text may not be the step's: equal states share a node, and need not print alike.
		if node >= nodes {
			return graph.err(&at, "no such node");
		}
		if let (Some(previous), Some(event)) = (previous, step.get("event").and_then(Json::str))
			&& !edges.contains(&(previous, event, node))
		{
			return graph.err(&at, "no edge leads here from the previous step");
		}
		previous = Some(node);
	}
	Ok(())
}
