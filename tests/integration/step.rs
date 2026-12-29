//! What a step may do, and when its outputs are formatted, through the public API.

use std::hash::{Hash, Hasher};
use std::num::NonZeroUsize;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use klaw::{Error, Fair, Fairness, Machine, Property, Step, checker};

/// What a step does that a test looks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Act {
	/// Nothing beyond stepping.
	None,
	/// Break a rule stepping to 1.
	Rule,
}

/// Counts to 3, refusing to go past it.
#[derive(Clone, Debug)]
struct Count {
	n: u8,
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

	fn step(&self, up: &bool, cx: Step<'_, Self>) -> klaw::Transition {
		if !up {
			return cx.stay().done();
		}
		if self.n == 3 {
			return cx.refuse();
		}
		let (next, mut commit) = cx.mutate();
		next.n += 1;
		commit.emit(|| {
			self.emitted.fetch_add(1, Ordering::Relaxed);
			self.n + 1
		});
		commit.require(self.act != Act::Rule || self.n != 0, "Rule");
		commit.done()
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
		act,
		emitted: Arc::default(),
	}
}

const TWO: NonZeroUsize = NonZeroUsize::new(2).unwrap();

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

		fn step(&self, event: &u8, cx: Step<'_, Self>) -> klaw::Transition {
			if *self != Pair(0, 0) {
				return cx.refuse();
			}
			match event {
				0 => cx.stay().done(),
				1 => cx.update(|next| *next = Pair(1, 1)),
				2 => cx.replace(Pair(2, 2)).done(),
				_ => cx.update(|next| *next = Pair(3, 3)),
			}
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
