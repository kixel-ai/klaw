use super::*;
use crate::debug::{check, parse, render};
use crate::test::{Random, Value, garbage, reordered};

/// The changes between two states' `Debug` texts, as `path op before after`.
fn changes(before: &str, after: &str) -> Vec<String> {
	let text = |value: Option<Json>| value.map_or("_".to_owned(), |value| crate::debug::render(&value));
	diff(&parse(before), &parse(after))
		.into_iter()
		.map(|c| format!("{} {} {} {}", c.path, c.op.name(), text(c.before), text(c.after)))
		.collect()
}

fn forward(before: &Json, changes: &[Change]) -> Json {
	let mut state = before.clone();
	for change in changes {
		apply(&mut state, change).unwrap();
	}
	state
}

#[test]
fn names_the_smallest_fields_that_changed() {
	assert_eq!(changes("A { b: 1, c: 2 }", "A { b: 1, c: 2 }"), [""; 0]);
	assert_eq!(changes("A { b: 1, c: 2 }", "A { b: 1, c: 3 }"), ["c changed 2 3"]);
	assert_eq!(
		changes("A { b: Some(B { c: (1, 2) }) }", "A { b: Some(B { c: (1, 3) }) }"),
		["b.0.c.1 changed 2 3"]
	);
	assert_eq!(changes("A { b: None }", "A { b: Some(1) }"), ["b changed None Some(1)"]);
	assert_eq!(changes("Open", "Closed"), [" changed Open Closed"]);
	assert_eq!(
		changes("[1, [2], 3]", "[1, [4], 3, 5, 6]"),
		["[1][0] changed 2 4", "[3] added _ 5", "[4] added _ 6"]
	);
	assert_eq!(changes("[1, 2, 3]", "[1]"), ["[2] removed 3 _", "[1] removed 2 _"]);
	assert_eq!(
		changes(r#"A { m: {"x": 1, "y": 2} }"#, r#"A { m: {"y": 3, "z": 4} }"#),
		[
			r#"m["\"x\""] removed 1 _"#,
			r#"m["\"y\""] changed 2 3"#,
			r#"m["\"z\""] added _ 4"#
		]
	);
	assert_eq!(changes("{}", "{B { c: 1 }}"), [r#"["B { c: 1 }"] added _ "#]);
	assert_eq!(changes("{1}", "{1: 2}"), [" changed {1} {1: 2}"]);
	assert_eq!(changes("A(10ms)", "A(20ms)"), ["0 changed 10ms 20ms"]);
	// Only the text's order differs.
	assert_eq!(changes("{1, 2}", "{2, 1}"), [""; 0]);
}

/// Any two states' changes lead from the one to the other, and are empty only between equals.
#[test]
fn changes_lead_to_the_next_state() {
	let mut random = Random::new(3);
	let mut within = 0;
	for i in 0..100_000 {
		let (before, after) = if i % 4 == 0 {
			(parse(&garbage(&mut random)), parse(&garbage(&mut random)))
		} else {
			let mut value = Value::random(&mut random, 4);
			let before = value.fields();
			value.mutate(&mut random);
			(before, value.fields())
		};
		let changes = diff(&before, &after);
		assert_eq!(changes.is_empty(), before == after, "{before:?} -> {after:?}");
		assert_eq!(forward(&before, &changes), after, "{before:?} -> {after:?}");
		for before in reordered(&before) {
			assert_eq!(forward(&before, &changes), after, "{before:?} -> {after:?}");
		}
		within += usize::from(changes.iter().any(|change| change.path.contains(['.', '['])));
	}
	assert!(within > 10_000, "only {within} deep within a state");
}

#[test]
fn fields_are_added_before_the_rest() {
	let texts = [
		"S { a: 1, .. }",
		"S { a: 1, b: T { .. }, .. }",
		"S { b: T { c: 3, .. }, .. }",
		"S { b: T { c: 3, .. }, d: (4, 5), e: 6, .. }",
		"S { .. }",
		"S { a: 1, .. }",
	];
	let mut state = parse(texts[0]);
	let mut seen = Vec::new();
	for next in &texts[1..] {
		for change in diff(&state, &parse(next)) {
			apply(&mut state, &change).unwrap();
			check(&state).unwrap();
			assert_eq!(parse(&render(&state)), state);
			seen.push(render(&state));
		}
		assert_eq!(render(&state), *next);
	}
	assert_eq!(
		seen,
		[
			"S { a: 1, b: T { .. }, .. }",
			"S { b: T { .. }, .. }",
			"S { b: T { c: 3, .. }, .. }",
			"S { b: T { c: 3, .. }, d: (4, 5), .. }",
			"S { b: T { c: 3, .. }, d: (4, 5), e: 6, .. }",
			"S { d: (4, 5), e: 6, .. }",
			"S { e: 6, .. }",
			"S { .. }",
			"S { a: 1, .. }",
		]
	);
}

#[test]
fn a_change_that_does_not_fit_is_refused() {
	let state = parse(r#"A { b: 1, list: [1, 2], map: {"k": 3}, s: {4} }"#);
	let refuse = |path: &str, before: Option<&str>, after: Option<&str>| {
		let change = Change {
			path: path.to_owned(),
			op: match (before, after) {
				(None, _) => Op::Added,
				(_, None) => Op::Removed,
				_ => Op::Changed,
			},
			before: before.map(parse),
			after: after.map(parse),
		};
		assert!(apply(&mut state.clone(), &change).is_err(), "{change:?}");
	};
	refuse("c", Some("1"), Some("2"));
	refuse("b", Some("2"), Some("3"));
	refuse("b", None, Some("3"));
	refuse("b.c", Some("1"), Some("2"));
	refuse("", None, Some("3"));
	refuse("", Some("A"), None);
	refuse("$type", Some("\"A\""), Some("\"B\""));
	refuse("list[2]", Some("1"), Some("2"));
	refuse("list[3]", None, Some("1"));
	refuse("list[0]", Some("1"), None);
	refuse("list[1]", Some("1"), None);
	refuse("list.0", Some("1"), Some("2"));
	refuse("map[0]", Some("3"), Some("4"));
	refuse("map.k", Some("3"), Some("4"));
	refuse(r#"map["k"]"#, Some("3"), Some("4"));
	refuse(r#"map["\"k\""]"#, Some("4"), None);
	for path in [
		"b.",
		".b",
		"b..c",
		"list[",
		"list[x]",
		"list[-1]",
		"map[\"",
		"map[\"k\"",
		"b c",
	] {
		refuse(path, Some("1"), Some("2"));
	}
}
