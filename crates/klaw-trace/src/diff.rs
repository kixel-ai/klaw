//! What a step changed, field by field.
//!
//! A path names a field by the steps down to it, `peers["a"].slots[0].id`: `.name` for a struct's
//! field, `.0` for a tuple's, `[0]` for a list's item, `["key"]` for a map's or set's entry by its
//! key's `Debug` text as a JSON string. The empty path is the whole state.
//!
//! Applying the changes in order takes one state's fields to the next's. A list compares item by
//! item, and items are only added or removed at its end.

use crate::debug::members;
use crate::json::{Fields, Json, index, quote, unquote};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Op {
	Added,
	Removed,
	Changed,
}

impl Op {
	pub(crate) const ALL: [(Self, &str); 3] = [
		(Self::Added, "added"),
		(Self::Removed, "removed"),
		(Self::Changed, "changed"),
	];

	pub(crate) fn name(self) -> &'static str {
		match self {
			Self::Added => "added",
			Self::Removed => "removed",
			Self::Changed => "changed",
		}
	}
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Change {
	pub(crate) path: String,
	pub(crate) op: Op,
	/// `None` where it was added.
	pub(crate) before: Option<Json>,
	/// `None` where it was removed.
	pub(crate) after: Option<Json>,
}

pub(crate) fn diff(before: &Json, after: &Json) -> Vec<Change> {
	let mut changes = Vec::new();
	compare(String::new(), before, after, &mut changes);
	changes
}

fn compare(path: String, before: &Json, after: &Json, out: &mut Vec<Change>) {
	let field = |name: &str| match path.as_str() {
		"" => name.to_owned(),
		path => format!("{path}.{name}"),
	};
	match (before, after) {
		(Json::Array(a), Json::Array(b)) => {
			for (i, (before, after)) in a.iter().zip(b).enumerate() {
				compare(format!("{path}[{i}]"), before, after, out);
			}
			let item = |i: usize| format!("{path}[{i}]");
			for (i, after) in b.iter().enumerate().skip(a.len()) {
				out.push(added(item(i), after));
			}
			for (i, before) in a.iter().enumerate().skip(b.len()).rev() {
				out.push(removed(item(i), before));
			}
		}
		_ => match (entries(before), entries(after)) {
			(Some(a), Some(b)) if is_set(a) == is_set(b) || a.is_empty() || b.is_empty() => {
				let entry = |key: &str| format!("{path}[{}]", quote(key));
				compare_fields(a, b, entry, out);
			}
			_ if before.get("$type").is_some()
				&& before.get("$type") == after.get("$type")
				&& before.get("$rest") == after.get("$rest") =>
			{
				compare_fields(members(before), members(after), field, out);
			}
			_ if before != after => out.push(Change {
				path,
				op: Op::Changed,
				before: Some(before.clone()),
				after: Some(after.clone()),
			}),
			_ => {}
		},
	}
}

fn compare_fields<'a>(
	before: impl IntoIterator<Item = &'a (String, Json)> + Clone,
	after: impl IntoIterator<Item = &'a (String, Json)> + Clone,
	path: impl Fn(&str) -> String,
	out: &mut Vec<Change>,
) {
	let (a, b) = (index(before.clone()), index(after.clone()));
	for (name, before) in before {
		match b.get(name.as_str()) {
			Some(after) => compare(path(name), before, after, out),
			None => out.push(removed(path(name), before)),
		}
	}
	for (name, after) in after {
		if !a.contains_key(name.as_str()) {
			out.push(added(path(name), after));
		}
	}
}

fn added(path: String, after: &Json) -> Change {
	Change {
		path,
		op: Op::Added,
		before: None,
		after: Some(after.clone()),
	}
}

fn removed(path: String, before: &Json) -> Change {
	Change {
		path,
		op: Op::Removed,
		before: Some(before.clone()),
		after: None,
	}
}

fn entries(value: &Json) -> Option<&Fields> {
	value.get("$entries").and_then(Json::object)
}

fn is_set(entries: &Fields) -> bool {
	entries.first().is_some_and(|(_, value)| *value == Json::Null)
}

/// One step of a path.
#[derive(Debug, PartialEq, Eq)]
enum Segment {
	Field(String),
	Item(usize),
	Entry(String),
}

fn segments(path: &str) -> Option<Vec<Segment>> {
	let mut segments = Vec::new();
	let mut rest = path;
	while !rest.is_empty() {
		if let Some(inner) = rest.strip_prefix('[') {
			let (segment, after) = if inner.starts_with('"') {
				let (key, after) = unquote(inner)?;
				(Segment::Entry(key), after.strip_prefix(']')?)
			} else {
				let (item, after) = inner.split_once(']')?;
				(Segment::Item(item.parse().ok()?), after)
			};
			segments.push(segment);
			rest = after;
			continue;
		}
		if !segments.is_empty() {
			rest = rest.strip_prefix('.')?;
		}
		let (name, after) = rest.split_at_checked(rest.find(['.', '[']).unwrap_or(rest.len()))?;
		if name.is_empty() || name.starts_with('$') {
			return None;
		}
		segments.push(Segment::Field(name.to_owned()));
		rest = after;
	}
	Some(segments)
}

/// Make one change to a state's fields.
pub(crate) fn apply(state: &mut Json, change: &Change) -> Result<(), &'static str> {
	const MISSING: &str = "the previous state has no such field";
	let segments = segments(&change.path).ok_or("malformed path")?;
	let mut at = state;
	if change.op == Op::Changed {
		for segment in &segments {
			at = descend(at, segment).ok_or(MISSING)?;
		}
		if change.before.as_ref() != Some(at) {
			return Err("`before` is not the previous value");
		}
		*at = change.after.clone().ok_or("a change needs `after`")?;
		return Ok(());
	}

	let (last, parents) = segments
		.split_last()
		.ok_or("the whole state is neither added nor removed")?;
	for segment in parents {
		at = descend(at, segment).ok_or(MISSING)?;
	}
	match (last, at) {
		(Segment::Item(i), Json::Array(items)) => match &change.after {
			Some(after) if items.len() == *i => items.push(after.clone()),
			Some(_) => return Err("an item is added only at a list's end"),
			None if items.len().checked_sub(1) == Some(*i) => {
				if items.pop() != change.before {
					return Err("`before` is not the previous value");
				}
			}
			None => return Err("an item is removed only at a list's end"),
		},
		(segment, at) => {
			let (name, fields) = named(at, segment).ok_or(MISSING)?;
			let position = fields.iter().position(|(key, _)| key == name);
			match (&change.after, position) {
				(Some(after), None) => {
					// A struct's `..` stays last. A map may have a key of that text.
					let rest = match segment {
						Segment::Field(_) => fields.iter().position(|(key, _)| key == "$rest"),
						_ => None,
					};
					fields.insert(rest.unwrap_or(fields.len()), (name.to_owned(), after.clone()));
				}
				(Some(_), Some(_)) => return Err("the previous state already has the field"),
				(None, None) => return Err(MISSING),
				(None, Some(position)) => {
					if Some(fields.remove(position).1) != change.before {
						return Err("`before` is not the previous value");
					}
				}
			}
		}
	}
	Ok(())
}

fn descend<'a>(value: &'a mut Json, segment: &Segment) -> Option<&'a mut Json> {
	match (value, segment) {
		(Json::Array(items), Segment::Item(i)) => items.get_mut(*i),
		(value, segment) => {
			let (name, fields) = named(value, segment)?;
			fields
				.iter_mut()
				.find_map(|(key, value)| (key == name).then_some(value))
		}
	}
}

/// The members a field or entry is one of, and its name there.
fn named<'a, 's>(value: &'a mut Json, segment: &'s Segment) -> Option<(&'s str, &'a mut Fields)> {
	let Json::Object(fields) = value else { return None };
	match segment {
		Segment::Field(name) => fields.iter().any(|(key, _)| key == "$type").then_some((name, fields)),
		Segment::Entry(name) => fields.iter_mut().find_map(|(key, value)| match value {
			Json::Object(entries) if key == "$entries" => Some((name.as_str(), entries)),
			_ => None,
		}),
		Segment::Item(_) => None,
	}
}

#[cfg(test)]
mod test;
