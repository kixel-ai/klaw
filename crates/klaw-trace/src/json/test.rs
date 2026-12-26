use super::*;

fn written(value: &Json) -> String {
	let mut text = String::new();
	Emitter::new(&mut text).value(value).unwrap();
	text
}

#[test]
fn documents_survive_a_round_trip() {
	for text in [
		"null",
		"[]",
		"{}",
		r#"[true,false,null,-0.5e+10,18446744073709551616]"#,
		r#"{"a":{"b":[[],[{}]]},"":"","c":"\"\\\n\r\t\u0000\u001f é 🦀"}"#,
	] {
		assert_eq!(written(&Json::parse(text).unwrap()), text);
	}
	let spaced = Json::parse(" { \"a\" : [ 1 , 2 ] } \n").unwrap();
	assert_eq!(written(&spaced), r#"{"a":[1,2]}"#);
	let escaped = Json::parse(r#""\/\b\f\u00e9\ud83e\udd80""#).unwrap();
	assert_eq!(escaped, Json::String("/\x08\x0cé🦀".to_owned()));
}

#[test]
fn counts_are_whole_and_unsigned() {
	let count = |text| Json::parse(text).unwrap().u64();
	assert_eq!(count("0"), Some(0));
	assert_eq!(count("18446744073709551615"), Some(u64::MAX));
	for text in ["18446744073709551616", "-1", "1.5", "\"1\"", "null"] {
		assert_eq!(count(text), None, "{text}");
	}
}

#[test]
fn malformed_documents_are_refused() {
	for text in [
		"",
		" ",
		"nul",
		"[",
		"[1",
		"[1,]",
		"[,1]",
		"[1 2]",
		"{",
		"{a:1}",
		r#"{"a"}"#,
		r#"{"a":1,}"#,
		r#"{"a":1 "b":2}"#,
		"01",
		"-",
		"+1",
		"1.",
		".5",
		"1e",
		"1e+",
		"--1",
		"1-2",
		"NaN",
		"\"",
		"\"\n\"",
		r#""\x""#,
		r#""\u12""#,
		r#""\u+123""#,
		r#""\ud83e""#,
		r#""\udd80""#,
		r#""\ud83ea""#,
		r#""\ud83e\u0041""#,
		"1 1",
		"// a\n1",
		"'a'",
		r#"{"a":1,"a":1}"#,
	] {
		assert!(Json::parse(text).is_err(), "{text}");
	}
	assert_eq!(Json::parse("[1, x]").unwrap_err().at, "byte 4");
}

#[test]
fn deep_nesting_is_refused_without_overflowing() {
	assert!(Json::parse(&("[".repeat(MAX_DEPTH) + &"]".repeat(MAX_DEPTH))).is_ok());
	assert!(Json::parse(&"[".repeat(1_000_000)).is_err());
}

#[test]
fn members_compare_in_any_order() {
	let parse = |text| Json::parse(text).unwrap();
	assert_eq!(parse(r#"{"a":1,"b":[2]}"#), parse(r#"{"b":[2],"a":1}"#));
	assert_ne!(parse(r#"{"a":1,"b":2}"#), parse(r#"{"a":1,"c":2}"#));
	assert_ne!(parse(r#"{"a":1}"#), parse(r#"{"a":1,"b":2}"#));
	assert_ne!(parse("[1,2]"), parse("[2,1]"));
}
