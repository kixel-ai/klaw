use super::model::{self, Event};

mod buggy {
	use super::*;

	#[test]
	fn catches() {
		let error = model::check().unwrap_err();
		assert_eq!(error.rule(), Some("UncommittedVisible"));
		assert_eq!(
			error.violation().unwrap().trace(),
			&[Event::Put, Event::Flush, Event::Crash, Event::Recover]
		);
	}
}

mod fixed {
	use super::*;

	#[test]
	fn audit() {
		klaw::history(model::Model).max_depth(5).audit().check().unwrap();
		model::check().unwrap();
	}

	#[test]
	fn witnesses() {
		let report = model::check().unwrap();
		assert_eq!(
			report.witness("lost").unwrap(),
			&[Event::Put, Event::Crash, Event::Recover]
		);
		assert_eq!(
			report.witness("durable_lost").unwrap(),
			&[Event::Put, Event::Flush, Event::Crash, Event::Recover]
		);
	}

	#[test]
	fn bounded_recovery() {
		assert_eq!(model::check().unwrap().stats.depth, 5);
	}
}
