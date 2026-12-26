//! Prints a document as text: what each step changed.

use std::fmt::Write as _;

use crate::Invalid;
use crate::debug::render;
use crate::json::Json;
use crate::validate::read;

/// How [`format_diff`](crate::format_diff) prints a trace.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Format {
	/// Colored for a terminal.
	Ansi,
	/// For a pull request or issue.
	Markdown,
	/// One plain line for each step.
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

struct Printer {
	format: Format,
	out: String,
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
		// A fence longer than any run of backticks in the text, set off by spaces where it touches one.
		let longest = text.split(|c| c != '`').map(str::len).max().unwrap_or(0);
		let fence = "`".repeat(longest.saturating_add(1));
		let space = if text.is_empty() || text.starts_with('`') || text.ends_with('`') {
			" "
		} else {
			""
		};
		self.out.extend([&fence, space, &text, space, &fence]);
	}

	fn step(&mut self, step: &Json) {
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
		if index > 0 && changes.is_empty() && state.is_some() {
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

	/// Start another part of a step.
	fn part(&mut self) {
		self.out.push_str(match self.format {
			Format::Ansi => "\n   ",
			Format::Markdown => "\n  - ",
			Format::Compact => " | ",
		});
	}

	fn steps(&mut self, path: &Json, entry: Option<usize>) {
		for step in path.get("steps").and_then(Json::array).unwrap_or_default() {
			self.step(step);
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
	printer.steps(&document, entry);
	for witness in document.get("witnesses").and_then(Json::array).unwrap_or_default() {
		printer.out.push('\n');
		let name = witness.get("name").and_then(Json::str).unwrap_or_default();
		printer.put(Tone::Loud, &format!("Witness: {name}"));
		printer.out.push('\n');
		if format == Format::Markdown {
			printer.out.push('\n');
		}
		printer.steps(witness, None);
	}
	Ok(printer.out)
}
