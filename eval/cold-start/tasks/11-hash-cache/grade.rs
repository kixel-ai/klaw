use super::model::{self, Event};

mod buggy {
	use super::*;

	/// Evicting a dirty cache slot discards the latest write and exposes the stale backing value.
	#[test]
	fn catches() {
		let error = model::check().unwrap_err();
		assert_eq!(error.rule(), Some("LostWrite"));
		assert_eq!(
			error.violation().unwrap().trace().events,
			[Event::Write(1), Event::Evict]
		);
	}
}

mod fixed {
	use super::*;

	/// Always-128-bit matching requires a sound `Hash`; `.audit()` catches any field omitted by `Hash`.
	#[test]
	fn audit() {
		klaw::checker(model::init()).audit().check().unwrap();
	}

	#[test]
	fn witnesses() {
		let report = model::check().unwrap();
		assert_eq!(
			report.witness("evicted_clean").unwrap().events,
			[Event::Write(1), Event::Flush, Event::Evict]
		);
	}

	/// The prompt fixes the cache and expected value, so a different count means ghost state or missing behavior.
	#[test]
	fn states() {
		assert_eq!(model::check().unwrap().stats.distinct, 8);
	}
}
