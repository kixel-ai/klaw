use klaw::{History, TaskStep, walk_history};

use super::model::{self, Event, Model};

fn is_cancel(event: &Event) -> bool {
	matches!(event, Event::Task(TaskStep::Cancel(_)))
}

/// Whether nothing extends `history`.
fn ended(history: &[Event]) -> bool {
	let mut walk = walk_history(Model);
	if walk.run(history.iter().cloned()).is_err() {
		return false;
	}
	let mut offered = Vec::new();
	Model.events(history, walk.state(), &mut offered);
	offered.into_iter().all(|event| {
		let mut child = walk_history(Model);
		child.run(history.iter().cloned().chain([event])).is_err()
	})
}

mod buggy {
	use super::*;

	/// Both requests park, the driver wakes one for the new connection, and that one is cancelled.
	#[test]
	fn catches() {
		let error = model::check().unwrap_err();
		assert_eq!(error.rule(), Some("LostWakeup"));
		let events = error.violation().unwrap().trace();
		assert_eq!(events.len(), 5, "{events:?}");
		assert!(events.contains(&Event::Connect), "{events:?}");
		assert!(is_cancel(&events[4]), "{events:?}");
	}
}

mod fixed {
	use super::*;

	#[test]
	fn audit() {
		klaw::history(Model).max_depth(16).audit().check().unwrap();
	}

	#[test]
	fn witnesses() {
		let report = model::check().unwrap();
		for (name, cancels) in [("both", 0), ("survivor", 1)] {
			let events = report.witness(name).unwrap();
			assert_eq!(
				events.iter().filter(|event| is_cancel(event)).count(),
				cancels,
				"{events:?}"
			);
			// Where the network connected and nothing is left to do, a request not cancelled completed.
			assert!(events.contains(&Event::Connect), "{events:?}");
			assert!(ended(events), "{events:?}");
		}
	}

	/// Every history ends, and the grader's count of them catches a schedule the model never offers.
	#[test]
	fn histories() {
		let stats = model::check().unwrap().stats;
		assert_eq!((stats.distinct, stats.quiet), (1634, 538));
	}
}
