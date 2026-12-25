use super::model::{self, Event};

/// A worker's lease expires, the other takes the job, and the first then completes with its old token.
fn is_stale_completion(events: &[Event]) -> bool {
	matches!(
		events,
		[Event::Acquire(first), Event::Expire, Event::Acquire(second), Event::Complete(last)]
			if first == last && first != second
	)
}

mod buggy {
	use super::*;

	#[test]
	fn catches() {
		let error = model::check().unwrap_err();
		assert_eq!(error.rule(), Some("LeaseStolen"));
		let events = &error.violation().unwrap().trace().events;
		assert!(is_stale_completion(events), "{events:?}");
	}

	#[test]
	fn walks() {
		let error = model::check().unwrap_err();
		let events = error.violation().unwrap().trace().events.clone();
		let broken = klaw::walk(model::init()).run(events).map(|_| ()).unwrap_err();
		assert_eq!(broken.rule(), Some("LeaseStolen"));
	}
}

mod fixed {
	use super::*;

	#[test]
	fn audit() {
		klaw::checker(model::init()).audit().check().unwrap();
	}

	#[test]
	fn witnesses() {
		let report = model::check().unwrap();
		let events = &report.witness("done").unwrap().events;
		assert!(
			matches!(events[..], [Event::Acquire(first), Event::Complete(last)] if first == last),
			"{events:?}"
		);
		let events = &report.witness("stale").unwrap().events;
		assert!(is_stale_completion(events), "{events:?}");
	}

	/// The prompt fixes the state and events, so a different count means ghost state or missing behavior.
	#[test]
	fn states() {
		assert_eq!(model::check().unwrap().stats.distinct, 43);
	}
}
