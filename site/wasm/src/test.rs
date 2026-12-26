//! Run both variants of each model, auditing all but the unbounded buggy MoQ model.

use std::cell::Cell;

use klaw_trace::{Format, format_diff, validate};

use super::*;

/// Check the complete trace, then read the verdict as a CLI user would.
#[track_caller]
fn trace(model: &str, variant: &str, expected: &str) -> String {
	let request = format!("model={model}&variant={variant}");
	let json = run(&request, || 0.0).unwrap();
	validate(&json).unwrap();
	let text = format_diff(&json, Format::Compact).unwrap();
	let verdict = text.lines().next().unwrap();
	assert!(verdict.contains(expected), "{request}: {verdict}");
	json
}

#[track_caller]
fn passes(model: &str, distinct: usize, witnesses: &[&str]) {
	let json = trace(model, "fixed", &format!(": Every rule holds ({distinct} distinct)"));
	assert_eq!(json.matches(r#""name":"#).count(), witnesses.len());
	for name in witnesses {
		assert!(json.contains(&format!(r#""name":"{name}""#)), "{model}: {name}");
	}
}

#[test]
fn moq_mints_credit() {
	trace("moq", "buggy", ": WithinCredit broken after 6 steps");
	passes("moq", 208, &["every group arrives", "a late STOP_SENDING"]);
}

#[test]
fn ring_overwrites_a_slot() {
	let json = trace("ring", "buggy", ": SlotOverwritten broken after 6 steps");
	assert!(json.contains(r#""outputs":["push Item(0, 0)"]"#));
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
fn semaphore_loses_a_wakeup() {
	let json = trace("semaphore", "buggy", ": LostWakeup broken after 5 steps");
	let last = json.rsplit_once(r#""tasks":["#).unwrap().1;
	assert!(last.contains(r#""state":"parked","orphaned":false"#));
	passes(
		"semaphore",
		985,
		&["every task finishes", "a cancelled waiter passes its wakeup on"],
	);
}

#[test]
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
		validate(&json).unwrap();
		assert!(json.contains(r#""bound":{"kind":"stopped"}"#), "{request}");
		assert!(json.contains(r#""elapsed_ms":5000"#));
	}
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
