use std::cell::Cell;
use std::hash::{Hash, Hasher};
use std::panic::{AssertUnwindSafe, catch_unwind};

use klaw::{Disabled, Explore, Fair, History, Machine, Property, checker, history};

fn rejects(operation: &str, run: impl FnOnce()) {
	let error = catch_unwind(AssertUnwindSafe(run)).expect_err("audit accepted a broken model");
	let message = error
		.downcast_ref::<String>()
		.map(String::as_str)
		.or_else(|| error.downcast_ref::<&str>().copied())
		.unwrap();
	assert!(message.contains(operation), "expected {operation} in {message}");
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Fault {
	None,
	Hash,
	Events,
	Enabled,
	Next,
	Output,
	Transition,
	Invariant,
	Quiet,
	Replay,
	AsymmetricRule,
	AsymmetricEdge,
	AsymmetricQuiet,
	AsymmetricNext,
}

thread_local!(static FLIP: Cell<bool> = const { Cell::new(false) });
fn flip() -> bool {
	FLIP.with(|f| f.replace(!f.get()))
}

// A fork with matching immediate successor classes. Only expanding both 3 and 4
// reveals an asymmetric leaf. Include a refusal at every node.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Model(u8, Fault);

impl Hash for Model {
	fn hash<H: Hasher>(&self, h: &mut H) {
		if self.1 != Fault::Hash {
			self.0.hash(h);
		}
	}
}

impl Machine for Model {
	type Event = u8;
	type Output = bool;
	fn step(&mut self, event: u8, out: &mut Vec<bool>) -> Result<(), Disabled> {
		if event == 0 || self.1 == Fault::Enabled && flip() {
			return Err(Disabled);
		}
		self.0 = event + u8::from(self.1 == Fault::Next && flip());
		out.push(self.1 == Fault::Output && flip());
		Ok(())
	}
	fn invariant(&self) -> Result<(), &'static str> {
		if self.1 == Fault::Invariant && flip() || self.1 == Fault::AsymmetricRule && self.0 == 4 {
			Err("bad")
		} else {
			Ok(())
		}
	}
}

impl Explore for Model {
	fn events(&self, out: &mut Vec<u8>) {
		assert!(
			!(self.0 == 4 && matches!(self.1, Fault::AsymmetricRule | Fault::AsymmetricEdge)),
			"expanded invalid state"
		);
		out.push(0);
		if self.1 == Fault::Events && flip() {
			return;
		}
		match self.0 {
			0 => out.extend([1, 2]),
			1 | 2 => out.push(self.0 + 2),
			4 if self.1 == Fault::AsymmetricNext => out.push(5),
			_ => {}
		}
	}
	fn transition(&self, _: &u8, _: &Self, _: &[bool]) -> Result<(), &'static str> {
		if self.1 == Fault::Transition && flip() || self.1 == Fault::AsymmetricEdge && self.0 == 2 {
			Err("edge")
		} else {
			Ok(())
		}
	}
	fn quiet(&self) -> Result<(), &'static str> {
		if self.1 == Fault::Quiet && flip() || self.1 == Fault::AsymmetricQuiet && self.0 == 4 {
			Err("quiet")
		} else {
			Ok(())
		}
	}
}

impl Fair for Model {
	type Class = ();
	fn fairness(&self, _: &u8) -> Option<()> {
		None
	}
	fn strong(_: &()) -> bool {
		false
	}
}

fn group(s: &Model) -> u8 {
	s.0.div_ceil(2)
}

#[test]
fn machine_contracts() {
	for (fault, operation) in [
		(Fault::Hash, "Hash collision"),
		(Fault::Events, "events"),
		(Fault::Enabled, "step enabledness"),
		(Fault::Next, "unequal states"),
		(Fault::Output, "step outputs"),
		(Fault::Transition, "transition"),
		(Fault::Invariant, "invariant"),
		(Fault::Quiet, "quiet"),
	] {
		rejects(operation, || {
			let _ = checker(Model(0, fault)).audit().check();
		});
	}
	rejects("Hash collision", || {
		let _ = checker(Model(0, Fault::None))
			.audit()
			.canonical(|s| Model(group(s), Fault::Hash))
			.parallel()
			.check();
	});
	rejects("events", || {
		let _ = checker(Model(0, Fault::Events)).audit().live(&[]);
	});
	rejects("find", || {
		let _ = checker(Model(0, Fault::None)).audit().find(|_, _| flip());
	});
	rejects("unstable", || {
		let _ = checker(Model(0, Fault::None))
			.cover("unstable", |_, _| flip())
			.audit()
			.live(&[]);
	});
}

#[test]
fn every_concrete_member_matters() {
	for fault in [
		Fault::AsymmetricRule,
		Fault::AsymmetricEdge,
		Fault::AsymmetricQuiet,
		Fault::AsymmetricNext,
	] {
		assert!(checker(Model(0, fault)).canonical(group).check().is_ok());
		rejects("canonical key", || {
			let _ = checker(Model(0, fault)).canonical(group).exact().audit().check();
		});
	}
	let run = || checker(Model(0, Fault::None)).audit().canonical(group);
	rejects("find", || {
		let _ = run().find(|s, _| s.0 == 1);
	});
	rejects("leaf", || {
		let _ = run().cover("leaf", |s, q| q && s.0 == 4).parallel().check();
	});
}

#[test]
fn safety_stops_before_invalid_states() {
	for fault in [Fault::AsymmetricRule, Fault::AsymmetricEdge] {
		let run = || checker(Model(0, fault));
		let plain = run().check().unwrap_err();
		let audited = run().audit().check().unwrap_err();
		assert_eq!(format!("{plain:?}"), format!("{audited:?}"));
	}
}

#[test]
fn preserves_results() {
	let run = || checker(Model(0, Fault::Hash)).exact();
	assert_eq!(run().check().unwrap(), run().audit().check().unwrap());
	let covered = || run().cover("leaf", |_, q| q).canonical(group).parallel();
	let plain = covered().check().unwrap();
	let audited = covered().audit().check().unwrap();
	assert_eq!(plain.stats, audited.stats);
	assert_eq!(audited.stats.distinct, 3);
	assert_eq!(audited.stats.refused, 3);
	assert_eq!(
		plain.witness("leaf").unwrap().events,
		audited.witness("leaf").unwrap().events
	);
	for limit in 0..=5 {
		let bounded = || run().max_states(limit).max_depth(limit);
		assert_eq!(
			format!("{:?}", bounded().check()),
			format!("{:?}", bounded().audit().check())
		);
	}
	let live = [Property::eventually("never", |_| false)];
	assert_eq!(
		format!("{:?}", run().live(&live)),
		format!("{:?}", run().audit().live(&live))
	);
	let find = |s: &Model, _| s.0 == 4;
	assert_eq!(
		run().find(find).unwrap().unwrap().events,
		run().audit().find(find).unwrap().unwrap().events
	);
}

struct Opaque(bool);

impl History for Fault {
	type Event = bool;
	type Observation = Opaque;
	fn events(&self, path: &[bool], _: &Opaque, out: &mut Vec<bool>) {
		if path.is_empty() && (*self != Fault::Events || flip()) {
			out.extend([false, true]);
		}
	}
	fn replay(&self, path: &[bool]) -> Result<Opaque, Disabled> {
		if path == [false] || *self == Fault::Replay && flip() {
			Err(Disabled)
		} else {
			Ok(Opaque(!path.is_empty()))
		}
	}
	fn invariant(&self, _: &Opaque) -> Result<(), &'static str> {
		if *self == Fault::Invariant && flip() {
			Err("bad")
		} else {
			Ok(())
		}
	}
	fn quiet(&self, _: &Opaque) -> Result<(), &'static str> {
		if *self == Fault::Quiet && flip() {
			Err("bad")
		} else {
			Ok(())
		}
	}
}

#[test]
fn opaque_histories() {
	for (fault, operation) in [
		(Fault::Events, "events"),
		(Fault::Replay, "replay"),
		(Fault::Invariant, "invariant"),
		(Fault::Quiet, "quiet"),
	] {
		rejects(operation, || {
			let _ = history(fault, 2).audit().check();
		});
	}
	rejects("find", || {
		let _ = history(Fault::None, 2).audit().find(|_, _, _| flip());
	});
	rejects("unstable", || {
		let _ = history(Fault::None, 2)
			.audit()
			.cover("unstable", |_, _, _| flip())
			.check();
	});
	// A goal is compared on every replay, even after its witness.
	rejects("witnessed", || {
		let _ = history(Fault::None, 2)
			.audit()
			.cover("witnessed", |_, o, quiet| !o.0 || (quiet && flip()))
			.check();
	});
	let run = || history(Fault::None, 2).cover("nonempty", |_, o, _| o.0);
	assert_eq!(run().check(), run().audit().check());
	assert_eq!(history(Fault::None, 2).audit().find(|_, o, _| o.0), Ok(vec![true]));

	// A nondeterministic replay whose observation changes only the offered events is caught too.
	struct Drift;
	impl History for Drift {
		type Event = bool;
		type Observation = bool;
		fn events(&self, _: &[bool], obs: &bool, out: &mut Vec<bool>) {
			out.push(*obs);
		}
		fn replay(&self, path: &[bool]) -> Result<bool, Disabled> {
			Ok(if path.is_empty() { flip() } else { true })
		}
	}
	rejects("events", || {
		let _ = history(Drift, 1).audit().check();
	});
}
