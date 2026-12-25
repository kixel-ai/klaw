use super::model::{self, Event};

mod buggy {
	use super::*;

	/// An open connection runs out of retries and claims a clean close.
	#[test]
	fn catches() {
		let error = model::check().unwrap_err();
		assert_eq!(error.rule(), Some("DrainedFirst"));
		let violation = error.violation().unwrap();
		assert!(!violation.is_lasso());
		assert_eq!(
			violation.trace().events,
			[Event::Timeout, Event::Timeout, Event::Timeout]
		);
	}
}

mod fixed {
	use super::*;

	#[test]
	fn audit() {
		klaw::checker(model::init()).audit().check().unwrap();
		model::check().unwrap();
	}

	#[test]
	fn witnesses() {
		let report = model::check().unwrap();
		assert_eq!(report.witness("closed").unwrap().events, [Event::Shutdown, Event::Ack]);
		assert_eq!(report.witness("aborted").unwrap().events, [Event::Abort]);
	}

	#[test]
	fn deadline() {
		assert_eq!(model::WORST, 6);
	}

	/// The prompt fixes the state and events, so a different count means ghost state or missing behavior.
	#[test]
	fn states() {
		assert_eq!(model::check().unwrap().stats.distinct, 12);
	}
}
