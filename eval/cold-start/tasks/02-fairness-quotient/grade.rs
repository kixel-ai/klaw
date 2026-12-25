use super::model::{self, Event, Link};

/// The cycle of the lasso breaking `"Acked"`.
fn cycle(link: Link) -> Vec<Event> {
	let error = model::check(link).unwrap_err();
	assert_eq!(error.rule(), Some("Acked"));
	let violation = error.violation().unwrap();
	assert!(violation.is_lasso());
	violation.cycle().unwrap().to_vec()
}

mod buggy {
	use super::*;

	/// Tries and acknowledgements get through forever, yet each acknowledgement arrives one try late.
	#[test]
	fn catches() {
		let cycle = cycle(Link::Strong);
		assert!(cycle.contains(&Event::Deliver { lost: false }), "{cycle:?}");
		assert!(cycle.contains(&Event::Ack { lost: false }), "{cycle:?}");
	}
}

mod fixed {
	use super::*;

	#[test]
	fn audit() {
		for link in [Link::Weak, Link::Strong] {
			klaw::checker(model::init(link))
				.audit_limit(1000)
				.quotient(model::key)
				.check()
				.unwrap();
		}
		model::check(Link::Strong).unwrap();
	}

	/// An old acknowledgement arrives once a later try was sent.
	#[test]
	fn witnesses() {
		let report = model::check(Link::Strong).unwrap();
		let events = &report.witness("stale").unwrap().events;
		assert_eq!(
			*events,
			[
				Event::Send,
				Event::Deliver { lost: false },
				Event::Send,
				Event::Ack { lost: false },
			]
		);
	}

	#[test]
	fn weak_link_starves() {
		let cycle = cycle(Link::Weak);
		let losses = [Event::Deliver { lost: true }, Event::Ack { lost: true }];
		assert!(cycle.iter().any(|event| losses.contains(event)), "{cycle:?}");
	}
}
