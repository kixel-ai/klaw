use super::model::{self, Event, Model};

/// Deliver the messages numbered 0 to 6 as soon as each is sent, then take `events`.
fn after_seven(events: &[Event]) -> Vec<Event> {
	let round = [Event::Send, Event::Deliver];
	let mut history: Vec<_> = round.iter().cycle().take(14).cloned().collect();
	history.extend_from_slice(events);
	history
}

mod buggy {
	use super::*;

	/// A repeat of the last message before the numbers wrap around looks newer than the first one after.
	#[test]
	fn catches() {
		let error = model::check().unwrap_err();
		assert_eq!(error.rule(), Some("Duplicated"));
		let shortest = after_seven(&[Event::Send, Event::Resend, Event::Deliver, Event::Deliver]);
		assert_eq!(*error.violation().unwrap().trace(), shortest);
	}
}

mod fixed {
	use super::*;

	/// In full over short histories, then at each merge over ones that wrap around.
	#[test]
	fn audit() {
		klaw::history(Model).up_to(9).key(model::key).audit().check().unwrap();
		klaw::history(Model)
			.up_to(40)
			.key(model::key)
			.audit_merges()
			.check()
			.unwrap();
	}

	#[test]
	fn witnesses() {
		let report = model::check().unwrap();
		assert_eq!(*report.witness("wrapping").unwrap(), after_seven(&[Event::Send]));
	}

	/// Longer histories add no keys, and no history ends.
	#[test]
	fn finite() {
		let keys = |depth| {
			let stats = klaw::history(Model)
				.up_to(depth)
				.key(model::key)
				.assume_sound()
				.max_histories(10_000)
				.check()
				.unwrap()
				.stats;
			assert_eq!(stats.quiet, 0);
			stats.distinct
		};
		assert_eq!(keys(40), keys(80));
		assert_eq!(model::check().unwrap().stats.distinct, keys(24));
	}
}
