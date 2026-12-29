//! What a step may do, and when its outputs are formatted, through the public API.

use std::hash::{Hash, Hasher};
use std::num::NonZeroUsize;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use klaw::{Disabled, Error, Fair, Fairness, Machine, Property, Step, checker};

/// What a step does that a test looks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Act {
	/// Nothing beyond stepping.
	None,
	/// Change a field `Eq` and `Hash` skip, then refuse.
	RefuseHidden,
	/// Break a rule, then refuse.
	RefuseRule,
	/// Emit an output, then refuse.
	RefuseOutput,
	/// Break a rule stepping to 1.
	Rule,
}

/// Counts to 3, refusing to go past it, with a field neither `Eq` nor `Hash` sees.
#[derive(Clone, Debug)]
struct Count {
	n: u8,
	hidden: u8,
	act: Act,
	/// The outputs formatted.
	emitted: Arc<AtomicUsize>,
}

impl PartialEq for Count {
	fn eq(&self, other: &Self) -> bool {
		self.n == other.n
	}
}

impl Eq for Count {}

impl Hash for Count {
	fn hash<H: Hasher>(&self, hasher: &mut H) {
		self.n.hash(hasher);
	}
}

impl Machine for Count {
	type Event = bool;

	fn events(&self, out: &mut Vec<bool>) {
		out.extend([false, true]);
	}

	fn step(&self, up: bool, cx: &mut Step<'_, Self>) -> Result<(), Disabled> {
		if !up {
			match self.act {
				Act::RefuseHidden => cx.mutate().hidden += 1,
				Act::RefuseRule => cx.require(false, "refused"),
				Act::RefuseOutput => cx.emit(|| "refused"),
				Act::None | Act::Rule => {}
			}
			return Err(Disabled);
		}
		if self.n == 3 {
			return Err(Disabled);
		}
		assert_eq!(self.hidden, 0, "a refused step's change leaked into the next");
		cx.mutate().n += 1;
		cx.emit(|| {
			self.emitted.fetch_add(1, Ordering::Relaxed);
			self.n + 1
		});
		cx.require(self.act != Act::Rule || self.n != 0, "Rule");
		Ok(())
	}

	fn quiet(&self) -> Result<(), &'static str> {
		Ok(())
	}
}

impl Fair for Count {
	type Class = ();

	fn fairness(&self, _: &bool, _: &Self, out: &mut Vec<Fairness>) {
		out.push(Fairness::Unfair);
	}
}

fn count(act: Act) -> Count {
	Count {
		n: 0,
		hidden: 0,
		act,
		emitted: Arc::default(),
	}
}

const TWO: NonZeroUsize = NonZeroUsize::new(2).unwrap();

/// A refusal after acting panics in every search, including where `Eq` cannot see the change and
/// where the search checks no rules or keeps no outputs.
#[test]
fn a_refusal_after_acting_panics() {
	for (act, acted) in [
		(Act::RefuseHidden, "changed the machine"),
		(Act::RefuseRule, "broke a rule"),
		(Act::RefuseOutput, "emitted an output"),
	] {
		let run = move || checker(count(act));
		type Run = (&'static str, Box<dyn Fn()>);
		let runs: [Run; 7] = [
			("check", Box::new(move || drop(run().check()))),
			(
				"fingerprint",
				Box::new(move || drop(run().fingerprint().assume_sound().check())),
			),
			("find", Box::new(move || drop(run().find(|_| false)))),
			(
				"live",
				Box::new(move || drop(run().live(&[Property::settles("Any", |_| true)]))),
			),
			("audit", Box::new(move || drop(run().audit().check()))),
			("threads", Box::new(move || drop(run().threads(TWO).check()))),
			(
				"threads find",
				Box::new(move || drop(run().threads(TWO).find(|_| false))),
			),
		];
		for (name, run) in runs {
			let payload = catch_unwind(AssertUnwindSafe(run)).expect_err("accepted an impure refusal");
			let message = payload.downcast_ref::<String>().expect("a string payload");
			let expected = format!(
				"klaw: `step` panicked on false after events []: `step` refused false but {acted}; refuse with Err(Disabled) before touching cx, or try on a clone and call cx.replace(next)"
			);
			assert_eq!(*message, expected, "{name}");
		}
	}
}

#[test]
fn find_ignores_a_step_s_broken_rule() {
	let Err(Error::Violation(violation)) = checker(count(Act::Rule)).check() else {
		panic!("expected the rule broken");
	};
	assert_eq!(
		(violation.rule.as_ref(), &violation.trace().events[..]),
		("Rule", &[true][..])
	);
	let run = || checker(count(Act::Rule));
	for found in [
		run().find(|c| c.n == 3),
		run().threads(TWO).find(|c| c.n == 3),
		run().audit().find(|c| c.n == 3),
	] {
		assert_eq!(found.unwrap().expect("reachable").events, [true; 3]);
	}
}

/// Outputs are formatted only where a trace is replayed, a machine walked, or a model audited.
#[test]
fn a_passing_search_formats_no_output() {
	let init = count(Act::None);
	let run = || checker(init.clone());
	run().check().unwrap();
	run().fingerprint().assume_sound().check().unwrap();
	run().threads(TWO).check().unwrap();
	run().live(&[Property::settles("Any", |_| true)]).unwrap();
	let report = run().cover("three", |c| c.n == 3).check().unwrap();
	assert_eq!(report.witness("three").expect("a goal").events, [true; 3]);
	let trace = run().find(|c| c.n == 3).unwrap().expect("reachable");
	assert_eq!(init.emitted.load(Ordering::Relaxed), 0);

	assert_eq!(trace.replay().steps()[2].outputs, ["3"]);
	assert!(trace.to_string().contains("   outputs: [3]\n"), "{trace}");
	assert_eq!(init.emitted.load(Ordering::Relaxed), 6);
	// Audited twice a step.
	run().audit().check().unwrap();
	assert_eq!(init.emitted.load(Ordering::Relaxed), 12);
}

/// The next state is the last of what a step wrote, a copy of its own until it writes one.
#[test]
fn a_step_keeps_the_last_state_it_wrote() {
	#[derive(Clone, Debug, PartialEq, Eq, Hash)]
	struct Pair(u8, u8);

	impl Machine for Pair {
		type Event = u8;

		fn events(&self, out: &mut Vec<u8>) {
			out.extend(0..4);
		}

		fn step(&self, event: u8, cx: &mut Step<'_, Self>) -> Result<(), Disabled> {
			if *self != Pair(0, 0) {
				return Err(Disabled);
			}
			match event {
				0 => {}
				1 => {
					cx.mutate().0 = 1;
					cx.mutate().1 = 1;
				}
				2 => {
					cx.mutate().0 = 9;
					cx.replace(Pair(2, 2));
				}
				_ => {
					cx.replace(Pair(3, 9));
					cx.mutate().1 = 3;
				}
			}
			Ok(())
		}

		fn quiet(&self) -> Result<(), &'static str> {
			Ok(())
		}
	}

	let stats = checker(Pair(0, 0)).check().unwrap().stats;
	assert_eq!((stats.distinct, stats.generated, stats.refused), (4, 4, 12));
	for n in 1..=3 {
		let trace = checker(Pair(0, 0)).find(|p| *p == Pair(n, n)).unwrap();
		assert_eq!(trace.expect("reachable").events, [n]);
	}
}
