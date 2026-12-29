use klaw::{Bound, Error, walk_history};

use super::model::{self, Event, Model};

mod buggy {
	use super::*;

	/// A partly full window takes a frame larger than what is left of it.
	#[test]
	fn catches() {
		for error in [model::check().unwrap_err(), model::endless().unwrap_err()] {
			assert_eq!(error.rule(), Some("OverWindow"));
			assert_eq!(*error.violation().unwrap().trace(), [Event::Send(1), Event::Send(2)]);
		}
	}

	/// The delivery brings the bytes back within the window, so only a rule kept during the step sees it.
	#[test]
	fn transient() {
		let history = [Event::Send(1), Event::Send(2), Event::Deliver];
		let mut walk = walk_history(Model { sends: Some(3) });
		let error = match walk.run(history) {
			Ok(_) => panic!("the transient rule violation must be reported"),
			Err(error) => error,
		};
		assert_eq!(error.rule(), Some("OverWindow"));
	}
}

mod fixed {
	use super::*;

	#[test]
	fn audit() {
		klaw::history(Model { sends: Some(3) })
			.max_depth(6)
			.audit()
			.check()
			.unwrap();
		klaw::history(Model { sends: None }).up_to(5).audit().check().unwrap();
	}

	#[test]
	fn witnesses() {
		let report = model::check().unwrap();
		assert!(report.stats.quiet > 0);
		assert_eq!(report.witness("drained").unwrap().len(), 6);
	}

	/// The endless model really goes on past the bound, which `max_depth` would reject.
	#[test]
	fn endless() {
		let report = model::endless().unwrap();
		assert_eq!((report.stats.quiet, report.stats.depth), (0, 5));
		let Err(Error::Exceeded(exceeded)) = klaw::history(Model { sends: None }).max_depth(5).check() else {
			panic!("the model must go on past 5 events");
		};
		assert_eq!(exceeded.bound, Bound::Depth(5));
	}
}
