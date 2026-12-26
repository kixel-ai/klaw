//! RFC 8259 JSON: a streaming writer, and a parser for validating documents from anywhere.

use std::collections::{HashMap, HashSet};
use std::fmt;

use crate::Invalid;

/// Nesting a parsed document may have. A `Debug` tree nests at most
/// [`MAX_DEPTH`](crate::debug::MAX_DEPTH) values, each at most two of these deep.
const MAX_DEPTH: usize = 512;

/// A JSON value. A number keeps its text, so none loses precision.
#[derive(Clone, Debug)]
pub(crate) enum Json {
	Null,
	Bool(bool),
	Number(String),
	String(String),
	Array(Vec<Json>),
	Object(Fields),
}

/// An object's members, in order.
pub(crate) type Fields = Vec<(String, Json)>;

/// Members compare in any order.
impl PartialEq for Json {
	fn eq(&self, other: &Self) -> bool {
		match (self, other) {
			(Self::Null, Self::Null) => true,
			(Self::Bool(a), Self::Bool(b)) => a == b,
			(Self::Number(a), Self::Number(b)) | (Self::String(a), Self::String(b)) => a == b,
			(Self::Array(a), Self::Array(b)) => a == b,
			(Self::Object(a), Self::Object(b)) => {
				let b_index = index(b);
				a.len() == b.len() && a.iter().all(|(name, value)| b_index.get(name.as_str()) == Some(&value))
			}
			_ => false,
		}
	}
}

/// An object's members by name.
pub(crate) fn index<'a>(fields: impl IntoIterator<Item = &'a (String, Json)>) -> HashMap<&'a str, &'a Json> {
	fields.into_iter().map(|(name, value)| (name.as_str(), value)).collect()
}

impl Json {
	/// The member `name`, or `None` where there is none or this is no object.
	pub(crate) fn get(&self, name: &str) -> Option<&Json> {
		self.object()?
			.iter()
			.find_map(|(key, value)| (key == name).then_some(value))
	}

	pub(crate) fn object(&self) -> Option<&Fields> {
		match self {
			Self::Object(fields) => Some(fields),
			_ => None,
		}
	}

	pub(crate) fn array(&self) -> Option<&[Json]> {
		match self {
			Self::Array(items) => Some(items),
			_ => None,
		}
	}

	pub(crate) fn str(&self) -> Option<&str> {
		match self {
			Self::String(text) => Some(text),
			_ => None,
		}
	}

	/// A count of what the document itself holds, such as its steps. Any other is a [`u64`](Json::u64),
	/// as it may come from a host with a wider `usize`.
	pub(crate) fn uint(&self) -> Option<usize> {
		match self {
			Self::Number(text) => text.parse().ok(),
			_ => None,
		}
	}

	pub(crate) fn u64(&self) -> Option<u64> {
		match self {
			Self::Number(text) => text.parse().ok(),
			_ => None,
		}
	}

	pub(crate) fn parse(text: &str) -> Result<Self, Invalid> {
		let mut parser = Parser { rest: text, depth: 0 };
		parser.space();
		let result = parser.value().and_then(|value| {
			parser.space();
			if parser.rest.is_empty() {
				Ok(value)
			} else {
				Err("expected the end of the document")
			}
		});
		result.map_err(|reason| {
			let offset = text.len().saturating_sub(parser.rest.len());
			Invalid::new(format!("byte {offset}"), reason)
		})
	}
}

struct Parser<'a> {
	rest: &'a str,
	depth: usize,
}

type Parsed<T> = Result<T, &'static str>;

impl<'a> Parser<'a> {
	fn space(&mut self) {
		self.rest = self.rest.trim_start_matches([' ', '\t', '\n', '\r']);
	}

	fn eat(&mut self, token: &str) -> bool {
		let rest = self.rest.strip_prefix(token);
		self.rest = rest.unwrap_or(self.rest);
		rest.is_some()
	}

	fn bump(&mut self) -> Option<char> {
		let mut chars = self.rest.chars();
		let next = chars.next();
		self.rest = chars.as_str();
		next
	}

	fn value(&mut self) -> Parsed<Json> {
		if self.eat("null") {
			return Ok(Json::Null);
		}
		if self.eat("true") {
			return Ok(Json::Bool(true));
		}
		if self.eat("false") {
			return Ok(Json::Bool(false));
		}
		match self.rest.chars().next() {
			Some('"') => Ok(Json::String(self.string()?)),
			Some('[') => self.nested(|parser| parser.items("[", "]", Self::value).map(Json::Array)),
			Some('{') => self.nested(Self::object),
			Some('-' | '0'..='9') => {
				let end = self
					.rest
					.find(|c| !matches!(c, '-' | '+' | '.' | 'e' | 'E' | '0'..='9'));
				let (number, rest) = self
					.rest
					.split_at_checked(end.unwrap_or(self.rest.len()))
					.unwrap_or_default();
				if !is_number(number) {
					return Err("malformed number");
				}
				self.rest = rest;
				Ok(Json::Number(number.to_owned()))
			}
			_ => Err("expected a value"),
		}
	}

	fn nested(&mut self, parse: impl FnOnce(&mut Self) -> Parsed<Json>) -> Parsed<Json> {
		if self.depth == MAX_DEPTH {
			return Err("nested too deeply");
		}
		self.depth = self.depth.saturating_add(1);
		let value = parse(self)?;
		self.depth = self.depth.saturating_sub(1);
		Ok(value)
	}

	fn object(&mut self) -> Parsed<Json> {
		let fields = self.items("{", "}", |parser| {
			let name = parser.string()?;
			parser.space();
			if !parser.eat(":") {
				return Err("expected `:`");
			}
			parser.space();
			Ok((name, parser.value()?))
		})?;
		let mut names = HashSet::new();
		if !fields.iter().all(|(name, _)| names.insert(name.as_str())) {
			return Err("an object names a member twice");
		}
		Ok(Json::Object(fields))
	}

	/// Comma-separated items between `open` and `close`.
	fn items<T>(&mut self, open: &str, close: &str, mut item: impl FnMut(&mut Self) -> Parsed<T>) -> Parsed<Vec<T>> {
		self.eat(open);
		self.space();
		let mut items = Vec::new();
		if self.eat(close) {
			return Ok(items);
		}
		loop {
			items.push(item(self)?);
			self.space();
			if self.eat(close) {
				return Ok(items);
			}
			if !self.eat(",") {
				return Err("expected `,` or a closing bracket");
			}
			self.space();
		}
	}

	fn string(&mut self) -> Parsed<String> {
		if !self.eat("\"") {
			return Err("expected a string");
		}
		let mut text = String::new();
		loop {
			match self.bump().ok_or("unterminated string")? {
				'"' => return Ok(text),
				'\\' => text.push(self.escape()?),
				'\0'..='\x1f' => return Err("unescaped control character"),
				c => text.push(c),
			}
		}
	}

	fn escape(&mut self) -> Parsed<char> {
		Ok(match self.bump() {
			Some(c @ ('"' | '\\' | '/')) => c,
			Some('b') => '\x08',
			Some('f') => '\x0c',
			Some('n') => '\n',
			Some('r') => '\r',
			Some('t') => '\t',
			Some('u') => {
				let first = self.unit()?;
				let mut units = vec![first];
				if (0xd800..0xdc00).contains(&first) && self.eat("\\u") {
					units.push(self.unit()?);
				}
				let mut chars = char::decode_utf16(units);
				match (chars.next(), chars.next()) {
					(Some(Ok(c)), None) => c,
					_ => return Err("unpaired surrogate"),
				}
			}
			_ => return Err("unknown escape"),
		})
	}

	/// Four hexadecimal digits.
	fn unit(&mut self) -> Parsed<u16> {
		let (digits, rest) = self.rest.split_at_checked(4).ok_or("malformed \\u escape")?;
		if !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
			return Err("malformed \\u escape");
		}
		self.rest = rest;
		u16::from_str_radix(digits, 16).map_err(|_| "malformed \\u escape")
	}
}

/// Whether `text` is a JSON number.
pub(crate) fn is_number(text: &str) -> bool {
	fn digits(text: &str) -> Option<&str> {
		let rest = text.trim_start_matches(|c: char| c.is_ascii_digit());
		(rest.len() < text.len()).then_some(rest)
	}
	fn number(text: &str) -> Option<&str> {
		let text = text.strip_prefix('-').unwrap_or(text);
		let mut rest = match text.strip_prefix('0') {
			Some(rest) => rest,
			None => digits(text)?,
		};
		if let Some(fraction) = rest.strip_prefix('.') {
			rest = digits(fraction)?;
		}
		if let Some(exponent) = rest.strip_prefix(['e', 'E']) {
			rest = digits(exponent.strip_prefix(['+', '-']).unwrap_or(exponent))?;
		}
		Some(rest)
	}
	number(text) == Some("")
}

/// Writes one document a token at a time, placing its commas.
pub(crate) struct Emitter<'a> {
	out: &'a mut dyn fmt::Write,
	/// Whether something precedes the next item in its array or object.
	comma: bool,
}

impl<'a> Emitter<'a> {
	pub(crate) fn new(out: &'a mut dyn fmt::Write) -> Self {
		Self { out, comma: false }
	}

	/// Start an item, which the next one follows after a comma.
	fn item(&mut self) -> fmt::Result {
		if std::mem::replace(&mut self.comma, true) {
			self.out.write_char(',')?;
		}
		Ok(())
	}

	pub(crate) fn open(&mut self, bracket: char) -> fmt::Result {
		self.item()?;
		self.comma = false;
		self.out.write_char(bracket)
	}

	pub(crate) fn close(&mut self, bracket: char) -> fmt::Result {
		self.comma = true;
		self.out.write_char(bracket)
	}

	pub(crate) fn key(&mut self, name: &str) -> fmt::Result {
		self.item()?;
		self.comma = false;
		write_string(self.out, name)?;
		self.out.write_char(':')
	}

	pub(crate) fn string(&mut self, text: &str) -> fmt::Result {
		self.item()?;
		write_string(self.out, text)
	}

	/// A literal: `null`, a bool, or a number.
	pub(crate) fn literal(&mut self, literal: impl fmt::Display) -> fmt::Result {
		self.item()?;
		write!(self.out, "{literal}")
	}

	pub(crate) fn strings(&mut self, items: impl IntoIterator<Item = impl AsRef<str>>) -> fmt::Result {
		self.open('[')?;
		for item in items {
			self.string(item.as_ref())?;
		}
		self.close(']')
	}

	pub(crate) fn value(&mut self, value: &Json) -> fmt::Result {
		match value {
			Json::Null => self.literal("null"),
			Json::Bool(value) => self.literal(value),
			Json::Number(text) => self.literal(text),
			Json::String(text) => self.string(text),
			Json::Array(items) => {
				self.open('[')?;
				for item in items {
					self.value(item)?;
				}
				self.close(']')
			}
			Json::Object(fields) => {
				self.open('{')?;
				for (name, value) in fields {
					self.key(name)?;
					self.value(value)?;
				}
				self.close('}')
			}
		}
	}
}

pub(crate) fn write_string(out: &mut dyn fmt::Write, text: &str) -> fmt::Result {
	out.write_char('"')?;
	for c in text.chars() {
		match c {
			'"' => out.write_str("\\\"")?,
			'\\' => out.write_str("\\\\")?,
			'\n' => out.write_str("\\n")?,
			'\r' => out.write_str("\\r")?,
			'\t' => out.write_str("\\t")?,
			'\0'..='\x1f' => write!(out, "\\u{:04x}", u32::from(c))?,
			c => out.write_char(c)?,
		}
	}
	out.write_char('"')
}

/// `text` as a JSON string.
pub(crate) fn quote(text: &str) -> String {
	let mut quoted = String::new();
	// A `String` takes every write.
	let _ = write_string(&mut quoted, text);
	quoted
}

/// Read a JSON string at the start of `text`, returning what follows it.
pub(crate) fn unquote(text: &str) -> Option<(String, &str)> {
	let mut parser = Parser { rest: text, depth: 0 };
	let string = parser.string().ok()?;
	Some((string, parser.rest))
}

#[cfg(test)]
mod test;
