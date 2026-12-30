use super::model::{self, Event};

mod buggy {
	use super::*;

	#[test]
	fn catches() {
		let error = model::check().unwrap_err();
		assert_eq!(error.rule(), Some("ResetBarrier"));
		assert!(matches!(
			error.violation().unwrap().trace().events[..],
			[Event::Reset, Event::Send(bytes)] if bytes <= 2
		));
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
		assert_eq!(report.witness("reset").unwrap().events, [Event::Reset]);
		assert!(matches!(report.witness("send").unwrap().events[..], [Event::Send(bytes)] if bytes <= 2));
		assert!(matches!(
			report.witness("delayed_ack").unwrap().events[..],
			[Event::Send(sent), Event::Reset, Event::Ack(acked)] if sent > 0 && acked > 0 && acked <= sent
		));
	}

	#[test]
	fn finite_graph() {
		assert_eq!(model::check().unwrap().stats.distinct, 6);
	}
}
