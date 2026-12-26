//! What a document says in brief: its verdict, the search's bounds and counts, and the events that lead there.

use std::fmt;

use crate::Invalid;
use crate::json::{Emitter, Json};
use crate::text::{safe, verdict};
use crate::validate::read;

/// The members a summary copies from its document, in order.
const COPIED: [&str; 11] = [
	"model",
	"outcome",
	"rule",
	"violation_kind",
	"bound",
	"levels",
	"missing",
	"reached",
	"matching",
	"elapsed_ms",
	"stats",
];

/// The verdict of a `klaw.trace.v1` document and the events that reproduce it, without the states.
///
/// Its `Display` is for people, and [`to_json`](Summary::to_json) for programs.
#[derive(Clone, Debug)]
pub struct Summary {
	document: Json,
}

impl Summary {
	/// Summarize a document, or say why it is not one.
	pub fn new(json: &str) -> Result<Self, Invalid> {
		Ok(Self { document: read(json)? })
	}

	/// One JSON object: the document's own `model`, `outcome`, `rule`, `violation_kind`, `bound`,
	/// `levels`, `missing`, `reached`, `matching`, `elapsed_ms`, `stats`, and `path`, each where it
	/// has one, and:
	///
	/// - `verdict`, in one line.
	/// - `initial`, the initial state's `Debug` text, or `null` where there is no path or no state.
	/// - `events`, the `Debug` text of each event of the path. The last `path.cycle` of them repeat.
	/// - `witnesses`, a `{ name, initial, events }` for each goal a passing search reached.
	pub fn to_json(&self) -> String {
		let mut json = String::new();
		// A `String` takes every write.
		let _ = self.emit(&mut Emitter::new(&mut json));
		json
	}

	fn emit(&self, json: &mut Emitter<'_>) -> fmt::Result {
		json.open('{')?;
		json.key("verdict")?;
		json.string(&verdict(&self.document))?;
		for name in COPIED.into_iter().chain(["path"]) {
			if let Some(value) = self.document.get(name) {
				json.key(name)?;
				json.value(value)?;
			}
		}
		emit_events(json, &self.document)?;
		json.key("witnesses")?;
		json.open('[')?;
		for witness in items(&self.document, "witnesses") {
			json.open('{')?;
			json.key("name")?;
			json.string(text(witness, "name"))?;
			emit_events(json, witness)?;
			json.close('}')?;
		}
		json.close(']')?;
		json.close('}')
	}
}

impl fmt::Display for Summary {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		let document = &self.document;
		if let Some(model) = document.get("model").and_then(Json::str) {
			writeln!(f, "model: {}", safe(model))?;
		}
		writeln!(f, "verdict: {}", safe(&verdict(document)))?;
		if document.get("rule").is_some() {
			writeln!(f, "rule: {}", safe(text(document, "rule")))?;
			writeln!(f, "kind: {}", text(document, "violation_kind"))?;
		}
		if let Some(bound) = document.get("bound") {
			write!(f, "bound: {}", text(bound, "kind"))?;
			if let Some(limit) = bound.get("limit").and_then(Json::uint) {
				write!(f, " {limit}")?;
			}
			writeln!(f)?;
			let levels: Vec<_> = items(document, "levels")
				.iter()
				.filter_map(Json::uint)
				.map(|level| level.to_string())
				.collect();
			writeln!(f, "levels: {}", levels.join(" "))?;
		}
		for goal in items(document, "reached") {
			let depth = goal.get("depth").and_then(Json::uint).unwrap_or(0);
			writeln!(f, "reached: {} at depth {depth}", safe(text(goal, "name")))?;
		}
		if let Some(matching) = document.get("matching").and_then(Json::str) {
			writeln!(f, "matching: {}", safe(matching))?;
		}
		if let Some(elapsed) = document.get("elapsed_ms").and_then(Json::uint) {
			writeln!(f, "elapsed: {elapsed} ms")?;
		}
		if let Some(stats) = document.get("stats").and_then(Json::object) {
			let stats: Vec<_> = stats
				.iter()
				.filter_map(|(name, count)| Some(format!("{} {name}", count.uint()?)))
				.collect();
			writeln!(f, "stats: {}", stats.join(", "))?;
		}
		let path = document.get("path");
		let count = |name| path.and_then(|path| path.get(name)).and_then(Json::uint);
		if !items(document, "steps").is_empty() {
			write_events(f, "events", document, count("cycle_entry_step"), count("cycle"))?;
		}
		for witness in items(document, "witnesses") {
			let title = format!("witness {}", safe(text(witness, "name")));
			write_events(f, &title, witness, None, None)?;
		}
		Ok(())
	}
}

/// The string `name` of a checked document, which has it.
fn text<'a>(value: &'a Json, name: &str) -> &'a str {
	value.get(name).and_then(Json::str).unwrap_or_default()
}

/// The array `name`, empty where there is none.
fn items<'a>(value: &'a Json, name: &str) -> &'a [Json] {
	value.get(name).and_then(Json::array).unwrap_or_default()
}

fn events(path: &Json) -> impl Iterator<Item = &str> {
	// Only the initial state has no event.
	items(path, "steps")
		.iter()
		.filter_map(|step| step.get("event").and_then(Json::str))
}

fn initial(path: &Json) -> Option<&str> {
	items(path, "steps")
		.first()
		.and_then(|step| step.get("state"))
		.and_then(|state| state.get("debug"))
		.and_then(Json::str)
}

fn emit_events(json: &mut Emitter<'_>, path: &Json) -> fmt::Result {
	json.key("initial")?;
	match initial(path) {
		Some(state) => json.string(state)?,
		None => json.literal("null")?,
	}
	json.key("events")?;
	json.strings(events(path))
}

/// Write the initial state and the events of `path`, whose cycle starts after event `entry`.
fn write_events(
	f: &mut fmt::Formatter<'_>,
	title: &str,
	path: &Json,
	entry: Option<usize>,
	cycle: Option<usize>,
) -> fmt::Result {
	writeln!(f, "{title}:")?;
	let initial = initial(path).map_or_else(|| "the empty history".to_owned(), safe);
	let taken = events(path).map(safe);
	for (index, line) in std::iter::once(initial).chain(taken).enumerate() {
		writeln!(f, "  {index}: {line}")?;
		if entry == Some(index) {
			f.write_str(match cycle {
				Some(0) => "  then nothing changes, forever\n",
				_ => "  then these repeat forever:\n",
			})?;
		}
	}
	Ok(())
}

#[cfg(test)]
mod test;
