use std::any::TypeId;

use klaw::Machine;

use super::model::{self, Balance, Event, Model, Op, Refined};

type ExpectedRefined = klaw::Refinement<
	Model,
	Balance,
	fn(&Model) -> Balance,
	klaw::Mapped<klaw::Existential, fn(&Model, &Event, &Model) -> Option<Op>>,
>;

mod buggy {
	use super::*;

	/// Settling held funds adds them back to the available balance instead of consuming them.
	#[test]
	fn catches() {
		let error = model::check().unwrap_err();
		assert_eq!(error.rule(), Some("RefinementStep"));
		assert_eq!(
			error.violation().unwrap().trace().events,
			[Event::Deposit, Event::Hold, Event::Settle]
		);
	}
}

mod fixed {
	use super::*;

	#[test]
	fn audit() {
		klaw::checker(model::init()).audit().check().unwrap();
		klaw::checker(
			klaw::refinement(model::init(), model::spec(), model::project as fn(&Model) -> Balance)
				.map_event(model::map_event as fn(&Model, &Event, &Model) -> Option<Op>),
		)
		.audit()
		.check()
		.unwrap();
	}

	#[test]
	fn witnesses() {
		let report = model::check().unwrap();
		assert_eq!(
			report.witness("settled").unwrap().events,
			[Event::Deposit, Event::Hold, Event::Settle]
		);
	}

	#[test]
	fn projection() {
		let mut walk = klaw::walk(model::init());
		for (event, seen) in [
			(Event::Deposit, 1),
			(Event::Hold, 0),
			(Event::Deposit, 1),
			(Event::Settle, 1),
			(Event::Hold, 0),
			(Event::Cancel, 1),
		] {
			walk.run([event]).unwrap();
			assert_eq!(model::project(walk.state()), Balance(seen));
		}
	}

	#[test]
	fn mapping() {
		assert_eq!(TypeId::of::<Refined>(), TypeId::of::<ExpectedRefined>());
		let mut walk = klaw::walk(model::init());
		for (event, expected) in [
			(Event::Deposit, Some(Op::Credit)),
			(Event::Hold, Some(Op::Debit)),
			(Event::Settle, None),
			(Event::Deposit, Some(Op::Credit)),
			(Event::Hold, Some(Op::Debit)),
			(Event::Cancel, Some(Op::Credit)),
		] {
			let before = walk.state().clone();
			walk.run([event.clone()]).unwrap();
			let after = walk.state();
			assert_eq!(model::map_event(&before, &event, after), expected, "{event:?}");
		}
		// `Settle` must return `None` even if a buggy implementation changes the available balance.
		let mut held = klaw::walk(model::init());
		held.run([Event::Deposit, Event::Hold]).unwrap();
		let before = held.state().clone();
		held.run([Event::Cancel]).unwrap();
		assert_eq!(model::map_event(&before, &Event::Settle, held.state()), None);
	}

	#[test]
	fn specification() {
		let report = klaw::checker(model::spec()).audit().check().unwrap();
		assert_eq!((report.stats.distinct, report.stats.quiet), (3, 0));
		let mid = Balance(1);
		let mut ops = Vec::new();
		mid.events(&mut ops);
		let mut next: Vec<_> = ops
			.into_iter()
			.filter_map(|op| {
				let mut walk = klaw::walk(mid.clone());
				walk.run([op]).is_ok().then(|| walk.state().clone())
			})
			.collect();
		next.sort_by_key(|balance| balance.0);
		assert_eq!(next, [Balance(0), Balance(2)]);
	}
}
