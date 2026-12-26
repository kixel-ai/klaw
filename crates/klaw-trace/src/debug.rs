//! Reads the text `#[derive(Debug)]` prints into a tree of fields.
//!
//! The tree is JSON in which every value says what it is:
//!
//! - `true`, `42`, `1.5`, and `"text"` are themselves, and `[..]` is a list.
//! - `{"$type": "Open"}` is `Open`. With members it is a struct, `Point { x: 1 }`, or numbered
//!   from `"0"`, a tuple struct, `Some(1)`. A tuple is of type `"()"`. `"$rest": true` stands for
//!   the `..` of a struct that prints only some fields.
//! - `{"$entries": {..}}` is a map by the text of each key, or a set where each value is `null`.
//! - `{"$raw": "10ms"}` is text in no such form, or a number JSON readers would round.
//!
//! No text is refused: whatever does not parse is raw, and [`render`] gives back the text
//! exactly.

use std::collections::HashSet;

use crate::json::{Fields, Json, is_number};

/// Values nested deeper are raw.
pub(crate) const MAX_DEPTH: usize = 128;

/// The largest integer a JSON reader using doubles keeps exact, 2^53 - 1.
const MAX_SAFE: u64 = (1 << 53) - 1;

pub(crate) fn raw(text: &str) -> Json {
	Json::Object(vec![("$raw".to_owned(), Json::String(text.to_owned()))])
}

pub(crate) fn parse(text: &str) -> Json {
	let mut parser = Parser { rest: text, depth: 0 };
	match parser.value("") {
		Some(value) if parser.rest.is_empty() => value,
		_ => raw(text),
	}
}

struct Parser<'a> {
	rest: &'a str,
	depth: usize,
}

impl<'a> Parser<'a> {
	fn eat(&mut self, token: &str) -> bool {
		let rest = self.rest.strip_prefix(token);
		self.rest = rest.unwrap_or(self.rest);
		rest.is_some()
	}

	fn bump(&mut self) {
		let mut chars = self.rest.chars();
		chars.next();
		self.rest = chars.as_str();
	}

	/// The text from `start` up to here.
	fn since(&self, start: &'a str) -> &'a str {
		let len = start.len().saturating_sub(self.rest.len());
		start.get(..len).unwrap_or_default()
	}

	/// Whether a value of a container ending with `close` may end here.
	fn at_end(&self, close: &str) -> bool {
		match close {
			"" => self.rest.is_empty(),
			// A tuple of one ends in `,)`.
			")" if self.rest.starts_with(",)") => true,
			_ => self.rest.starts_with(", ") || self.rest.starts_with(close),
		}
	}

	/// A value of a container ending with `close`, raw unless all of it parses.
	fn value(&mut self, close: &str) -> Option<Json> {
		let start = self.rest;
		if self.depth < MAX_DEPTH {
			self.depth = self.depth.saturating_add(1);
			let tree = self.tree();
			self.depth = self.depth.saturating_sub(1);
			if tree.is_some() && self.at_end(close) {
				return tree;
			}
			self.rest = start;
		}
		self.skip(close, false).map(raw)
	}

	/// Pass a value of any form, up to the `, ` or `close` ending it, or `: ` if it is a `key`.
	fn skip(&mut self, close: &str, key: bool) -> Option<&'a str> {
		let start = self.rest;
		let mut open = Vec::new();
		loop {
			if open.is_empty() && (self.at_end(close) || key && self.rest.starts_with(": ")) {
				return Some(self.since(start));
			}
			match self.rest.chars().next()? {
				'"' => _ = self.quoted()?,
				'\'' => self.char(),
				c => {
					match c {
						'(' => open.push(')'),
						'[' => open.push(']'),
						'{' => open.push('}'),
						')' | ']' | '}' if open.pop() != Some(c) => return None,
						_ => {}
					}
					self.bump();
				}
			}
		}
	}

	/// Pass a string literal, returning it with its quotes.
	fn quoted(&mut self) -> Option<&'a str> {
		let start = self.rest;
		self.bump();
		loop {
			match self.rest.chars().next()? {
				'"' => {
					self.bump();
					return Some(self.since(start));
				}
				'\\' => self.bump(),
				_ => {}
			}
			self.bump();
		}
	}

	/// Pass a character literal, whose character may be a quote or bracket, or else an apostrophe.
	fn char(&mut self) {
		self.bump();
		let start = self.rest;
		if self.eat("\\u{") {
			self.rest = self.rest.trim_start_matches(|c: char| c.is_ascii_hexdigit());
			self.eat("}");
		} else {
			self.eat("\\");
			self.bump();
		}
		if !self.eat("'") {
			self.rest = start;
		}
	}

	fn tree(&mut self) -> Option<Json> {
		match self.rest.chars().next()? {
			'"' => {
				let text = self.quoted()?;
				let string = unescape(text)?;
				(format!("{string:?}") == text).then_some(Json::String(string))
			}
			'[' => {
				self.bump();
				let mut items = Vec::new();
				if !self.eat("]") {
					loop {
						items.push(self.value("]")?);
						if self.eat("]") {
							break;
						}
						self.eat(", ").then_some(())?;
					}
				}
				Some(Json::Array(items))
			}
			'{' => self.entries(),
			'(' => self.tuple("()"),
			'-' | '0'..='9' => {
				let end = self
					.rest
					.find(|c| !matches!(c, '-' | '+' | '.' | 'e' | 'E' | '0'..='9'));
				let (text, rest) = self.rest.split_at_checked(end.unwrap_or(self.rest.len()))?;
				self.rest = rest;
				is_exact(text).then(|| Json::Number(text.to_owned()))
			}
			_ => {
				let name = self.ident()?;
				match name {
					"true" => Some(Json::Bool(true)),
					"false" => Some(Json::Bool(false)),
					_ if self.eat(" { ") => self.fields(name),
					_ if self.rest.starts_with('(') => self.tuple(name),
					_ => Some(typed(name, Vec::new())),
				}
			}
		}
	}

	fn ident(&mut self) -> Option<&'a str> {
		let start = self.rest;
		if start.starts_with(|c: char| c.is_alphabetic() || c == '_') {
			self.rest = start.trim_start_matches(|c: char| c.is_alphanumeric() || c == '_');
			Some(self.since(start))
		} else {
			None
		}
	}

	/// The fields of the struct `name`, past its ` { `.
	fn fields(&mut self, name: &str) -> Option<Json> {
		let mut fields = Fields::new();
		let mut names = HashSet::new();
		loop {
			if self.eat("..") {
				fields.push(("$rest".to_owned(), Json::Bool(true)));
				self.eat(" }").then_some(())?;
				break;
			}
			let field = self.ident()?;
			self.eat(": ").then_some(())?;
			names.insert(field).then_some(())?;
			fields.push((field.to_owned(), self.value(" }")?));
			if self.eat(" }") {
				break;
			}
			self.eat(", ").then_some(())?;
		}
		Some(typed(name, fields))
	}

	fn tuple(&mut self, name: &str) -> Option<Json> {
		self.bump();
		let anonymous = name == "()";
		let mut fields = Fields::new();
		if !(anonymous && self.eat(")")) {
			loop {
				fields.push((fields.len().to_string(), self.value(")")?));
				if anonymous && fields.len() == 1 && self.eat(",)") {
					break;
				}
				if self.eat(")") {
					// `(1)` is not how a tuple prints.
					(!anonymous || fields.len() > 1).then_some(())?;
					break;
				}
				self.eat(", ").then_some(())?;
			}
		}
		Some(typed(name, fields))
	}

	/// A map or a set.
	fn entries(&mut self) -> Option<Json> {
		self.bump();
		let mut entries = Fields::new();
		let mut keys = HashSet::new();
		let mut map = None;
		if !self.eat("}") {
			loop {
				let key = self.skip("}", true)?;
				keys.insert(key).then_some(())?;
				let is_map = self.eat(": ");
				(*map.get_or_insert(is_map) == is_map).then_some(())?;
				let value = if is_map { self.value("}")? } else { Json::Null };
				entries.push((key.to_owned(), value));
				if self.eat("}") {
					break;
				}
				self.eat(", ").then_some(())?;
			}
		}
		Some(Json::Object(vec![("$entries".to_owned(), Json::Object(entries))]))
	}
}

pub(crate) fn typed(name: &str, mut fields: Fields) -> Json {
	fields.insert(0, ("$type".to_owned(), Json::String(name.to_owned())));
	Json::Object(fields)
}

/// Whether every JSON reader reads the number `text` as it is.
fn is_exact(text: &str) -> bool {
	if !is_number(text) {
		return false;
	}
	let digits = text.strip_prefix('-').unwrap_or(text);
	if digits.bytes().all(|b| b.is_ascii_digit()) {
		return text != "-0" && digits.parse().is_ok_and(|n: u64| n <= MAX_SAFE);
	}
	text.parse()
		.is_ok_and(|n: f64| n.is_finite() && format!("{n:?}") == text)
}

/// The string a quoted literal stands for. It may be wrong for a literal `Debug` never prints.
fn unescape(quoted: &str) -> Option<String> {
	let mut rest = quoted.strip_prefix('"')?.strip_suffix('"')?;
	let mut string = String::new();
	while let Some((before, after)) = rest.split_once('\\') {
		string.push_str(before);
		let mut chars = after.chars();
		let c = chars.next()?;
		rest = chars.as_str();
		string.push(match c {
			'n' => '\n',
			'r' => '\r',
			't' => '\t',
			'0' => '\0',
			'u' => {
				let (code, after) = rest.strip_prefix('{')?.split_once('}')?;
				rest = after;
				char::from_u32(u32::from_str_radix(code, 16).ok()?)?
			}
			c => c,
		});
	}
	string.push_str(rest);
	Some(string)
}

/// The text a tree was read from.
pub(crate) fn render(value: &Json) -> String {
	let mut text = String::new();
	write(value, &mut text);
	text
}

fn write(value: &Json, out: &mut String) {
	fn joined<'a>(items: impl IntoIterator<Item = (Option<&'a str>, &'a Json)>, out: &mut String) {
		for (i, (name, value)) in items.into_iter().enumerate() {
			if i > 0 {
				out.push_str(", ");
			}
			if let Some(name) = name {
				out.push_str(name);
				if *value != Json::Null {
					out.push_str(": ");
				}
			}
			if *value != Json::Null {
				write(value, out);
			}
		}
	}

	match value {
		// Only a set's values are null, which `joined` leaves out.
		Json::Null => {}
		Json::Bool(value) => out.push_str(if *value { "true" } else { "false" }),
		Json::Number(text) => out.push_str(text),
		Json::String(text) => out.push_str(&format!("{text:?}")),
		Json::Array(items) => {
			out.push('[');
			joined(items.iter().map(|item| (None, item)), out);
			out.push(']');
		}
		Json::Object(fields) => match (fields.as_slice(), value.get("$type")) {
			([(key, Json::Object(entries))], _) if key == "$entries" => {
				out.push('{');
				joined(entries.iter().map(|(key, value)| (Some(key.as_str()), value)), out);
				out.push('}');
			}
			([(key, Json::String(text))], _) if key == "$raw" => out.push_str(text),
			(_, Some(Json::String(name))) => {
				let mut fields: Vec<_> = members(value).collect();
				let rest = value.get("$rest").is_some();
				let anonymous = name == "()";
				if !anonymous {
					out.push_str(name);
				}
				if fields.iter().any(|(name, _)| name == "0") || anonymous {
					// By number, as a JSON tool may have sorted them as text, `"10"` before `"2"`.
					fields.sort_by_key(|(name, _)| (name.len(), name));
					out.push('(');
					joined(fields.iter().map(|(_, value)| (None, value)), out);
					out.push_str(if anonymous && fields.len() == 1 { ",)" } else { ")" });
				} else if rest || !fields.is_empty() {
					out.push_str(" { ");
					joined(fields.iter().map(|(name, value)| (Some(name.as_str()), value)), out);
					if rest {
						out.push_str(if fields.is_empty() { ".." } else { ", .." });
					}
					out.push_str(" }");
				}
			}
			_ => {}
		},
	}
}

/// The fields of a struct or tuple, without its `$type` and `$rest`, wherever those are.
pub(crate) fn members(value: &Json) -> impl Iterator<Item = &(String, Json)> + Clone {
	value
		.object()
		.into_iter()
		.flatten()
		.filter(|(name, _)| name != "$type" && name != "$rest")
}

/// Whether `value` is a tree this module could have read.
pub(crate) fn check(value: &Json) -> Result<(), &'static str> {
	match value {
		Json::Null => Err("null stands for nothing"),
		Json::Bool(_) | Json::Number(_) | Json::String(_) => Ok(()),
		Json::Array(items) => items.iter().try_for_each(check),
		Json::Object(fields) => match fields.as_slice() {
			[(key, Json::String(_))] if key == "$raw" => Ok(()),
			[(key, Json::Object(entries))] if key == "$entries" => {
				if entries.iter().all(|(_, value)| *value == Json::Null) {
					return Ok(());
				}
				entries.iter().try_for_each(|(_, value)| check(value))
			}
			_ if value.get("$type").and_then(Json::str).is_some() => {
				if value.get("$rest").is_some_and(|rest| *rest != Json::Bool(true)) {
					return Err("`$rest` is always true");
				}
				members(value).try_for_each(|(name, value)| {
					if name.contains(['$', '.', '[', ']']) || name.is_empty() {
						return Err("a field name is no Rust identifier or number");
					}
					check(value)
				})
			}
			_ => Err("an object must name its `$type`, or be only `$entries` or `$raw`"),
		},
	}
}

#[cfg(test)]
mod test;
