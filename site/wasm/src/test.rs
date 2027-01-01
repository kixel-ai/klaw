//! Run both variants of each model, auditing all but the unbounded buggy MoQ model.

use std::cell::Cell;

use super::*;

#[track_caller]
fn violation(model: &str, rule: &str, stem: usize, distinct: usize) -> String {
	let json = run(&format!("model={model}&variant=buggy"), || 0.0).unwrap();
	let header = format!(
		r#"{{"elapsed_ms":0,"stats":{{"distinct":{distinct}}},"outcome":"violation","rule":"{rule}","path":{{"stem":{stem}}},"steps":["#
	);
	assert!(json.starts_with(&header), "{model}: {json}");
	assert_eq!(json.matches(r#""index":"#).count(), stem + 1);
	assert!(json.contains(r#""index":0,"event":null,"outputs":[],"diff":[]"#));
	json
}

#[track_caller]
fn passes(model: &str, distinct: usize, witnesses: &[&str]) {
	let json = run(&format!("model={model}&variant=fixed"), || 0.0).unwrap();
	let header = format!(r#"{{"elapsed_ms":0,"stats":{{"distinct":{distinct}}},"outcome":"passed","witnesses":["#);
	assert!(json.starts_with(&header), "{model}: {json}");
	assert_eq!(json.matches(r#""name":"#).count(), witnesses.len());
	for name in witnesses {
		let start = format!(r#""name":"{name}","steps":[{{"index":0,"event":null"#);
		assert!(json.contains(&start), "{model}: {name}");
	}
}

#[test]
#[cfg_attr(miri, ignore = "minutes of safe code, and `abi::test` interprets a whole model")]
fn moq_mints_credit() {
	let json = violation("moq", "WithinCredit", 6, 99);
	assert!(json.contains(r#"{"path":"groups[0].stop.0","before":"InTime","after":"Late"}"#));
	assert!(json.contains(r#"{"path":"credit","before":"1","after":"2"}"#));
	passes("moq", 208, &["every group arrives", "a late STOP_SENDING"]);
}

#[test]
#[cfg_attr(miri, ignore = "minutes of safe code, and `abi::test` interprets a whole model")]
fn ring_overwrites_a_slot() {
	let json = violation("ring", "SlotOverwritten", 6, 55);
	assert!(json.contains(r#""outputs":["push Item(0, 0)"]"#));
	assert!(json.contains(r#""event":"WriteSlot(1)","outputs":["push Item(1, 0)"]"#));
	assert!(json.contains(r#"{"path":"slots[0].0.0","before":"0","after":"1"}"#));
	passes(
		"ring",
		704,
		&[
			"a compare-and-swap fails",
			"the ring fills up",
			"a push wraps around",
			"every item is popped",
		],
	);
}

#[test]
#[cfg_attr(miri, ignore = "minutes of safe code, and `abi::test` interprets a whole model")]
fn semaphore_loses_a_wakeup() {
	let json = violation("semaphore", "LostWakeup", 5, 404);
	assert!(json.contains(r#"{"path":"waiting[1]","before":null,"after":"1"}"#));
	assert!(json.contains(r#"{"path":"waiting[1]","before":"1","after":null}"#));
	assert_eq!(json.matches(r#""tasks":["#).count(), 6);
	let last = json.rsplit_once(r#""event":"cancel task 1""#).unwrap().1;
	assert!(last.contains(r#"{"id":1,"state":"cancelled","orphaned":false}"#));
	assert!(last.contains(r#"{"id":2,"state":"parked","orphaned":false}"#));
	passes(
		"semaphore",
		985,
		&["every task finishes", "a cancelled waiter passes its wakeup on"],
	);
}

#[test]
#[cfg_attr(miri, ignore = "minutes of safe code, and `abi::test` interprets a whole model")]
fn the_clock_stops_a_search() {
	for model in catalog::MODELS {
		let request = format!("model={}&variant=fixed", model.id);
		// Advance the clock to the deadline after exploration starts.
		let readings = Cell::new(0);
		let json = run(&request, || {
			let at = readings.get();
			readings.set(at + 1);
			if at < 2 { 123.0 } else { 5123.0 }
		})
		.unwrap();
		assert!(
			json.ends_with(r#""outcome":"exceeded","bound":{"kind":"stopped"}}"#),
			"{request}"
		);
		assert!(json.contains(r#""elapsed_ms":5000"#));
	}
}

#[test]
fn missing_goals_are_json_strings() {
	#[derive(Clone, Debug, PartialEq, Eq, Hash)]
	struct Idle;
	impl klaw::Machine for Idle {
		type Event = ();

		fn events(&self, _: &mut Vec<()>) {}

		fn step(&self, _: &(), cx: klaw::Step<'_, Self>) -> klaw::Transition {
			cx.refuse()
		}

		fn quiet(&self) -> Result<(), &'static str> {
			Ok(())
		}
	}
	let result = klaw::checker(Idle)
		.cover("a\"b\\c", |_| false)
		.cover("∅\n\0", |_| false)
		.check();
	assert_eq!(
		trace::machine(7, &result, |_, _, _| unreachable!()),
		r#"{"elapsed_ms":7,"stats":{"distinct":1},"outcome":"uncovered","missing":["a\"b\\c","∅\u000a\u0000"]}"#
	);
}

#[test]
fn bad_requests_are_refused() {
	for request in [
		"",
		"variant=buggy",
		"model=moq",
		"model=raft&variant=buggy",
		"model=moq&variant=worse",
		"model=moq&variant=buggy&check=safety",
		"model=moq&model=ring&variant=fixed",
		"model=moq&variant=buggy&variant=fixed",
	] {
		assert!(
			run(request, || panic!("bad requests never start")).is_err(),
			"{request}"
		);
	}
}

#[test]
fn catalog_is_curated_and_plain() {
	assert_eq!(catalog::MODELS.map(|model| model.id), ["moq", "ring", "semaphore"]);
	let entries = catalog::MODELS.map(|model| {
		let catalog::Model {
			id,
			title,
			about,
			bug,
			fix,
			unit,
			..
		} = *model;
		for text in [id, title, about, bug, fix, unit] {
			assert!(
				!text.contains(['"', '\\']) && !text.contains(char::is_control),
				"{text}"
			);
		}
		format!(r#"{{"id":"{id}","title":"{title}","about":"{about}","bug":"{bug}","fix":"{fix}","unit":"{unit}"}}"#)
	});
	assert_eq!(catalog::json(), format!("[{}]", entries.join(",")));
}
