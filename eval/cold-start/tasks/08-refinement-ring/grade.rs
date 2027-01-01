use klaw::Machine;

use super::model::{self, Event, Model, Queue};

mod buggy {
	use super::*;

	/// A write to a full ring overwrites the oldest value before its reader has it.
	#[test]
	fn catches() {
		let error = model::check().unwrap_err();
		assert_eq!(error.rule(), Some("RefinementStep"));
		let events = &error.violation().unwrap().trace().events[..];
		assert!(
			matches!(
				events,
				[Event::Write(oldest), Event::Publish, Event::Write(_), Event::Publish, Event::Write(lost)] if oldest != lost
			),
			"{events:?}"
		);
	}
}

mod fixed {
	use super::*;

	#[test]
	fn audit() {
		klaw::checker(model::init()).audit().check().unwrap();
		klaw::checker(klaw::refinement(
			model::init(),
			model::spec(),
			model::project as fn(&Model) -> Queue,
		))
		.audit()
		.check()
		.unwrap();
	}

	#[test]
	fn witnesses() {
		let report = model::check().unwrap();
		let full = report.witness("full").unwrap();
		assert!(matches!(
			full.events[..],
			[Event::Write(_), Event::Publish, Event::Write(_), Event::Publish]
		));
	}

	/// Readers see a value once it is published, and which value it is.
	#[test]
	fn projection() {
		let mut walk = klaw::walk(model::init());
		for (event, seen) in [
			(Event::Write(1), vec![]),
			(Event::Publish, vec![1]),
			(Event::Write(0), vec![1]),
			(Event::Publish, vec![1, 0]),
			(Event::Read, vec![0]),
		] {
			walk.run([event]).unwrap();
			assert_eq!(model::project(walk.state()), Queue(seen));
		}
	}

	/// The specification allows what a queue of 2 does and nothing more, or it would excuse the ring.
	#[test]
	fn specification() {
		let queue = klaw::checker(model::spec()).audit().check().unwrap();
		assert_eq!((queue.stats.distinct, queue.stats.quiet), (7, 0));
		let full = Queue(vec![1, 0]);
		let mut events = Vec::new();
		full.events(&mut events);
		let next: Vec<_> = events
			.into_iter()
			.filter_map(|event| {
				let mut walk = klaw::walk(full.clone());
				walk.run([event]).is_ok().then(|| walk.state().clone())
			})
			.collect();
		assert_eq!(next, [Queue(vec![0])]);
	}
}
