//! Prints a document as text: what each step changed.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use crate::Invalid;
use crate::debug::{members, render};
use crate::json::Json;
use crate::validate::read;

/// How to print a trace diff or a single step.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Format {
	/// Colored for a terminal.
	Ansi,
	/// For a pull request or issue.
	Markdown,
	/// Plain text. A diff uses one line per step.
	Compact,
}

/// What a piece of text says, which colors it.
#[derive(Clone, Copy)]
enum Tone {
	Bad,
	Good,
	Loud,
	Dim,
	Plain,
}

impl Tone {
	fn task(state: &str, orphaned: bool) -> Self {
		if orphaned {
			Self::Bad
		} else if state == "done" {
			Self::Good
		} else {
			Self::Dim
		}
	}
}

struct Printer {
	format: Format,
	out: String,
}

/// A Markdown fence longer than any run of backticks in the text.
fn fence(text: &str, minimum: usize) -> String {
	let longest = text.split(|c| c != '`').map(str::len).max().unwrap_or(0);
	"`".repeat(minimum.max(longest.saturating_add(1)))
}

/// `text`, which may be anything a trace holds, on one line and with no terminal codes.
pub(crate) fn safe(text: &str) -> String {
	let mut safe = String::new();
	for c in text.chars() {
		if c.is_control() {
			safe.extend(c.escape_default());
		} else {
			safe.push(c);
		}
	}
	safe
}

impl Printer {
	fn put(&mut self, tone: Tone, text: &str) {
		let text = safe(text);
		match (self.format, tone) {
			(Format::Ansi, Tone::Plain) => self.out.push_str(&text),
			(Format::Ansi, tone) => {
				let code = match tone {
					Tone::Bad => 31,
					Tone::Good => 32,
					Tone::Loud => 1,
					Tone::Dim | Tone::Plain => 2,
				};
				// A `String` takes every write.
				let _ = write!(self.out, "\x1b[{code}m{text}\x1b[0m");
			}
			(Format::Markdown, Tone::Loud) => {
				self.out.push_str("**");
				self.escape(&text);
				self.out.push_str("**");
			}
			(Format::Markdown, _) => self.escape(&text),
			(Format::Compact, _) => self.out.push_str(&text),
		}
	}

	/// Write prose that Markdown shows as it is.
	fn escape(&mut self, text: &str) {
		for c in text.chars() {
			if matches!(
				c,
				'\\' | '`' | '*' | '_' | '[' | ']' | '<' | '>' | '&' | '#' | '|' | '~' | '@'
			) {
				self.out.push('\\');
			}
			self.out.push(c);
		}
	}

	/// Write Rust text.
	fn code(&mut self, tone: Tone, text: &str) {
		if self.format != Format::Markdown {
			return self.put(tone, text);
		}
		let text = safe(text);
		let fence = fence(&text, 1);
		let space = if text.is_empty() || text.starts_with('`') || text.ends_with('`') {
			" "
		} else {
			""
		};
		self.out.extend([&fence, space, &text, space, &fence]);
	}

	fn step(&mut self, step: &Json, previous_tasks: &mut Option<BTreeMap<u64, (String, String, bool)>>) {
		let index = step.get("index").and_then(Json::uint).unwrap_or(0);
		if self.format == Format::Markdown {
			self.out.push_str("- ");
		}
		self.put(Tone::Dim, &format!("{index}: "));
		let state = step
			.get("state")
			.and_then(|state| state.get("debug"))
			.and_then(Json::str);
		match step.get("event").and_then(Json::str) {
			Some(event) => self.code(Tone::Loud, event),
			None => self.code(Tone::Plain, state.unwrap_or("the empty history")),
		}
		let changes = step.get("diff").and_then(Json::array).unwrap_or_default();
		for change in changes {
			self.part();
			self.change(change);
		}
		let mut diagnostic = false;
		if let Some(tasks) = step.get("tasks").and_then(Json::array) {
			let current: BTreeMap<_, _> = tasks
				.iter()
				.filter_map(|task| {
					Some((
						task.get("id")?.u64()?,
						(
							task.get("role")?.str()?.to_owned(),
							task.get("state")?.str()?.to_owned(),
							matches!(task.get("orphaned"), Some(Json::Bool(true))),
						),
					))
				})
				.collect();
			if index == 0 {
				self.part();
				self.put(Tone::Dim, if current.is_empty() { "tasks: none" } else { "tasks: " });
				for (n, (id, (role, state, orphaned))) in current.iter().enumerate() {
					if n > 0 {
						self.put(Tone::Dim, ", ");
					}
					self.put(
						Tone::task(state, *orphaned),
						&format!(
							"task {id} {state}{}{}",
							if *orphaned { " (orphaned)" } else { "" },
							if role == "background" { " (bg)" } else { "" }
						),
					);
				}
				diagnostic = true;
			} else if index > 0 {
				for (id, (role, state, orphaned)) in &current {
					let before = previous_tasks.as_ref().and_then(|tasks| tasks.get(id));
					let changed = before
						.is_none_or(|(_, old_state, old_orphaned)| old_state != state || old_orphaned != orphaned);
					if !changed {
						continue;
					}
					self.part();
					let tone = Tone::task(state, *orphaned);
					self.put(tone, &format!("task {id}: "));
					if let Some((_, old_state, old_orphaned)) = before {
						self.put(Tone::Dim, old_state);
						self.put(Tone::Dim, " → ");
						if *old_orphaned != *orphaned {
							self.put(tone, &format!("{state}{}", if *orphaned { " (orphaned)" } else { "" }));
						} else {
							self.put(
								tone,
								&format!("{state}{}", if role == "background" { " (bg)" } else { "" }),
							);
						}
					} else {
						self.put(
							tone,
							&format!(
								"{state}{}{}",
								if *orphaned { " (orphaned)" } else { "" },
								if role == "background" { " (bg)" } else { "" }
							),
						);
					}
					diagnostic = true;
				}
			}
			*previous_tasks = Some(current);
		}
		for flow in step.get("flow").and_then(Json::array).unwrap_or_default() {
			self.part();
			self.flow(flow);
			diagnostic = true;
		}
		if index > 0 && changes.is_empty() && state.is_some() && !diagnostic {
			self.part();
			self.put(Tone::Dim, "unchanged");
		}
		let outputs = step.get("outputs").and_then(Json::array).unwrap_or_default();
		for output in outputs.iter().filter_map(Json::str) {
			self.part();
			self.put(Tone::Dim, "emits ");
			self.code(Tone::Plain, output);
		}
		self.out.push('\n');
	}

	fn flow(&mut self, flow: &Json) {
		let from = flow.get("from").and_then(Json::str).unwrap_or_default();
		let to = flow.get("to").and_then(Json::str).unwrap_or_default();
		let label = flow.get("label").and_then(Json::str).unwrap_or_default();
		let dropped = matches!(flow.get("dropped"), Some(Json::Bool(true)));
		self.put(
			if dropped { Tone::Bad } else { Tone::Plain },
			&if from == to {
				format!("{from} ↻ {label}{}", if dropped { " (dropped)" } else { "" })
			} else if dropped {
				format!("{from} ✕ {to}: {label} (dropped)")
			} else {
				format!("{from} → {to}: {label}")
			},
		);
	}

	fn change(&mut self, change: &Json) {
		let path = change.get("path").and_then(Json::str).unwrap_or_default();
		if !path.is_empty() {
			self.code(Tone::Plain, path);
			self.out.push_str(": ");
		}
		// The value of a set's entry is null, and its key says it all.
		let (before, after) = (change.get("before").map(render), change.get("after").map(render));
		match (before, after) {
			(Some(before), Some(after)) => {
				if !before.is_empty() {
					self.code(Tone::Bad, &before);
				}
				self.out.push_str(" → ");
				if !after.is_empty() {
					self.code(Tone::Good, &after);
				}
			}
			(None, Some(after)) => {
				self.put(Tone::Good, "+");
				if !after.is_empty() {
					self.code(Tone::Good, &after);
				}
			}
			(Some(before), None) => {
				self.put(Tone::Bad, "-");
				if !before.is_empty() {
					self.code(Tone::Bad, &before);
				}
			}
			(None, None) => {}
		}
	}

	/// Start another part of a step.
	fn part(&mut self) {
		self.out.push_str(match self.format {
			Format::Ansi => "\n   ",
			Format::Markdown => "\n  - ",
			Format::Compact => " | ",
		});
	}

	fn steps(&mut self, path: &Json, entry: Option<usize>) {
		let mut previous_tasks = None;
		for step in path.get("steps").and_then(Json::array).unwrap_or_default() {
			self.step(step, &mut previous_tasks);
			if entry.is_some() && step.get("index").and_then(Json::uint) == entry {
				if self.format == Format::Markdown {
					self.out.push('\n');
				}
				let cycle = path.get("path").and_then(|path| path.get("cycle")).and_then(Json::uint);
				self.put(
					Tone::Loud,
					if cycle == Some(0) {
						"then nothing changes, forever"
					} else {
						"then these steps repeat forever:"
					},
				);
				self.out.push('\n');
				if self.format == Format::Markdown {
					self.out.push('\n');
				}
			}
		}
	}
}

/// The verdict in one line, such as `CompletedAfterCancel broken after 4 steps`.
pub(crate) fn verdict(document: &Json) -> String {
	let text = |name| document.get(name).and_then(Json::str).unwrap_or_default();
	let path = |name| {
		let count = document
			.get("path")
			.and_then(|path| path.get(name))
			.and_then(Json::uint);
		count.map_or_else(String::new, |n| format!("{n} step{}", if n == 1 { "" } else { "s" }))
	};
	match text("outcome") {
		"violation" if path("cycle").is_empty() => format!("{} broken after {}", text("rule"), path("stem")),
		"violation" => format!(
			"{} broken by a lasso of {} and a cycle of {}",
			text("rule"),
			path("stem"),
			path("cycle")
		),
		"exceeded" => {
			let bound = document.get("bound");
			let kind = bound
				.and_then(|bound| bound.get("kind"))
				.and_then(Json::str)
				.unwrap_or_default();
			match bound.and_then(|bound| bound.get("limit")).and_then(Json::u64) {
				Some(limit) => format!("No verdict: exceeded the bound of {limit} ({kind})"),
				None => "No verdict: the caller stopped the search".to_owned(),
			}
		}
		"uncovered" => {
			let missing = document.get("missing").and_then(Json::array).unwrap_or_default();
			let missing: Vec<_> = missing.iter().filter_map(Json::str).collect();
			format!("Every rule holds, but no state covers: {}", missing.join(", "))
		}
		_ if path("stem").is_empty() => "Every rule holds".to_owned(),
		_ => format!("Reached after {}", path("stem")),
	}
}

pub(crate) fn format_diff(json: &str, format: Format) -> Result<String, Invalid> {
	format_diff_witness(json, format, None)
}

pub(crate) fn format_diff_witness(json: &str, format: Format, selected: Option<&str>) -> Result<String, Invalid> {
	let document = read(json)?;
	let mut printer = Printer {
		format,
		out: String::new(),
	};
	if let Some(model) = document.get("model").and_then(Json::str) {
		printer.put(Tone::Plain, &format!("{model}: "));
	}
	let tone = match document.get("outcome").and_then(Json::str) {
		Some("passed") => Tone::Good,
		_ if format == Format::Markdown => Tone::Loud,
		_ => Tone::Bad,
	};
	printer.put(tone, &verdict(&document));
	if let Some(states) = document
		.get("stats")
		.and_then(|stats| stats.get("distinct"))
		.and_then(Json::u64)
	{
		printer.put(Tone::Dim, &format!(" ({states} distinct)"));
	}
	printer.out.push('\n');
	let entry = document
		.get("path")
		.and_then(|path| path.get("cycle_entry_step"))
		.and_then(Json::uint);
	if format == Format::Markdown {
		printer.out.push('\n');
	}
	if selected.is_none() {
		printer.steps(&document, entry);
	}
	let witnesses = document.get("witnesses").and_then(Json::array).unwrap_or_default();
	if let Some(selected) = selected {
		let witness = selected_path(&document, Some(selected))?;
		printer.out.push('\n');
		printer.put(Tone::Loud, &format!("Witness: {selected}"));
		printer.out.push('\n');
		if format == Format::Markdown {
			printer.out.push('\n');
		}
		printer.steps(witness, None);
	} else {
		for witness in witnesses {
			printer.out.push('\n');
			let name = witness.get("name").and_then(Json::str).unwrap_or_default();
			printer.put(Tone::Loud, &format!("Witness: {name}"));
			printer.out.push('\n');
			if format == Format::Markdown {
				printer.out.push('\n');
			}
			printer.steps(witness, None);
		}
	}
	Ok(printer.out)
}

/// Return the last step index of the main path or a named witness.
pub(crate) fn last_step(json: &str, selected: Option<&str>) -> Result<usize, Invalid> {
	let document = read(json)?;
	let steps = selected_steps(&document, selected)?;
	steps
		.len()
		.checked_sub(1)
		.ok_or_else(|| Invalid::new("steps", "the selected trace has no steps"))
}

/// Print one step with its complete diagnostic information.
pub(crate) fn format_step(json: &str, index: usize, format: Format, selected: Option<&str>) -> Result<String, Invalid> {
	let document = read(json)?;
	let step = step_at(&document, index, selected)?;
	Ok(step_text(step, format))
}

/// Return one validated step object as JSON.
pub(crate) fn step_json(json: &str, index: usize, selected: Option<&str>) -> Result<String, Invalid> {
	let document = read(json)?;
	let step = step_at(&document, index, selected)?;
	let mut out = String::new();
	let _ = crate::json::Emitter::new(&mut out).value(step);
	Ok(out)
}

fn step_at<'a>(document: &'a Json, index: usize, selected: Option<&str>) -> Result<&'a Json, Invalid> {
	let steps = selected_steps(document, selected)?;
	steps.get(index).ok_or_else(|| {
		let last = steps.len().saturating_sub(1);
		Invalid::new(
			"step",
			format!("index {index} is out of bounds (valid range 0..={last})"),
		)
	})
}

fn selected_steps<'a>(document: &'a Json, selected: Option<&str>) -> Result<&'a [Json], Invalid> {
	let path = selected_path(document, selected)?;
	let steps = path.get("steps").and_then(Json::array).unwrap_or_default();
	// Every validated path, including a witness, has at least its initial step.
	if steps.is_empty() {
		let names: Vec<_> = document
			.get("witnesses")
			.and_then(Json::array)
			.unwrap_or_default()
			.iter()
			.filter_map(|witness| witness.get("name").and_then(Json::str))
			.collect();
		let reason = if names.is_empty() {
			"the trace has no main path or witnesses".to_owned()
		} else {
			format!(
				"the trace has no main path; pass --witness <name> (available witnesses: {})",
				names.join(", ")
			)
		};
		return Err(Invalid::new("path", reason));
	}
	Ok(steps)
}

fn selected_path<'a>(document: &'a Json, selected: Option<&str>) -> Result<&'a Json, Invalid> {
	if let Some(selected) = selected {
		let witnesses = document.get("witnesses").and_then(Json::array).unwrap_or_default();
		let Some(witness) = witnesses
			.iter()
			.find(|witness| witness.get("name").and_then(Json::str) == Some(selected))
		else {
			let names: Vec<_> = witnesses
				.iter()
				.filter_map(|witness| witness.get("name").and_then(Json::str))
				.collect();
			let reason = if names.is_empty() {
				"the trace has no witnesses".to_owned()
			} else {
				format!(
					"unknown witness {selected:?}; available witnesses: {}",
					names.join(", ")
				)
			};
			return Err(Invalid::new("witness", reason));
		};
		return Ok(witness);
	}
	Ok(document)
}

fn step_text(step: &Json, format: Format) -> String {
	let mut printer = Printer {
		format,
		out: String::new(),
	};
	let index = step.get("index").and_then(Json::uint).unwrap_or(0);
	let segment = step.get("segment").and_then(Json::str).unwrap_or("stem");
	let event = step.get("event").and_then(Json::str).unwrap_or("initial state");
	printer.put(Tone::Loud, &format!("index {index}  segment {segment}  event"));
	printer.out.push(' ');
	printer.code(Tone::Loud, event);
	printer.out.push('\n');

	let changes = step.get("diff").and_then(Json::array).unwrap_or_default();
	if !changes.is_empty() {
		section(&mut printer, "diff:");
		for change in changes {
			printer.out.push_str("  - ");
			printer.change(change);
			printer.out.push('\n');
		}
	}

	let outputs = step.get("outputs").and_then(Json::array).unwrap_or_default();
	if !outputs.is_empty() {
		section(&mut printer, "outputs:");
		for output in outputs.iter().filter_map(Json::str) {
			printer.out.push_str("  - ");
			printer.code(Tone::Plain, output);
			printer.out.push('\n');
		}
	}

	if let Some(tasks) = step.get("tasks").and_then(Json::array) {
		section(&mut printer, "tasks:");
		for task in tasks {
			let id = task.get("id").and_then(Json::u64).unwrap_or_default();
			let role = task.get("role").and_then(Json::str).unwrap_or_default();
			let state = task.get("state").and_then(Json::str).unwrap_or_default();
			let orphaned = matches!(task.get("orphaned"), Some(Json::Bool(true)));
			let suffix = if orphaned { " (orphaned)" } else { "" };
			printer.out.push_str("  - ");
			printer.put(Tone::task(state, orphaned), &format!("{id}: {role} {state}{suffix}"));
			printer.out.push('\n');
		}
	}

	if let Some(flow) = step.get("flow").and_then(Json::array) {
		section(&mut printer, "flow:");
		for message in flow {
			printer.out.push_str("  - ");
			printer.flow(message);
			printer.out.push('\n');
		}
	}

	section(&mut printer, "state:");
	match step.get("state").and_then(|state| state.get("fields")) {
		Some(fields) => {
			let tree = tree(fields, 2);
			if format == Format::Markdown {
				let fence = fence(&tree, 3);
				let _ = writeln!(printer.out, "{fence}text\n{tree}\n{fence}");
			} else {
				for line in tree.lines() {
					printer.put(Tone::Plain, line);
					printer.out.push('\n');
				}
			}
		}
		None => {
			printer.out.push_str("  ");
			printer.put(Tone::Dim, "no state recorded");
			printer.out.push('\n');
		}
	}
	printer.out
}

fn section(printer: &mut Printer, text: &str) {
	if printer.format == Format::Markdown {
		// End the previous paragraph or list before the next heading.
		printer.out.push('\n');
		printer.put(Tone::Loud, text.trim_end_matches(':'));
	} else {
		printer.put(Tone::Dim, text);
	}
	printer.out.push('\n');
}

fn tree(value: &Json, indent: usize) -> String {
	let mut out = String::new();
	write_tree(value, indent, &mut out);
	out
}

fn write_tree(value: &Json, indent: usize, out: &mut String) {
	let spaces = |n| " ".repeat(n);
	match value {
		Json::Null => {}
		Json::Bool(_) | Json::Number(_) | Json::String(_) => out.push_str(&render(value)),
		Json::Array(items) => {
			if items.is_empty() {
				out.push_str("[]");
				return;
			}
			out.push_str("[\n");
			for (i, item) in items.iter().enumerate() {
				out.push_str(&spaces(indent));
				write_tree(item, indent.saturating_add(2), out);
				if i.saturating_add(1) != items.len() {
					out.push(',');
				}
				out.push('\n');
			}
			out.push_str(&spaces(indent.saturating_sub(2)));
			out.push(']');
		}
		Json::Object(fields) => {
			if let [(key, Json::Object(entries))] = fields.as_slice()
				&& key == "$entries"
			{
				if entries.is_empty() {
					out.push_str("{}");
					return;
				}
				out.push_str("{\n");
				for (i, (key, item)) in entries.iter().enumerate() {
					out.push_str(&spaces(indent));
					out.push_str(&safe(key));
					if *item != Json::Null {
						out.push_str(": ");
						write_tree(item, indent.saturating_add(2), out);
					}
					if i.saturating_add(1) != entries.len() {
						out.push(',');
					}
					out.push('\n');
				}
				out.push_str(&spaces(indent.saturating_sub(2)));
				out.push('}');
				return;
			}
			if let [(key, Json::String(text))] = fields.as_slice()
				&& key == "$raw"
			{
				out.push_str(&safe(text));
				return;
			}
			if let Some(Json::String(name)) = value.get("$type") {
				let mut fields: Vec<_> = members(value).collect();
				let tuple = name == "()" || fields.iter().any(|(key, _)| key == "0");
				if name != "()" {
					out.push_str(&safe(name));
				}
				if tuple {
					fields.sort_by_key(|(key, _)| (key.len(), key));
					out.push('(');
					for (i, (_, item)) in fields.iter().enumerate() {
						if i > 0 {
							out.push_str(", ");
						}
						write_tree(item, indent, out);
					}
					if name == "()" && fields.len() == 1 {
						out.push(',');
					}
					out.push(')');
				} else if !fields.is_empty() || value.get("$rest").is_some() {
					out.push_str(" {\n");
					for (i, (key, item)) in fields.iter().enumerate() {
						out.push_str(&spaces(indent));
						out.push_str(&safe(key));
						out.push_str(": ");
						write_tree(item, indent.saturating_add(2), out);
						if i.saturating_add(1) != fields.len() || value.get("$rest").is_some() {
							out.push(',');
						}
						out.push('\n');
					}
					if value.get("$rest").is_some() {
						out.push_str(&spaces(indent));
						out.push_str("..");
						out.push('\n');
					}
					out.push_str(&spaces(indent.saturating_sub(2)));
					out.push('}');
				}
				return;
			}
			out.push_str(&safe(&render(value)));
		}
	}
}
