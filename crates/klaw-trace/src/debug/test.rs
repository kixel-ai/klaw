use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::time::Duration;

use super::*;
use crate::test::{Random, Value, garbage, reordered};

/// Read `value`'s `Debug` text, checking that nothing of it is lost.
fn read(value: impl fmt::Debug) -> Json {
	let text = format!("{value:?}");
	let tree = parse(&text);
	assert_eq!(render(&tree), text);
	check(&tree).unwrap();
	in_any_order(&tree);
	tree
}

/// Check that the order of `tree`'s members is only the order its fields print in.
fn in_any_order(tree: &Json) {
	for reordered in reordered(tree) {
		check(&reordered).unwrap();
		assert_eq!(parse(&render(&reordered)), *tree, "{reordered:?}");
	}
}

fn json(text: &str) -> Json {
	Json::parse(text).unwrap()
}

#[derive(Debug)]
struct Unit;

#[derive(Debug)]
#[expect(dead_code, reason = "only printed")]
struct Wrapper(u8);

#[derive(Debug)]
#[expect(dead_code, reason = "only printed")]
struct Point<T> {
	x: T,
	r#type: i64,
}

#[derive(Debug)]
#[expect(dead_code, reason = "only printed")]
enum Shape {
	Empty,
	Line(Point<u8>, Option<Wrapper>),
	Named { points: Vec<Point<()>>, tag: &'static str },
}

struct Custom(&'static str);

impl fmt::Debug for Custom {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.write_str(self.0)
	}
}

struct Partial;

impl fmt::Debug for Partial {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.debug_struct("Partial").field("a", &1).finish_non_exhaustive()
	}
}

struct Opaque;

impl fmt::Debug for Opaque {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.debug_struct("Opaque").finish_non_exhaustive()
	}
}

#[test]
fn derived_types() {
	assert_eq!(read(Unit), json(r#"{"$type":"Unit"}"#));
	assert_eq!(read(Wrapper(3)), json(r#"{"$type":"Wrapper","0":3}"#));
	assert_eq!(
		read(Point { x: (), r#type: -4 }),
		json(r#"{"$type":"Point","x":{"$type":"()"},"type":-4}"#)
	);
	assert_eq!(read(Shape::Empty), json(r#"{"$type":"Empty"}"#));
	assert_eq!(
		read(Shape::Line(Point { x: 1, r#type: 2 }, Some(Wrapper(3)))),
		json(
			r#"{"$type":"Line","0":{"$type":"Point","x":1,"type":2},
			"1":{"$type":"Some","0":{"$type":"Wrapper","0":3}}}"#
		)
	);
	assert_eq!(
		read(Shape::Named {
			points: vec![Point { x: (), r#type: 0 }],
			tag: "a, b } \" ' : [",
		}),
		json(
			r#"{"$type":"Named","points":[{"$type":"Point","x":{"$type":"()"},"type":0}],
			"tag":"a, b } \" ' : ["}"#
		)
	);
	assert_eq!(read(Partial), json(r#"{"$type":"Partial","a":1,"$rest":true}"#));
	assert_eq!(read(Opaque), json(r#"{"$type":"Opaque","$rest":true}"#));
}

#[test]
fn collections() {
	assert_eq!(read(Vec::<u8>::new()), json("[]"));
	assert_eq!(read([[1, 2], [3, 4]]), json("[[1,2],[3,4]]"));
	assert_eq!(read(BTreeMap::<u8, u8>::new()), json(r#"{"$entries":{}}"#));
	assert_eq!(
		read(BTreeMap::from([("a: b", vec![Some(1)]), ("}", vec![])])),
		json(r#"{"$entries":{"\"a: b\"":[{"$type":"Some","0":1}],"\"}\"":[]}}"#)
	);
	assert_eq!(
		read(BTreeMap::from([((1, 2), Wrapper(1))])),
		json(r#"{"$entries":{"(1, 2)":{"$type":"Wrapper","0":1}}}"#)
	);
	assert_eq!(
		read(BTreeSet::from([1, 2])),
		json(r#"{"$entries":{"1":null,"2":null}}"#)
	);
	assert_eq!(read(()), json(r#"{"$type":"()"}"#));
	assert_eq!(read((1,)), json(r#"{"$type":"()","0":1}"#));
	assert_eq!(
		read(((1,), true)),
		json(r#"{"$type":"()","0":{"$type":"()","0":1},"1":true}"#)
	);
}

#[test]
fn members_are_known_by_name() {
	for (text, printed) in [
		(r#"{"$rest":true,"$type":"S","a":1}"#, "S { a: 1, .. }"),
		(r#"{"$type":"S","$rest":true,"a":1}"#, "S { a: 1, .. }"),
		(r#"{"$rest":true,"$type":"S"}"#, "S { .. }"),
		(r#"{"a":{"$entries":{}},"$type":"S"}"#, "S { a: {} }"),
		(r#"{"a":"text","$type":"S"}"#, r#"S { a: "text" }"#),
		(r#"{"0":1,"$type":"()"}"#, "(1,)"),
		(
			r#"{"$type":"T","0":0,"1":1,"10":10,"2":2,"3":3,"4":4,"5":5,"6":6,"7":7,"8":8,"9":9}"#,
			"T(0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10)",
		),
	] {
		let tree = json(text);
		check(&tree).unwrap();
		assert_eq!(render(&tree), printed);
		assert_eq!(parse(printed), tree);
	}
	for text in [
		"{}",
		r#"{"a":1}"#,
		r#"{"$rest":true}"#,
		r#"{"$type":1}"#,
		r#"{"$raw":1}"#,
		r#"{"$entries":[]}"#,
		r#"{"$rest":false,"$type":"S"}"#,
		r#"{"$raw":"x","$type":"S"}"#,
		r#"{"$entries":{},"$type":"S"}"#,
		r#"{"$entries":{},"$raw":"x"}"#,
		r#"{"":1,"$type":"S"}"#,
		r#"{"a.b":1,"$type":"S"}"#,
		r#"{"a":{"b":1},"$type":"S"}"#,
	] {
		assert!(check(&json(text)).is_err(), "{text}");
	}
}

#[test]
fn numbers_a_reader_would_round_stay_text() {
	assert_eq!(read(9_007_199_254_740_991u64), json("9007199254740991"));
	assert_eq!(read(-1.5e300), json("-1.5e300"));
	assert_eq!(read(0.1f32), json("0.1"));
	assert_eq!(read(1.0), json("1.0"));
	for text in [
		"9007199254740992",
		"340282366920938463463374607431768211455",
		"-0",
		"007",
		"1.50",
		"1e400",
		"1.2.3",
	] {
		assert_eq!(parse(text), raw(text));
	}
	assert_eq!(read(f64::NAN), json(r#"{"$type":"NaN"}"#));
	assert_eq!(read(f64::NEG_INFINITY), raw("-inf"));
}

#[test]
fn strings_and_characters() {
	let text = "quote \" slash \\ line \n tab \t nul \0 accent é crab 🦀 joiner \u{200d} comma, brace }";
	assert_eq!(read(text), Json::String(text.to_owned()));
	for c in ['a', '\'', '"', '{', '\\', '\n', '\u{1b}', '🦀'] {
		assert_eq!(read(c), raw(&format!("{c:?}")));
		// A bracket or quote in a character opens nothing.
		let fields = read((c, 1));
		assert_eq!(fields.get("1"), Some(&json("1")), "{c:?}");
	}
	// Not how `Debug` escapes, so it is kept as it is.
	assert_eq!(parse(r#""\u{41}""#), raw(r#""\u{41}""#));
	assert_eq!(parse(r#""\q""#), raw(r#""\q""#));
}

#[test]
fn custom_text_is_raw_and_leaves_its_neighbors_alone() {
	let ten = Duration::from_millis(10);
	assert_eq!(
		read(Point { x: ten, r#type: 1 }),
		json(r#"{"$type":"Point","x":{"$raw":"10ms"},"type":1}"#)
	);
	for text in [
		"",
		"a b",
		"<1>",
		"127.0.0.1:80",
		"don't",
		"f(x) = [1]",
		"x{y: z}",
		"Foo::Bar(1)",
		"(1)",
		"#1",
		"é",
	] {
		assert_eq!(
			read(Point {
				x: Custom(text),
				r#type: 1
			})
			.get("x"),
			Some(&if text == "é" { typed("é", vec![]) } else { raw(text) })
		);
		if text.is_empty() {
			// `[]` holds nothing.
			continue;
		}
		assert_eq!(read([Custom(text)]), Json::Array(vec![read(Custom(text))]));
		assert_eq!(read(Some(Custom(text))).get("0"), Some(&read(Custom(text))));
	}
	// Text that breaks what holds it makes that raw, and nothing further out.
	for text in ["}", "\"", "(", "a, b", "a: 1, .., c"] {
		let inner = format!("Point {{ x: {text}, type: 1 }}");
		let outer = read((
			Custom("ok"),
			Point {
				x: Custom(text),
				r#type: 1,
			},
		));
		let balanced = text.starts_with('a');
		assert_eq!(
			outer,
			if balanced {
				typed("()", vec![("0".into(), typed("ok", vec![])), ("1".into(), raw(&inner))])
			} else {
				raw(&format!("(ok, {inner})"))
			}
		);
	}
	// Entries that cannot be told apart, or fields named twice.
	assert_eq!(parse("{1: 2, 1: 3}"), raw("{1: 2, 1: 3}"));
	assert_eq!(parse("{1, 2: 3}"), raw("{1, 2: 3}"));
	assert_eq!(parse("A { b: 1, b: 2 }"), raw("A { b: 1, b: 2 }"));
}

#[test]
fn deep_values_are_raw() {
	let nested = |depth: usize| "[".repeat(depth) + &"]".repeat(depth);
	assert_eq!(render(&parse(&nested(MAX_DEPTH))), nested(MAX_DEPTH));
	let deep = nested(100_000);
	let tree = parse(&deep);
	check(&tree).unwrap();
	assert_eq!(render(&tree), deep);
}

/// Whatever a custom `Debug` prints, nothing is lost and the tree is well formed.
#[test]
fn any_text_survives() {
	let mut random = Random::new(1);
	let mut trees = 0;
	for _ in 0..200_000 {
		let text = garbage(&mut random);
		let tree = parse(&text);
		assert_eq!(render(&tree), text);
		check(&tree).unwrap();
		in_any_order(&tree);
		trees += usize::from(tree != raw(&text));
	}
	assert!(trees > 5_000, "only {trees} parsed");
}

#[test]
fn any_standard_value_parses() {
	let mut random = Random::new(2);
	for _ in 0..20_000 {
		let value = Value::random(&mut random, 4);
		assert_eq!(read(&value), value.fields(), "{value:?}");
	}
}
