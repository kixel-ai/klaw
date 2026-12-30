//! A model that panics, such as by a production `debug_assert!`, re-panics naming the shortest
//! events reaching the panic, before the original message.

use std::hash::{Hash, Hasher};
use std::panic::{AssertUnwindSafe, catch_unwind, panic_any};

use crate::history_common::{NativeModel, ReplayHistory, ReplayRules, ReplayState, native_history};
use klaw::{Disabled, Fair, Fairness, Machine, Property, Step, checker};

/// What a model panicked with, which must be a string.
fn message(run: impl FnOnce()) -> String {
	let payload = catch_unwind(AssertUnwindSafe(run)).expect_err("the model did not panic");
	match payload.downcast::<String>() {
		Ok(message) => *message,
		Err(payload) => payload.downcast_ref::<&str>().expect("a string payload").to_string(),
	}
}

/// A payload that is not a string, which must reach the caller unchanged.
#[derive(Debug, PartialEq)]
struct Boom(u8);

/// Which callback panics, and where.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Fault {
	Step,
	Transition,
	Invariant,
	Quiet,
	Events,
	Goal,
	Fairness,
	Payload,
}

/// Counts to 3 by one or two, so 2 is reached first by `[Two]`, and quiet 3 by `[One, Two]`.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Counter(u8, Fault);

#[derive(Clone, Debug, PartialEq, Eq)]
enum Add {
	One,
	Two,
}

impl Machine for Counter {
	type Event = Add;

	fn step(&self, event: &Add, cx: Step<'_, Self>) -> klaw::Transition {
		let next = self.0
			+ match event {
				Add::One => 1,
				Add::Two => 2,
			};
		if next > 3 {
			return cx.refuse();
		}
		match self.1 {
			Fault::Step if self.0 == 2 => panic!("step boom"),
			Fault::Payload if self.0 == 2 => panic_any(Boom(self.0)),
			_ => {}
		}
		cx.update(|state| state.0 = next)
	}

	fn invariant(&self) -> Result<(), &'static str> {
		assert!(!(self.1 == Fault::Invariant && self.0 == 2), "invariant boom");
		Ok(())
	}

	fn events(&self, out: &mut Vec<Add>) {
		assert!(!(self.1 == Fault::Events && self.0 == 2), "events boom");
		out.extend([Add::One, Add::Two]);
	}

	fn transition(&self, _: &Add, next: &Self) -> Result<(), &'static str> {
		assert!(!(self.1 == Fault::Transition && next.0 == 3), "transition boom");
		Ok(())
	}

	fn quiet(&self) -> Result<(), &'static str> {
		assert!(self.1 != Fault::Quiet, "quiet boom");
		Ok(())
	}
}

impl Fair for Counter {
	type Class = ();

	fn fairness(&self, _: &Add, _: &Self, out: &mut Vec<Fairness>) {
		assert!(!(self.1 == Fault::Fairness && self.0 == 2), "fairness boom");
		out.push(Fairness::Unfair);
	}
}

/// A named checker run.
type Run<'a> = (&'static str, Box<dyn Fn() + 'a>);

/// The message each fault panics with in every kind of checker run.
const CHECKER: [(Fault, &str); 5] = [
	(
		Fault::Step,
		"klaw: `step` panicked on One after events [Two]: step boom",
	),
	(
		Fault::Transition,
		"klaw: `transition` panicked on Two after events [One]: transition boom",
	),
	(
		Fault::Invariant,
		"klaw: `invariant` panicked after events [Two]: invariant boom",
	),
	(
		Fault::Quiet,
		"klaw: `quiet` panicked after events [One, Two]: quiet boom",
	),
	(Fault::Events, "klaw: `events` panicked after events [Two]: events boom"),
];

#[test]
fn checker_names_the_shortest_panicking_trace() {
	let two = 2;
	for (fault, expected) in CHECKER {
		let init = || Counter(0, fault);
		let runs: [Run<'_>; 9] = [
			("check", Box::new(|| drop(checker(init()).check()))),
			("audit", Box::new(|| drop(checker(init()).audit().check()))),
			("find", Box::new(|| drop(checker(init()).find(|_| false)))),
			("parallel", Box::new(|| drop(checker(init()).threads(two).check()))),
			(
				"parallel find",
				Box::new(|| drop(checker(init()).threads(two).find(|_| false))),
			),
			(
				"live",
				Box::new(|| {
					drop(
						checker(init())
							.property(Property::eventually("three", |c: &Counter| c.0 == 3).clone())
							.live(),
					)
				}),
			),
			(
				"parallel live",
				Box::new(|| {
					let three = Property::eventually("three", |c: &Counter| c.0 == 3);
					drop(checker(init()).threads(two).property(three.clone()).live());
				}),
			),
			(
				"audited live",
				Box::new(|| {
					drop(
						checker(init())
							.audit()
							.property(Property::eventually("three", |c: &Counter| c.0 == 3).clone())
							.live(),
					);
				}),
			),
			(
				"cover",
				Box::new(|| drop(checker(init()).cover("three", |c| c.0 == 3).check())),
			),
		];
		for (run, check) in runs {
			if run.contains("find") && !matches!(fault, Fault::Step | Fault::Events) {
				// A search for a goal checks no rules.
				continue;
			}
			assert!(
				catch_unwind(AssertUnwindSafe(&check)).is_err(),
				"{fault:?} in {run} passed"
			);
			let got = message(check);
			if run.starts_with("parallel") && matches!(fault, Fault::Transition | Fault::Quiet) {
				let other = expected
					.replace("on Two after events [One]", "on One after events [Two]")
					.replace("[One, Two]", "[Two, One]");
				assert!(got == expected || got == other, "{fault:?} in {run}: {got}");
			} else {
				assert_eq!(got, expected, "{fault:?} in {run}");
			}
		}
	}
}

#[test]
fn checker_names_a_panicking_goal() {
	let goal = |c: &Counter| {
		assert!(c.0 != 2, "goal boom");
		false
	};
	// A goal sought has no name, unlike one to cover.
	let expected = "klaw: a goal panicked after events [Two]: goal boom";
	let covered = "klaw: goal \"two\" panicked after events [Two]: goal boom";
	let init = || Counter(0, Fault::Goal);
	assert_eq!(message(|| drop(checker(init()).find(goal))), expected);
	assert_eq!(message(|| drop(checker(init()).audit().find(goal))), expected);
	assert_eq!(message(|| drop(checker(init()).cover("two", goal).check())), covered);
	assert_eq!(
		message(|| drop(checker(init()).audit().cover("two", goal).check())),
		covered
	);
	let two = 2;
	assert_eq!(message(|| drop(checker(init()).threads(two).find(goal))), expected);
	assert_eq!(
		message(|| drop(checker(init()).threads(two).cover("two", goal).check())),
		covered
	);

	let step = |_: &Counter, _: &Add, after: &Counter| {
		assert!(after.0 != 3, "step boom");
		false
	};
	let sought = "klaw: a goal panicked on Two after events [One]: step boom";
	let covered = "klaw: goal \"three\" panicked on Two after events [One]: step boom";
	let runs: [Run<'_>; 6] = [
		("find", Box::new(|| drop(checker(init()).find_step(step)))),
		("audit", Box::new(|| drop(checker(init()).audit().find_step(step)))),
		(
			"parallel find",
			Box::new(|| drop(checker(init()).threads(two).find_step(step))),
		),
		(
			"cover",
			Box::new(|| drop(checker(init()).cover_step("three", step).check())),
		),
		(
			"parallel cover",
			Box::new(|| drop(checker(init()).threads(two).cover_step("three", step).check())),
		),
		(
			"live",
			Box::new(|| {
				let three = Property::eventually("three", |c: &Counter| c.0 == 3);
				drop(checker(init()).cover_step("three", step).property(three.clone()).live());
			}),
		),
	];
	for (run, check) in runs {
		let expected = if run.contains("cover") || run == "live" {
			covered
		} else {
			sought
		};
		let got = message(check);
		if run.starts_with("parallel") {
			let other = expected.replace("on Two after events [One]", "on One after events [Two]");
			assert!(got == expected || got == other, "{run}: {got}");
		} else {
			assert_eq!(got, expected, "{run}");
		}
	}
}

/// Of several goals and properties, the one that panics is named, not the first or the last asked.
#[test]
fn checker_names_which_goal_or_property_panicked() {
	let two = 2;
	let boom = |c: &Counter| {
		assert!(c.0 != 2, "boom");
		false
	};
	let still = |c: &Counter, _: &Counter| boom(c);
	let covered = || {
		checker(Counter(0, Fault::Goal))
			.cover("first", |c| c.0 == 1)
			.cover("middle".to_owned(), boom)
			.cover("last", |c| c.0 == 3)
	};
	let shared = || {
		checker(Counter(0, Fault::Goal))
			.threads(two)
			.cover("first", |c| c.0 == 1)
			.cover("middle".to_owned(), boom)
			.cover("last", |c| c.0 == 3)
	};
	let calm = || Property::eventually("three", |c: &Counter| c.0 == 3);
	let ends = || Property::steps_settle("ends", |_: &Counter, _: &Counter| true);
	let state = || [calm(), Property::settles("middle".to_owned(), boom), ends()];
	let step = || [ends(), Property::steps_settle("middle".to_owned(), still), calm()];
	let goal = "klaw: goal \"middle\" panicked after events [Two]: boom";
	let marked = "klaw: property \"middle\" panicked after events [Two]: boom";
	let stepped = "klaw: property \"middle\" panicked on One after events [Two]: boom";
	let plain = || checker(Counter(0, Fault::Goal));
	let runs: [(&str, Run<'_>); 10] = [
		(goal, ("check", Box::new(|| drop(covered().check())))),
		(goal, ("audit", Box::new(|| drop(covered().audit().check())))),
		(goal, ("parallel", Box::new(|| drop(shared().check())))),
		(
			goal,
			("live", Box::new(|| drop(covered().property(calm().clone()).live()))),
		),
		(
			goal,
			(
				"parallel live",
				Box::new(|| drop(shared().property(calm().clone()).live())),
			),
		),
		(
			marked,
			(
				"state",
				Box::new(|| {
					drop(
						plain()
							.with_properties(state()[0].clone(), state().iter().skip(1).cloned())
							.live(),
					)
				}),
			),
		),
		(
			marked,
			(
				"parallel state",
				Box::new(|| {
					drop(
						plain()
							.threads(two)
							.with_properties(state()[0].clone(), state().iter().skip(1).cloned())
							.live(),
					)
				}),
			),
		),
		(
			stepped,
			(
				"step",
				Box::new(|| {
					drop(
						plain()
							.with_properties(step()[0].clone(), step().iter().skip(1).cloned())
							.live(),
					)
				}),
			),
		),
		(
			stepped,
			(
				"parallel step",
				Box::new(|| {
					drop(
						plain()
							.threads(two)
							.with_properties(step()[0].clone(), step().iter().skip(1).cloned())
							.live(),
					)
				}),
			),
		),
		(
			stepped,
			(
				"audited step",
				Box::new(|| {
					drop(
						plain()
							.audit()
							.with_properties(step()[0].clone(), step().iter().skip(1).cloned())
							.live(),
					)
				}),
			),
		),
	];
	for (expected, (run, check)) in runs {
		assert_eq!(message(check), expected, "{run}");
	}
}

#[test]
fn live_names_panicking_fairness_and_properties() {
	fn boom(c: &Counter) -> bool {
		assert!(c.0 != 2, "property boom");
		false
	}
	// Named alike on one thread, on two, and audited.
	let live = |fault, property: fn() -> Property<'static, Counter>| {
		let run = || checker(Counter(0, fault));
		let one = message(|| drop(run().property(property().clone()).live()));
		let two = 2;
		assert_eq!(
			message(|| drop(run().threads(two).property(property().clone()).live())),
			one
		);
		assert_eq!(message(|| drop(run().audit().property(property().clone()).live())), one);
		one
	};
	assert_eq!(
		live(Fault::Fairness, || Property::steps_settle("still", |_, _| true)),
		"klaw: `fairness` panicked on One after events [Two]: fairness boom"
	);
	assert_eq!(
		live(Fault::Goal, || Property::eventually("state", boom)),
		"klaw: property \"state\" panicked after events [Two]: property boom"
	);
	assert_eq!(
		live(Fault::Goal, || Property::steps_settle("step", |c, _| boom(c))),
		"klaw: property \"step\" panicked on One after events [Two]: property boom"
	);
}

#[test]
fn checker_resumes_a_payload_that_is_not_a_string() {
	for audit in [false, true] {
		let run = checker(Counter(0, Fault::Payload));
		let payload = catch_unwind(AssertUnwindSafe(|| {
			drop(if audit { run.audit().check() } else { run.check() })
		}))
		.unwrap_err();
		assert_eq!(payload.downcast_ref::<Boom>(), Some(&Boom(2)), "audit {audit}");
	}
}

/// Offer enough first events to run the second step on workers. Pairs are quiet.
struct Pair(Fault);

#[derive(Clone, Debug, PartialEq, Eq)]
enum Ev {
	A,
	B,
	Other(u8),
}

/// Whether `history` is the one every fault panics at: the shortest ending `[B, B]`.
fn doomed(history: &[Ev]) -> bool {
	history.ends_with(&[Ev::B, Ev::B])
}

impl ReplayHistory for Pair {
	type Event = Ev;
	type Observation = Vec<Ev>;

	fn events(&self, history: &[Ev], _: &Vec<Ev>, out: &mut Vec<Ev>) {
		assert!(!(self.0 == Fault::Events && doomed(history)), "events boom");
		if history.is_empty() {
			out.extend((0..6).map(Ev::Other));
		}
		if history.len() < 2 {
			out.extend([Ev::A, Ev::B]);
		}
	}

	fn replay(&self, history: &[Ev], _: &mut ReplayRules) -> Result<Vec<Ev>, Disabled> {
		match self.0 {
			Fault::Step if doomed(history) => panic!("replay boom"),
			Fault::Payload if doomed(history) => panic_any(Boom(7)),
			_ => Ok(history.to_vec()),
		}
	}

	fn invariant(&self, history: &Vec<Ev>) -> Result<(), &'static str> {
		assert!(!(self.0 == Fault::Invariant && doomed(history)), "invariant boom");
		Ok(())
	}

	fn quiet(&self, history: &Vec<Ev>) -> Result<(), &'static str> {
		assert!(!(self.0 == Fault::Quiet && doomed(history)), "quiet boom");
		Ok(())
	}
}

#[test]
fn history_names_the_shortest_panicking_native_history() {
	let cases = [
		(Fault::Step, "klaw: `step` panicked on B after events [B]: replay boom"),
		(
			Fault::Invariant,
			"klaw: `invariant` panicked after events [B, B]: invariant boom",
		),
		(Fault::Quiet, "klaw: `quiet` panicked after events [B, B]: quiet boom"),
		(
			Fault::Events,
			"klaw: `events` panicked after events [B, B]: events boom",
		),
	];
	let goal = |pair: &NativeModel<Pair>, history: &ReplayState<Ev, Vec<Ev>>| {
		assert!(!(pair.0.0 == Fault::Goal && doomed(history)), "goal boom");
		false
	};
	for (fault, expected) in cases {
		// At depth 3, `[B, B]` is extended, and quiet because nothing extends it.
		let depth = 3;
		for audit in [false, true] {
			let search = || {
				let search = native_history(Pair(fault)).up_to(depth);
				if audit { search.audit() } else { search }
			};
			assert_eq!(message(|| drop(search().check())), expected);
			assert_eq!(message(|| drop(search().threads(2).check())), expected);
		}
		let mut walk = klaw::walk_history(NativeModel(Pair(fault)));
		walk.step(Ev::B).unwrap();
		assert_eq!(
			message(|| {
				walk.step(Ev::B).unwrap();
				walk.check_quiet().unwrap();
			}),
			expected
		);
		if matches!(fault, Fault::Step | Fault::Invariant) {
			assert_eq!(walk.events(), &[Ev::B]);
			assert_eq!(walk.state(), &[Ev::B]);
			walk.step(Ev::A).unwrap();
			assert_eq!(walk.taken(), 2);
		}
		if matches!(fault, Fault::Step | Fault::Events) {
			// A search for a goal checks no rules.
			assert_eq!(
				message(|| drop(native_history(Pair(fault)).up_to(depth).find(goal))),
				expected
			);
		}
	}
	let expected = "klaw: goal \"find\" panicked after events [B, B]: goal boom";
	assert_eq!(
		message(|| drop(native_history(Pair(Fault::Goal)).up_to(2).find(goal))),
		expected
	);
	assert_eq!(
		message(|| drop(native_history(Pair(Fault::Goal)).up_to(2).audit().find(goal))),
		expected
	);
	let expected = "klaw: goal \"bb\" panicked after events [B, B]: goal boom";
	let covered = || {
		drop(
			native_history(Pair(Fault::Goal))
				.up_to(2)
				.cover("bb".to_owned(), goal)
				.check(),
		)
	};
	assert_eq!(message(covered), expected);
}

#[test]
fn history_resumes_a_payload_that_is_not_a_string() {
	let payload = catch_unwind(|| drop(native_history(Pair(Fault::Payload)).up_to(2).check())).unwrap_err();
	assert_eq!(payload.downcast_ref::<Boom>(), Some(&Boom(7)));
	let mut walk = klaw::walk_history(NativeModel(Pair(Fault::Payload)));
	let payload = catch_unwind(AssertUnwindSafe(|| {
		walk.run([Ev::B, Ev::B]).unwrap();
	}))
	.unwrap_err();
	assert_eq!(payload.downcast_ref::<Boom>(), Some(&Boom(7)));
	assert_eq!(walk.state(), &[Ev::B]);
}

#[test]
fn history_names_the_callback_that_panics_during_rebuild() {
	use klaw::{History, HistoryStep, Rules, Transition, history, walk_history};
	use std::cell::Cell;

	struct Repeat<'a>(&'a Cell<Option<usize>>);
	impl History for Repeat<'_> {
		type Event = u8;
		type State = usize;

		fn init(&self, _: &mut Rules) -> usize {
			assert!(self.0.get() != Some(0), "init boom");
			0
		}

		fn events(&self, _: &[u8], _: &usize, out: &mut Vec<u8>) {
			out.push(7);
		}

		fn step(&self, count: usize, _: &u8, cx: HistoryStep<'_, usize>) -> Transition {
			if self.0.get() == Some(count + 1) {
				// This failure also poisons subsequent initialization.
				self.0.set(Some(0));
				panic!("step boom");
			}
			cx.accept(count + 1)
		}
	}

	let fault = Cell::new(Some(0));
	let init = "klaw: `init` panicked after events []: init boom";
	assert_eq!(message(|| drop(walk_history(Repeat(&fault)))), init);
	assert_eq!(message(|| drop(history(Repeat(&fault)).up_to(2).check())), init);
	fault.set(None);
	let mut walk = walk_history(Repeat(&fault));
	walk.run([7, 7, 7]).unwrap();
	for (at, expected) in [(0, init), (2, "klaw: `step` panicked on 7 after events [7]: step boom")] {
		fault.set(Some(at));
		assert_eq!(message(|| walk.check_quiet().unwrap()), expected);
		assert_eq!(*walk.state(), 3);
	}
	fault.set(Some(4));
	assert_eq!(
		message(|| {
			walk.step(7).unwrap();
		}),
		"klaw: `step` panicked on 7 after events [7, 7, 7]: step boom"
	);
	assert_eq!(walk.events(), [7, 7, 7]);
	assert!(
		message(|| {
			walk.state();
		})
		.contains("failed to rebuild the accepted prefix")
	);
}

/// Counts to 3 by one or two, with a `Hash` or an `Eq` that panics at 2.
#[derive(Clone, Debug)]
struct Brittle {
	at: u8,
	hash: bool,
}

impl PartialEq for Brittle {
	fn eq(&self, other: &Self) -> bool {
		assert!(self.hash || self.at != 2 && other.at != 2, "eq boom");
		self.at == other.at
	}
}

impl Eq for Brittle {}

impl Hash for Brittle {
	fn hash<H: Hasher>(&self, state: &mut H) {
		assert!(!self.hash || self.at != 2, "hash boom");
		self.at.hash(state);
	}
}

impl Machine for Brittle {
	type Event = Add;

	fn events(&self, out: &mut Vec<Add>) {
		out.extend([Add::One, Add::Two]);
	}

	fn step(&self, event: &Add, cx: Step<'_, Self>) -> klaw::Transition {
		let next = self.at + if *event == Add::One { 1 } else { 2 };
		if next > 3 {
			return cx.refuse();
		}
		cx.update(|state| state.at = next)
	}

	fn quiet(&self) -> Result<(), &'static str> {
		Ok(())
	}
}

impl Fair for Brittle {
	type Class = ();

	fn fairness(&self, _: &Add, _: &Self, out: &mut Vec<Fairness>) {
		out.push(Fairness::Unfair);
	}
}

/// A search matching by the state itself blames the state's own `Hash` or `Eq`, and no key.
#[test]
fn checker_names_a_panicking_hash_or_eq() {
	let two = 2;
	let three = || [Property::eventually("three", |b: &Brittle| b.at == 3)];
	let reached = "klaw: `Hash` or `Eq` panicked on Two after events []";
	// Matching compares only states of equal hash, so not before 2 is reached again.
	let again = "klaw: `Hash` or `Eq` panicked on One after events [One]";
	for (hash, boom, matched) in [(true, "hash boom", reached), (false, "eq boom", again)] {
		let init = || Brittle { at: 0, hash };
		let runs: [(&str, Run<'_>); 6] = [
			(matched, ("find", Box::new(|| drop(checker(init()).find(|_| false))))),
			(matched, ("check", Box::new(|| drop(checker(init()).check())))),
			(
				matched,
				("parallel", Box::new(|| drop(checker(init()).threads(two).check()))),
			),
			// These compare the states a step leads between.
			(
				reached,
				(
					"live",
					Box::new(|| {
						drop(
							checker(init())
								.with_properties(three()[0].clone(), three().iter().skip(1).cloned())
								.live(),
						)
					}),
				),
			),
			(
				reached,
				(
					"parallel live",
					Box::new(|| {
						drop(
							checker(init())
								.threads(two)
								.with_properties(three()[0].clone(), three().iter().skip(1).cloned())
								.live(),
						)
					}),
				),
			),
			(reached, ("audit", Box::new(|| drop(checker(init()).audit().check())))),
		];
		for (expected, (run, check)) in runs {
			assert_eq!(message(check), format!("{expected}: {boom}"), "{run}");
		}
	}
	// The key's own are still the key's.
	let keyed = || checker(Brittle { at: 0, hash: true }).canonical(Brittle::clone);
	assert_eq!(
		message(|| drop(keyed().assume_sound().check())),
		"klaw: the canonical key panicked on Two after events []: hash boom"
	);
}
