use super::*;

/// A lasso whose every text holds a terminal code.
const LASSO: &str = r#"{"format":"klaw.trace.v1","model":"m\u001b[1m","outcome":"violation","rule":"r\u001b[1m",
"violation_kind":"liveness","elapsed_ms":7,"path":{"kind":"lasso","stem":1,"cycle":1,"cycle_entry_step":1},"steps":[
{"index":0,"segment":"stem","event":null,"state":{"debug":"\u001b0","fields":0},"diff":[],"outputs":[]},
{"index":1,"segment":"stem","event":"a\u001b","state":{"debug":"0","fields":0},"diff":[],"outputs":[]},
{"index":2,"segment":"cycle","event":"b\n","state":{"debug":"0","fields":0},"diff":[],"outputs":[]}]}"#;

#[test]
fn text_stays_on_its_line_with_no_terminal_codes() {
	assert_eq!(
		Summary::new(LASSO).unwrap().to_string(),
		"model: m\\u{1b}[1m\n\
		 verdict: r\\u{1b}[1m broken by a lasso of 1 step and a cycle of 1 step\n\
		 rule: r\\u{1b}[1m\n\
		 kind: liveness\n\
		 elapsed: 7 ms\n\
		 events:\n  \
		   0: \\u{1b}0\n  \
		   1: a\\u{1b}\n  \
		   then these repeat forever:\n  \
		   2: b\\n\n"
	);
}

#[test]
fn json_keeps_the_exact_text() {
	let json = Json::parse(&Summary::new(LASSO).unwrap().to_json()).unwrap();
	let document = Json::parse(LASSO).unwrap();
	for name in ["model", "rule", "violation_kind", "elapsed_ms", "path"] {
		assert_eq!(json.get(name), document.get(name), "{name}");
	}
	assert_eq!(text(&json, "initial"), "\u{1b}0");
	let events: Vec<_> = items(&json, "events").iter().filter_map(Json::str).collect();
	assert_eq!(events, ["a\u{1b}", "b\n"]);
}
