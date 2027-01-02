use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use crate::history_common::{ReplayHistory, ReplayRules, native_history};
use klaw::{Disabled, Fair, Fairness, Machine, Property, Step, checker};

type Audited<M> = klaw::Checker<'static, M, klaw::builder::Full, klaw::builder::Identity, klaw::builder::Audited>;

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
	DuplicateEvents,
	Enabled,
	Next,
	MergedNext,
	Output,
	Rule,
	Transition,
	Invariant,
	Quiet,
	Replay,
	AsymmetricRule,
	AsymmetricEdge,
	AsymmetricQuiet,
	AsymmetricNext,
	Fairness,
	Strength,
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
	fn step(&self, event: &u8, cx: Step<'_, Self>) -> klaw::Transition {
		if *event == 0 || self.1 == Fault::Enabled && flip() {
			return cx.refuse();
		}
		let unstable = self.1 == Fault::Next || (self.1 == Fault::MergedNext && self.0 == 2);
		let (next, mut commit) = cx.mutate();
		next.0 = *event + u8::from(unstable && flip());
		commit.emit(|| self.1 == Fault::Output && flip());
		commit.require(self.1 != Fault::Rule || flip(), "step");
		commit.done()
	}
	fn invariant(&self) -> Result<(), &'static str> {
		if self.1 == Fault::Invariant && flip() || self.1 == Fault::AsymmetricRule && self.0 == 4 {
			Err("bad")
		} else {
			Ok(())
		}
	}

	fn events(&self, out: &mut Vec<u8>) {
		assert!(
			!(self.0 == 4 && matches!(self.1, Fault::AsymmetricRule | Fault::AsymmetricEdge)),
			"expanded invalid state"
		);
		out.push(0);
		if self.1 == Fault::DuplicateEvents && flip() {
			out.extend([1, 1]);
			return;
		}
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
	fn transition(&self, _: &u8, _: &Self) -> Result<(), &'static str> {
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
	fn fairness(&self, event: &u8, _: &Self, out: &mut Vec<Fairness>) {
		out.push(match self.1 {
			Fault::Fairness if flip() => Fairness::Weak(()),
			Fault::Strength if *event == 1 => Fairness::Weak(()),
			Fault::Strength => Fairness::Strong(()),
			_ => Fairness::Unfair,
		});
	}
}

fn never() -> Property<'static, Model, klaw::Liveness> {
	Property::eventually("never", |_| false)
}

fn group(s: &Model) -> u8 {
	s.0.div_ceil(2)
}

#[derive(Debug, PartialEq, Eq, Hash)]
struct CorruptingKey(u8);

impl Clone for CorruptingKey {
	fn clone(&self) -> Self {
		Self(self.0.wrapping_add(1))
	}
}

#[test]
fn reduced_keys_must_clone_without_corruption() {
	rejects("canonical key", || {
		drop(
			checker(Model(0, Fault::None))
				.canonical(|model| CorruptingKey(model.0))
				.audit()
				.check(),
		);
	});
}

thread_local!(static STATE_GOAL_RAN: Cell<bool> = const { Cell::new(false) });

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct StateOnlyGoal(u8);

impl Machine for StateOnlyGoal {
	type Event = ();

	fn step(&self, (): &(), cx: Step<'_, Self>) -> klaw::Transition {
		if self.0 == 0 {
			cx.update(|next| next.0 = 1)
		} else {
			cx.refuse()
		}
	}

	fn invariant(&self) -> Result<(), &'static str> {
		assert!(
			self.0 == 0 || STATE_GOAL_RAN.with(Cell::get),
			"state-only audit goal probed a successor invariant before the state goal ran"
		);
		Ok(())
	}

	fn events(&self, out: &mut Vec<()>) {
		if self.0 == 0 {
			out.push(());
		}
	}

	fn quiet(&self) -> Result<(), &'static str> {
		Ok(())
	}
}

#[test]
fn state_only_goals_do_not_probe_successor_invariant() {
	STATE_GOAL_RAN.with(|ran| ran.set(false));
	checker(StateOnlyGoal(0))
		.audit()
		.cover("state", |state| {
			if state.0 == 0 {
				STATE_GOAL_RAN.with(|ran| ran.set(true));
			}
			true
		})
		.check()
		.unwrap();
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct BrokenKey(u8);

impl Machine for BrokenKey {
	type Event = ();

	fn step(&self, (): &(), cx: Step<'_, Self>) -> klaw::Transition {
		let (next, mut commit) = cx.mutate();
		next.0 = 1;
		commit.require(false, "broken");
		commit.done()
	}

	fn events(&self, out: &mut Vec<()>) {
		out.push(());
	}
}

#[test]
fn reduced_keys_skip_rule_breaking_targets() {
	let result = checker(BrokenKey(0))
		.canonical(|state| {
			assert_eq!(state.0, 0, "canonical key inspected a rule-breaking target");
			state.0
		})
		.audit()
		.check();
	assert!(result.is_err());
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct CycleGoal(u8);

impl Machine for CycleGoal {
	type Event = ();

	fn step(&self, (): &(), cx: Step<'_, Self>) -> klaw::Transition {
		cx.update(|next| next.0 = 1 - self.0)
	}

	fn events(&self, out: &mut Vec<()>) {
		out.push(());
	}

	fn quiet(&self) -> Result<(), &'static str> {
		Ok(())
	}
}

#[test]
fn bounded_audit_checks_step_goals_on_known_targets() {
	rejects("goal \"back\"", || {
		drop(
			checker(CycleGoal(0))
				.max_depth(1)
				.audit()
				.cover_step("back", |before, (), _| before.0 == 1 && flip())
				.check(),
		);
	});
}

#[test]
fn machine_contracts() {
	for (fault, operation) in [
		(Fault::Hash, "Hash collision"),
		(Fault::Events, "events"),
		(Fault::Enabled, "step enabledness"),
		(Fault::Next, "unequal states"),
		(Fault::Output, "step output"),
		(Fault::Rule, "step rule"),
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
		let _ = checker(Model(0, Fault::Events)).audit().property(never()).live();
	});
	FLIP.with(|flip| flip.set(true));
	let duplicate = || checker(Model(0, Fault::DuplicateEvents)).audit().check();
	let error =
		catch_unwind(AssertUnwindSafe(duplicate)).expect_err("audit accepted nondeterministic duplicate events");
	let message = error
		.downcast_ref::<String>()
		.map(String::as_str)
		.or_else(|| error.downcast_ref::<&str>().copied())
		.unwrap();
	assert!(
		message.contains("not deterministic"),
		"expected nondeterminism before duplicate detection in {message}"
	);
	rejects("find", || {
		let _ = checker(Model(0, Fault::None)).audit().find(|_| flip());
	});
	rejects("goal \"find\" for 1 after []", || {
		let _ = checker(Model(0, Fault::None)).audit().find_step(|_, _, _| flip());
	});
	rejects("unstable step", || {
		let _ = checker(Model(0, Fault::None))
			.cover_step("unstable step", |_, _, _| flip())
			.audit()
			.check();
	});
	rejects("unstable", || {
		let _ = checker(Model(0, Fault::None))
			.cover("unstable", |_| flip())
			.audit()
			.property(never())
			.live();
	});
}

#[test]
fn liveness_contracts() {
	rejects("fairness for 1 after []", || {
		let _ = checker(Model(0, Fault::Fairness)).audit().property(never()).live();
	});
	// The audit names the steps promising each strength.
	rejects("both weak and strong fairness, by the steps to [1] and [2]", || {
		let _ = checker(Model(0, Fault::Strength)).audit().property(never()).live();
	});
	// A mixed class is refused unaudited too.
	rejects("class () both weak and strong fairness", || {
		let _ = checker(Model(0, Fault::Strength)).property(never()).live();
	});
	for property in [
		Property::eventually("shaky", |_| flip()),
		Property::settles("shaky", |_| flip()),
		Property::leads_to("shaky", |_| flip(), |_| false),
		Property::leads_to("shaky", |_| false, |_| flip()),
	] {
		// Every property is audited, not only the first.
		rejects("property \"shaky\" after []", || {
			let _ = checker(Model(0, Fault::None))
				.audit()
				.property(never())
				.property(property)
				.live();
		});
	}
	rejects("property \"shaky\" for 1 after []", || {
		let shaky = Property::steps_settle("shaky", |_, _| flip());
		let _ = checker(Model(0, Fault::None))
			.audit()
			.property(never())
			.property(shaky)
			.live();
	});
	// Every state and step is audited, past the first and under coverage too.
	rejects("property \"late\" after [2, 4]", || {
		let late = Property::settles("late", |s: &Model| s.0 != 4 || flip());
		let _ = checker(Model(0, Fault::None))
			.cover("any", |_| true)
			.audit()
			.property(late)
			.live();
	});
	rejects("property \"late\" for 4 after [2]", || {
		let late = Property::steps_settle("late", |s: &Model, _| s.0 != 2 || flip());
		let _ = checker(Model(0, Fault::None)).audit().property(late).live();
	});
	// A limited audit covers the states and steps within it, and no more: 4 is the fifth state.
	let state = || Property::settles("late", |s: &Model| s.0 != 4 || flip());
	let step = || Property::steps_settle("late", |s: &Model, _| s.0 != 2 || flip());
	for (late, at) in [
		(&state as &dyn Fn() -> Property<'static, Model>, "after [2, 4]"),
		(&step, "for 4 after [2]"),
	] {
		let run = |limit| {
			drop(
				checker(Model(0, Fault::None))
					.audit_limit(limit)
					.property(late())
					.live(),
			)
		};
		run(4);
		rejects(&format!("property \"late\" {at}"), || run(5));
	}
	// The names of the steps show that the audit refuses the mixed class, not the search.
	rejects("by the steps to [1] and [2]", || {
		drop(
			checker(Model(0, Fault::Strength))
				.audit_limit(3)
				.property(never())
				.live(),
		);
	});
}

#[test]
fn graph_property_contracts() {
	let good = || Property::recoverable("good", |_: &Model| true);
	for property in [
		Property::recoverable("shaky", |_| flip()),
		Property::can_reach("shaky", |_| flip(), |_| true),
		Property::recoverable_within("shaky", 1, |_| flip()),
		Property::can_reach_within("shaky", 1, |_| true, |_| flip()),
		Property::once("shaky", |_| flip(), |_| true),
		Property::historically("shaky", |_| true, |_| flip()),
		Property::since("shaky", |_| true, |_| flip(), |_| true),
		Property::since("shaky", |_| true, |_| true, |_| flip()),
	] {
		rejects("property \"shaky\" after []", || {
			drop(
				checker(Model(0, Fault::None))
					.audit()
					.property(good())
					.property(property)
					.properties(),
			);
		});
	}
	// Fairness is never asked, so one that would be refused is no matter.
	checker(Model(0, Fault::Strength))
		.audit()
		.property(good())
		.properties()
		.unwrap();
	// 1 and 2 share a key, and only one is the target.
	rejects("quotient key 1", || {
		let one = Property::recoverable("one", |s: &Model| s.0 == 1);
		drop(
			checker(Model(0, Fault::None))
				.quotient(group)
				.audit()
				.property(one)
				.properties(),
		);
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
		assert!(checker(Model(0, fault)).canonical(group).assume_sound().check().is_ok());
		rejects("canonical key", || {
			let _ = checker(Model(0, fault)).canonical(group).audit().check();
		});
		rejects("canonical key", || {
			let _ = checker(Model(0, fault)).audit().canonical(group).check();
		});
	}
	let run = || checker(Model(0, Fault::None)).audit().canonical(group);
	rejects("find", || {
		let _ = run().find(|s| s.0 == 1);
	});
	// 1 steps to 3 where 2, which shares its key, steps to 4, which shares 3's.
	let asymmetric = |before: &Model, _: &u8, after: &Model| (before.0, after.0) == (2, 4);
	rejects("canonical key", || {
		let _ = run().find_step(asymmetric);
	});
	rejects("two to four", || {
		let _ = run().cover_step("two to four", asymmetric).check();
	});
	let symmetric = |before: &Model, _: &u8, after: &Model| (group(before), group(after)) == (1, 2);
	assert_eq!(run().find_step(symmetric).unwrap().unwrap().events, [1, 3]);
	rejects("leaf", || {
		let _ = run().parallel().cover_quiet("leaf", |s| s.0 == 4).check();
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
	let run = || checker(Model(0, Fault::None));
	assert_eq!(run().check().unwrap().stats, run().audit().check().unwrap().stats);
	let covered = || run().parallel().cover_quiet("leaf", |_| true).canonical(group);
	let plain = covered().assume_sound().check().unwrap();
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
	let live = [never()];
	assert_eq!(
		format!("{:?}", run().with_properties(live.iter()).live()),
		format!("{:?}", run().audit().with_properties(live.iter()).live())
	);
	let find = |s: &Model| s.0 == 4;
	assert_eq!(
		run().find(find).unwrap().unwrap().events,
		run().audit().find(find).unwrap().unwrap().events
	);
}

struct Opaque(bool);

impl ReplayHistory for Fault {
	type Event = bool;
	type Observation = Opaque;
	fn events(&self, path: &[bool], _: &Opaque, out: &mut Vec<bool>) {
		if path.is_empty() && (*self != Fault::Events || flip()) {
			out.extend([false, true]);
		}
	}
	fn replay(&self, path: &[bool], cx: &mut ReplayRules) -> Result<Opaque, Disabled> {
		if path == [false] || *self == Fault::Replay && flip() {
			Err(Disabled)
		} else {
			cx.require(*self != Fault::Rule || !flip(), "bad");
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
		(Fault::Rule, "replay"),
		(Fault::Invariant, "invariant"),
		(Fault::Quiet, "quiet"),
	] {
		rejects(operation, || {
			let _ = native_history(fault).up_to(2).audit().check();
		});
		rejects(operation, || {
			let _ = native_history(fault).max_depth(1).audit().check();
		});
	}
	rejects("find", || {
		let _ = native_history(Fault::None).up_to(2).audit().find(|_, _| flip());
	});
	rejects("unstable", || {
		let _ = native_history(Fault::None)
			.up_to(2)
			.audit()
			.cover("unstable", |_, _| flip())
			.check();
	});
	// A goal is compared on every replay, even after its witness.
	rejects("witnessed", || {
		let _ = native_history(Fault::None)
			.up_to(2)
			.audit()
			.cover("witnessed", |_, o| !o.0 || flip())
			.check();
	});
	let run = || native_history(Fault::None).up_to(2).cover("nonempty", |_, o| o.0);
	assert_eq!(run().check(), run().audit().check());
	assert_eq!(
		native_history(Fault::None).up_to(2).audit().find(|_, o| o.0),
		Ok(Some(vec![true]))
	);

	// A rule broken only on another replay is caught where that replay is a terminal history's
	// quiet one, or past the depth, where the rule itself is not judged.
	struct Late {
		calls: Cell<usize>,
		breaks_at: usize,
	}
	impl ReplayHistory for Late {
		type Event = ();
		type Observation = ();
		fn events(&self, path: &[()], (): &(), out: &mut Vec<()>) {
			if path.is_empty() {
				out.push(());
			}
		}
		fn replay(&self, _: &[()], cx: &mut ReplayRules) -> Result<(), Disabled> {
			self.calls.set(self.calls.get() + 1);
			cx.require(self.calls.get() != self.breaks_at, "late");
			Ok(())
		}
	}
	let late = |breaks_at| {
		native_history(Late {
			calls: Cell::new(0),
			breaks_at,
		})
	};
	// The root is checked twice. Its third initialization starts the child.
	rejects("replay/invariant", || drop(late(3).max_depth(1).audit().check()));
	// Two child evaluations each initialize and step. The next pair rebuilds it for quiet.
	rejects("replay/invariant after [()]", || {
		drop(late(8).max_depth(1).audit().check())
	});
	// Call four is the step probing past the depth.
	rejects("replay after [()]", || drop(late(4).max_depth(0).audit().check()));

	// A nondeterministic replay whose observation changes only the offered events is caught too.
	struct Drift;
	impl ReplayHistory for Drift {
		type Event = bool;
		type Observation = bool;
		fn events(&self, _: &[bool], obs: &bool, out: &mut Vec<bool>) {
			out.push(*obs);
		}
		fn replay(&self, path: &[bool], _: &mut ReplayRules) -> Result<bool, Disabled> {
			Ok(if path.is_empty() { flip() } else { true })
		}
	}
	rejects("events", || {
		let _ = native_history(Drift).up_to(1).audit().check();
	});
}

/// A clock that never stops, whose concrete states past the horizon all share a key.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Clock {
	now: u64,
	/// The reading that breaks the invariant, if any.
	odd: Option<u64>,
	fault: Fault,
}

impl Clock {
	fn new(fault: Fault) -> Self {
		Self {
			now: 0,
			odd: None,
			fault,
		}
	}

	fn odd(at: u64) -> Self {
		Self {
			odd: Some(at),
			..Self::new(Fault::None)
		}
	}
}

impl Machine for Clock {
	type Event = ();
	fn step(&self, _: &(), cx: Step<'_, Self>) -> klaw::Transition {
		// Fail rather than run out of memory if the audit escapes its bound.
		assert!(self.now < 100, "the audit escaped its bound");
		cx.update(|next| next.now += 1 + u64::from(self.fault == Fault::Next && flip()))
	}
	fn invariant(&self) -> Result<(), &'static str> {
		if self.odd == Some(self.now) { Err("odd") } else { Ok(()) }
	}
	fn events(&self, out: &mut Vec<()>) {
		out.push(());
	}
}

impl Fair for Clock {
	type Class = ();
	fn fairness(&self, (): &(), _: &Self, out: &mut Vec<Fairness>) {
		out.push(Fairness::Weak(()));
	}
}

fn horizon(clock: &Clock) -> u64 {
	clock.now.min(2)
}

#[test]
fn bounds_infinite_fibers() {
	let run = |clock| checker(clock).canonical(horizon);
	let plain = format!("{:?}", run(Clock::new(Fault::None)).assume_sound().check().unwrap());
	for audited in [
		run(Clock::new(Fault::None)).max_depth(3).audit().check(),
		run(Clock::new(Fault::None)).audit_limit(10).check(),
	] {
		assert_eq!(plain, format!("{:?}", audited.unwrap()));
	}

	for bound in [
		(|c| checker(c).max_depth(3).audit()) as fn(Clock) -> Audited<Clock>,
		|c| checker(c).audit_limit(10),
	] {
		rejects("unequal states", || {
			let _ = bound(Clock::new(Fault::Next)).canonical(horizon).check();
		});
		rejects("Hash collision", || {
			let _ = bound(Clock::new(Fault::None))
				.canonical(|c| Model(horizon(c) as u8, Fault::Hash))
				.check();
		});
		rejects("canonical key", || {
			let _ = bound(Clock::odd(3)).canonical(horizon).check();
		});
	}

	// Each bound audits exactly the states within it: depth `d` is the clock reading `d`, and
	// `n` states are the readings below `n`.
	for bound in 3..10 {
		let depth = |odd| run(Clock::odd(odd)).max_depth(bound as usize).audit().check().is_ok();
		rejects("canonical key", || _ = depth(bound));
		assert!(depth(bound + 1));

		let limit = |odd| run(Clock::odd(odd)).audit_limit(bound as usize + 1).check().is_ok();
		rejects("canonical key", || _ = limit(bound));
		assert!(limit(bound + 1));
	}
}

#[test]
#[should_panic(expected = "`audit_limit` must be greater than zero")]
fn zero_audit_limit_is_rejected_before_search() {
	let _ = checker(Clock::odd(3)).canonical(horizon).audit_limit(0);
}

/// Three interchangeable workers counting to two, but for a rule only the given state breaks.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Pool([u8; 3], Option<[u8; 3]>);

impl Machine for Pool {
	type Event = usize;
	fn step(&self, worker: &usize, cx: Step<'_, Self>) -> klaw::Transition {
		if self.0[*worker] == 2 {
			return cx.refuse();
		}
		cx.update(|next| next.0[*worker] += 1)
	}
	fn invariant(&self) -> Result<(), &'static str> {
		if self.1 == Some(self.0) { Err("odd") } else { Ok(()) }
	}
	fn events(&self, out: &mut Vec<usize>) {
		out.extend(0..3);
	}
	fn quiet(&self) -> Result<(), &'static str> {
		Ok(())
	}
}

fn sorted(pool: &Pool) -> [u8; 3] {
	let mut counts = pool.0;
	counts.sort();
	counts
}

/// The first two workers reach the same key after one step. Even a predicate that
/// cannot change the verdict must agree, including the last predicate of a later rule.
#[test]
fn canonical_audits_compare_graph_predicates() {
	let run = || checker(Pool([0; 3], None)).canonical(sorted);
	let first = |p: &Pool| p.0[0] == 1;
	for property in [
		Property::recoverable("worker", first),
		Property::can_reach("worker", first, |_| true),
		Property::recoverable_within("worker", 1, first),
		Property::can_reach_within("worker", 1, |_| false, first),
		Property::eventually_within("worker", 1, first),
		Property::leads_to_within("worker", 1, first, |_| true),
		Property::once("worker", |_| false, first),
		Property::historically("worker", first, |_| true),
		Property::since("worker", |_| false, |_| true, first),
	] {
		let properties = [Property::recoverable("done", |p: &Pool| p.0 == [2; 3]), property];
		for audit in [run().audit(), run().audit_limit(3), run().audit_merges()] {
			rejects(
				r#"canonical key 1 disagrees after [0] and [1]: property "worker""#,
				|| {
					drop(audit.with_properties(properties.iter()).properties());
				},
			);
		}
	}
}

#[test]
fn merge_audits_allow_renamed_refusals() {
	// [2, 1, 0] and [1, 2, 0] refuse different workers but the same number of events.
	let report = checker(Pool([0; 3], None))
		.canonical(sorted)
		.audit_merges()
		.check()
		.unwrap();
	assert_eq!(report.stats.distinct, 10);
}

#[test]
fn both_audits_follow_a_merged_state_to_its_children() {
	// 1 and 2 both lead to key 2. Only following 2 to 4 reveals its broken invariant.
	let run = || checker(Model(0, Fault::AsymmetricRule)).quotient(group);
	run()
		.max_depth(1)
		.audit_merges()
		.check()
		.unwrap_err()
		.exceeded()
		.unwrap();
	rejects("disagrees after [1, 3] and [2, 4]: invariant", || {
		drop(run().audit_merges().check())
	});
	rejects("disagrees after [1, 3] and [2, 4]: invariant", || {
		drop(run().audit().check())
	});
}

#[test]
fn merge_audits_check_contracts_even_at_the_frontier() {
	// At depth zero, 1 already merges with 0. A full audit at that depth checks only 0.
	let run = |clock| checker(clock).quotient(|_| ()).max_depth(0).max_states(1);
	run(Clock::odd(1)).audit().check().unwrap();
	rejects("disagrees after [] and [()]: invariant", || {
		drop(run(Clock::odd(1)).audit_merges().check())
	});
	let unstable = || checker(Clock::new(Fault::None)).quotient(|c| c.now == 1 && flip());
	rejects("quotient is not deterministic", || {
		drop(unstable().audit_merges().check())
	});
	let tagged = || checker(Tagged::new(Tag::Apart, false)).quotient(|t| t.at);
	rejects("equal states of unequal `Hash`", || {
		drop(tagged().audit_merges().check())
	});
	let merged = || checker(Model(0, Fault::MergedNext)).quotient(group);
	rejects("step for 4 after [2] is not deterministic", || {
		drop(merged().audit_merges().check())
	});
	let twins = || {
		checker(Twins(0, Split::None))
			.quotient(|t| t.0 - u8::from(t.0 == 2))
			.audit_merges()
	};
	rejects("goal \"find\"", || drop(twins().parallel().find(|t| t.0 == 2)));
	rejects("property \"two\"", || {
		let property = Property::recoverable("two", |t: &Twins| t.0 == 2);
		drop(twins().threads(1).property(property).properties());
	});
}

#[test]
fn max_states_counts_keys() {
	let audited = RefCell::new(HashSet::new());
	let found = checker(Pool([0; 3], None))
		.canonical(sorted)
		.max_states(10)
		.audit()
		.find(|pool| {
			audited.borrow_mut().insert(pool.0);
			false
		});
	assert!(found.unwrap().is_none());
	assert_eq!(audited.borrow().len(), 27);

	// Five steps in, so past the tenth concrete state, and not the member the search visits.
	let late = || checker(Pool([0; 3], Some([1, 2, 2]))).canonical(sorted).max_states(10);
	assert!(late().assume_sound().check().is_ok());
	rejects("canonical key", || drop(late().audit().check()));
}

#[test]
fn limit_never_changes_the_search() {
	let bounds = [(None, None), (Some(4), None), (None, Some(2))];
	for limit in 1..=28 {
		for (states, depth) in bounds {
			for odd in [None, Some([1, 2, 2]), Some([2, 1, 0])] {
				let run = || {
					let mut checker = checker(Pool([0; 3], odd));
					if let Some(n) = states {
						checker = checker.max_states(n);
					}
					if let Some(d) = depth {
						checker = checker.max_depth(d);
					}
					checker
				};
				let covered = || run().cover("full", |pool| pool.0 == [2; 3]);
				assert_eq!(
					format!("{:?}", covered().check()),
					format!("{:?}", covered().audit_limit(limit).check())
				);
				let find = |pool: &Pool| pool.0 == [0, 1, 1];
				assert_eq!(
					format!("{:?}", run().find(find)),
					format!("{:?}", run().audit_limit(limit).find(find))
				);
				// Parallel ties can choose different paths. Every worker step adds one,
				// so the sum of the counters gives the shortest depth to any target.
				let plain = run().parallel().check();
				let audited = run().parallel().audit_limit(limit).check();
				if states.is_some() || depth.is_some() {
					let a = plain.unwrap_err().into_exceeded().unwrap();
					let b = audited.unwrap_err().into_exceeded().unwrap();
					assert_eq!((a.bound, a.stats, a.levels), (b.bound, b.stats, b.levels));
					for trace in [a.trace, b.trace] {
						assert_eq!(trace.init, Pool([0; 3], odd));
						assert_eq!(trace.events.len(), depth.unwrap_or(1) + 1);
						assert_eq!(
							usize::from(trace.replay().finish().0.iter().sum::<u8>()),
							trace.events.len()
						);
					}
				} else if let Some(target) = odd {
					for result in [plain, audited] {
						let broken = result.unwrap_err().into_violation().unwrap();
						assert_eq!(broken.kind, klaw::ViolationKind::Invariant);
						assert_eq!(broken.rule, "odd");
						assert_eq!(broken.trace().init, Pool([0; 3], odd));
						assert_eq!(broken.trace().replay().finish(), Pool(target, odd));
						assert_eq!(broken.trace().events.len(), usize::from(target.iter().sum::<u8>()));
					}
				} else {
					assert_eq!(plain.unwrap().stats, audited.unwrap().stats);
				}
				if odd.is_none() {
					assert_eq!(
						format!("{:?}", run().canonical(sorted).assume_sound().check()),
						format!("{:?}", run().canonical(sorted).audit_limit(limit).check())
					);
				}
			}
		}
		for goal in [3, 9] {
			let live = [Property::eventually("goal", move |s: &Model| s.0 == goal)];
			let run = || checker(Model(0, Fault::None));
			assert_eq!(
				format!("{:?}", run().with_properties(live.iter()).live()),
				format!("{:?}", run().audit_limit(limit).with_properties(live.iter()).live())
			);
		}
	}
}

/// 0 forks into twins 1 and 2, which step to each other by 0 and on to 3 by 1, and 3 to 4 by 1.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct Twins(u8, Split);

/// How twin 2 differs from twin 1.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Split {
	None,
	/// Its step to its twin takes another class.
	Inner,
	/// Its step on takes another class.
	Outer,
	/// Its step to its twin is no step.
	Stutter,
	/// It steps on to 4.
	Next,
	/// It takes 2, which its twin refuses, as a stutter.
	Idle,
}

impl Machine for Twins {
	type Event = u8;
	fn step(&self, event: &u8, cx: Step<'_, Self>) -> klaw::Transition {
		let next = match (self.0, *event) {
			(0, 0 | 1) => 1 + *event,
			(2, 2) if self.1 == Split::Idle => 2,
			(2, 0) if self.1 == Split::Stutter => 2,
			(1 | 2, 0) => 3 - self.0,
			(2, 1) if self.1 == Split::Next => 4,
			(1 | 2, 1) => 3,
			(3, 1) => 4,
			_ => return cx.refuse(),
		};
		cx.update(|state| state.0 = next)
	}
	fn events(&self, out: &mut Vec<u8>) {
		out.extend([0, 1, 2]);
	}
	fn quiet(&self) -> Result<(), &'static str> {
		Ok(())
	}
}

impl Fair for Twins {
	type Class = &'static str;
	fn fairness(&self, event: &u8, _: &Self, out: &mut Vec<Fairness<&'static str>>) {
		out.push(match (self.0, event) {
			(2, 0) if self.1 == Split::Inner => Fairness::Weak("other"),
			(2, 1) if self.1 == Split::Outer => Fairness::Weak("other"),
			(_, 0) => Fairness::Weak("inner"),
			_ => Fairness::Weak("outer"),
		});
	}
}

/// Every member of a quotient key must behave alike in what a liveness search reads.
#[test]
fn quotients_must_be_fair_bisimulations() {
	let run = |split| checker(Twins(0, split)).quotient(|t: &Twins| t.0 - u8::from(t.0 == 2));
	let settles = || Property::settles("Settles", |t: &Twins| t.0 == 4);
	let sound = [
		settles(),
		Property::leads_to("Leaves", |t: &Twins| t.0 == 1 || t.0 == 2, |t: &Twins| t.0 == 3),
		Property::steps_settle("Stops", |a: &Twins, b: &Twins| a.0 == b.0),
	];
	assert_eq!(
		run(Split::None)
			.audit()
			.with_properties(sound.iter())
			.live()
			.unwrap()
			.stats
			.distinct,
		4
	);

	for split in [Split::Inner, Split::Outer, Split::Stutter, Split::Next] {
		// Unaudited, the search visits one twin alone.
		assert!(
			run(split).assume_sound().property(settles()).live().is_ok(),
			"{split:?}"
		);
		rejects("quotient key 1 disagrees after [0] and [1]", || {
			drop(run(split).audit().property(settles()).live());
		});
		rejects("quotient key 1 disagrees after [0] and [1]", || {
			drop(run(split).audit_merges().property(settles()).live());
		});
	}
	// No rule reads fairness, but one may read which keys a state steps to.
	for split in [Split::Inner, Split::Outer] {
		assert!(run(split).audit().check().is_ok(), "{split:?}");
	}
	for split in [Split::Stutter, Split::Next] {
		rejects("quotient key 1", || drop(run(split).audit().check()));
	}

	for property in [
		Property::eventually("P", |t: &Twins| t.0 == 2),
		Property::settles("P", |t: &Twins| t.0 != 2),
		Property::leads_to("P", |t: &Twins| t.0 == 2, |t: &Twins| t.0 == 4),
		Property::leads_to("P", |t: &Twins| t.0 == 1, |t: &Twins| t.0 == 2),
		Property::eventually_within("P", 9, |t: &Twins| t.0 == 2).into(),
		Property::leads_to_within("P", 9, |t: &Twins| t.0 == 1, |t: &Twins| t.0 == 2).into(),
		// Between the twins, then on from them.
		Property::steps_settle("P", |a: &Twins, b: &Twins| (a.0, b.0) != (2, 1)),
		Property::steps_settle("P", |a: &Twins, b: &Twins| (a.0, b.0) != (2, 3)),
	] {
		rejects("quotient key 1", || {
			drop(run(Split::None).audit().property(settles()).property(property).live());
		});
	}
	rejects("quotient key 1", || {
		let covered = run(Split::None).cover("two", |t| t.0 == 2);
		drop(covered.audit().property(settles()).live());
	});

	// A stutter only one twin takes matters once a goal holds of it.
	let idle = |event| run(Split::Idle).audit().cover_step("P", move |_, e, _| *e == event);
	assert!(idle(1).check().is_ok());
	assert!(idle(1).with_properties(sound.iter()).live().is_ok());
	rejects("quotient key 1", || drop(idle(2).check()));
	rejects("quotient key 1", || drop(idle(2).with_properties(sound.iter()).live()));
	rejects("quotient key 1", || {
		drop(run(Split::Idle).audit().find_step(|_, e, _| *e == 2));
	});
}

/// Where a bound cuts a key's states off, those it keeps still compare as they step past it.
#[test]
fn bounds_never_fail_a_sound_quotient() {
	let run = || checker(Clock::new(Fault::None)).quotient(horizon);
	let ticks = || {
		[
			Property::leads_to("Late", |c: &Clock| c.now > 0, |c: &Clock| c.now > 1),
			Property::steps_settle("Ticks", |a: &Clock, b: &Clock| a.now < b.now),
		]
	};
	let plain = run().assume_sound().with_properties(ticks()).live().unwrap().stats;
	assert_eq!(plain.distinct, 3);
	for bound in 0..10 {
		assert_eq!(
			run()
				.audit_limit(bound + 1)
				.with_properties(ticks())
				.live()
				.unwrap()
				.stats,
			plain
		);
		let deep = || run().max_depth(bound);
		assert_eq!(
			format!("{:?}", deep().assume_sound().with_properties(ticks()).live()),
			format!("{:?}", deep().audit().with_properties(ticks()).live())
		);
	}
	// The clock ticks forever, though its key settles.
	let stops = [Property::steps_settle("Stops", |a: &Clock, b: &Clock| a.now == b.now)];
	let Err(klaw::Error::Violation(violation)) = run().assume_sound().with_properties(stops.iter()).live() else {
		panic!("a step within a key was dropped");
	};
	assert_eq!(
		(violation.trace().events.len(), violation.cycle().unwrap().len()),
		(2, 1)
	);
}

/// What a [`Tagged`] walk does with a tag its `Hash` or its key reads but its `Eq` skips.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tag {
	/// 0 steps back to itself, tagged anew.
	Back,
	/// 0 leads to 1, and by way of 2 to 1 tagged anew.
	Apart,
	/// 0 leads to 1, tagged at random.
	Random,
}

/// A walk whose equal states, by `at` alone, may feed `Hash` different tags.
#[derive(Clone, Debug)]
struct Tagged {
	at: u8,
	tag: u8,
	/// Whether `Hash` skips the tag too.
	skips: bool,
	how: Tag,
}

impl Tagged {
	fn new(how: Tag, skips: bool) -> Self {
		Self {
			at: 0,
			tag: 0,
			skips,
			how,
		}
	}
}

impl PartialEq for Tagged {
	fn eq(&self, other: &Self) -> bool {
		self.at == other.at
	}
}

impl Eq for Tagged {}

impl Hash for Tagged {
	fn hash<H: Hasher>(&self, state: &mut H) {
		self.at.hash(state);
		if !self.skips {
			self.tag.hash(state);
		}
	}
}

impl Machine for Tagged {
	type Event = u8;

	fn events(&self, out: &mut Vec<u8>) {
		out.extend([0, 1, 2]);
	}

	fn step(&self, to: &u8, cx: Step<'_, Self>) -> klaw::Transition {
		let tag = match (self.how, self.at, *to) {
			(Tag::Back, 0, 0) if self.tag < 3 => self.tag + 1,
			(Tag::Apart, 0, 1 | 2) => 0,
			(Tag::Apart, 2, 1) => 1,
			(Tag::Random, 0, 1) => u8::from(flip()),
			_ => return cx.refuse(),
		};
		let (next, commit) = cx.mutate();
		(next.at, next.tag) = (*to, tag);
		commit.done()
	}

	fn quiet(&self) -> Result<(), &'static str> {
		Ok(())
	}
}

impl Fair for Tagged {
	type Class = ();

	fn fairness(&self, _: &u8, _: &Self, out: &mut Vec<Fairness>) {
		out.push(Fairness::Unfair);
	}
}

#[test]
fn equal_states_must_hash_alike() {
	let holds = || [Property::settles("holds", |_: &Tagged| true)];
	for (how, message) in [
		(
			Tag::Back,
			"step for 0 after [] led back to an equal state of unequal `Hash`",
		),
		(Tag::Apart, "equal states of unequal `Hash` after [1] and [2, 1]"),
		(
			Tag::Random,
			"step for 1 after [] produced equal states of unequal `Hash`",
		),
	] {
		let run = |skips| checker(Tagged::new(how, skips)).audit();
		rejects(message, || drop(run(false).check()));
		rejects(message, || drop(run(false).with_properties(holds()).live()));
		rejects(message, || drop(run(false).find(|_| false)));
		// Even where the last step leads past the frontier.
		rejects(message, || drop(run(false).max_depth(1).check()));
		// Skipping what `Eq` skips is sound.
		run(true).check().unwrap();
		run(true).with_properties(holds()).live().unwrap();
	}
}

/// Unaudited, a liveness search would take a step back into an equal state for progress.
#[test]
fn live_refuses_a_stutter_told_apart() {
	// Every state is at 0, so no step settles or fails to: told apart, a fake edge would.
	let run = |skips| checker(Tagged::new(Tag::Back, skips));
	let still = || [Property::steps_settle("still", |_: &Tagged, _| false)];
	let told_apart = "led back to an equal state that was told apart";
	rejects(told_apart, || drop(run(false).with_properties(still()).live()));
	for threads in [1, 2] {
		rejects(told_apart, || {
			drop(run(false).threads(threads).with_properties(still()).live())
		});
		run(true).threads(threads).with_properties(still()).live().unwrap();
	}
	// A key may tell equal states apart too.
	rejects(told_apart, || {
		drop(
			run(true)
				.quotient(|t| t.tag)
				.assume_sound()
				.with_properties(still())
				.live(),
		)
	});
	run(true).with_properties(still()).live().unwrap();
	rejects("led back to an equal state of an unequal quotient key", || {
		drop(
			checker(Tagged::new(Tag::Back, true))
				.quotient(|t| t.tag)
				.audit()
				.check(),
		);
	});
}

#[test]
fn equal_keys_must_hash_alike() {
	let key = |at, tag| Tagged {
		at,
		tag,
		..Tagged::new(Tag::Apart, false)
	};
	let run = || checker(Tagged::new(Tag::Apart, true));
	for (message, keyed) in [
		// 0 and 2 share a key, a step apart, and 1 has another.
		(
			(|kind| format!("step for 2 after [] led to an equal {kind} key of unequal `Hash`")) as fn(&str) -> String,
			(|at| (at % 2, at)) as fn(u8) -> (u8, u8),
		),
		// 1 and 2 share a key, with no step between them that the audit takes first.
		(
			|kind| format!("{kind} returned equal keys of unequal `Hash` after [1] and [2]"),
			|at| (at.min(1), at),
		),
	] {
		let keyed = |t: &Tagged| {
			let (at, tag) = keyed(t.at);
			key(at, tag)
		};
		let run = || run().audit();
		rejects(&message("canonical"), || drop(run().canonical(keyed).check()));
		rejects(&message("quotient"), || drop(run().quotient(keyed).check()));
	}
	rejects("canonical returned equal keys of unequal `Hash`", || {
		drop(run().canonical(|t| key(t.at, u8::from(flip()))).audit().check());
	});
}

/// A key may not tell equal states apart, even those that no single step connects.
#[test]
fn equal_states_must_share_a_key() {
	let holds = || [Property::settles("holds", |_: &Tagged| true)];
	let tagged = |t: &Tagged| (t.at, t.tag);
	let base = || checker(Tagged::new(Tag::Apart, true));
	let run = || base().audit();
	let limited = |n| base().audit_limit(n);
	let canonical = "canonical returned keys that tell equal states apart after [1] and [2, 1]";
	rejects(canonical, || drop(run().canonical(tagged).check()));
	rejects(canonical, || drop(run().canonical(tagged).find(|_| false)));
	let quotient = "quotient returned keys that tell equal states apart after [1] and [2, 1]";
	rejects(quotient, || drop(run().quotient(tagged).check()));
	rejects(quotient, || {
		drop(run().quotient(tagged).with_properties(holds()).live())
	});
	// Even where the last step leads past the frontier.
	for depth in [1, 2] {
		rejects(canonical, || drop(run().canonical(tagged).max_depth(depth).check()));
		rejects(quotient, || drop(run().quotient(tagged).max_depth(depth).check()));
	}
	rejects(canonical, || drop(limited(3).canonical(tagged).check()));
	rejects(quotient, || drop(limited(3).quotient(tagged).check()));
	// The audit never takes the second step to 1.
	run().canonical(tagged).max_depth(0).check().unwrap_err();
	limited(2).quotient(tagged).check().unwrap();

	run().canonical(|t| t.at).check().unwrap();
	run().quotient(|t| t.at).check().unwrap();
	run().quotient(|t| t.at).with_properties(holds()).live().unwrap();
}

const NODES: usize = 5;

/// Each node's edges, by event: the node each leads to and how it tags that.
type Graph = [[Option<(usize, u8)>; 2]; NODES];

/// A random graph whose every edge tags the node it leads to, which `Eq` skips.
#[derive(Clone, Debug)]
struct Edges {
	at: usize,
	tag: u8,
	graph: Rc<Graph>,
}

impl Edges {
	fn new(seed: u64) -> Self {
		let edge = |node: usize, event: usize| {
			let mut hasher = DefaultHasher::new();
			(seed, node, event).hash(&mut hasher);
			let draw = hasher.finish();
			// One node in six is no node, so no edge, and one tag in four differs.
			let to = (draw % (NODES as u64 + 1)) as usize;
			(to < NODES).then_some((to, u8::from((draw >> 32).is_multiple_of(4))))
		};
		let graph = std::array::from_fn(|node| std::array::from_fn(|event| edge(node, event)));
		Self {
			at: 0,
			tag: 0,
			graph: Rc::new(graph),
		}
	}

	/// The nodes reached, nearest first, each with its distance.
	fn reached(&self) -> Vec<(usize, usize)> {
		let mut reached = vec![(0, 0)];
		let mut next = 0;
		while let Some(&(node, depth)) = reached.get(next) {
			next += 1;
			for (to, _) in self.graph[node].into_iter().flatten() {
				if reached.iter().all(|(node, _)| *node != to) {
					reached.push((to, depth + 1));
				}
			}
		}
		reached
	}

	/// Whether two edges, or the start and an edge, from and to `kept` nodes tag one node apart.
	fn torn(&self, kept: &[(usize, usize)]) -> bool {
		let holds = |node| kept.iter().any(|(kept, _)| *kept == node);
		let edges = kept.iter().flat_map(|(node, _)| self.graph[*node]).flatten();
		let tags: HashSet<_> = edges.filter(|(to, _)| holds(*to)).chain([(0, 0)]).collect();
		(0..NODES).any(|node| tags.contains(&(node, 0)) && tags.contains(&(node, 1)))
	}
}

impl PartialEq for Edges {
	fn eq(&self, other: &Self) -> bool {
		self.at == other.at
	}
}

impl Eq for Edges {}

impl Hash for Edges {
	fn hash<H: Hasher>(&self, state: &mut H) {
		self.at.hash(state);
	}
}

impl Machine for Edges {
	type Event = usize;

	fn events(&self, out: &mut Vec<usize>) {
		out.extend([0, 1]);
	}

	fn step(&self, event: &usize, cx: Step<'_, Self>) -> klaw::Transition {
		let Some((to, tag)) = self.graph[self.at][*event] else {
			return cx.refuse();
		};
		let (next, commit) = cx.mutate();
		(next.at, next.tag) = (to, tag);
		commit.done()
	}

	fn quiet(&self) -> Result<(), &'static str> {
		Ok(())
	}
}

/// An audit refuses a key that reads the tag exactly where the graph it covers tags a node twice,
/// and never one that skips it.
#[test]
fn torn_keys_match_the_graph() {
	let mut verdicts = [0; 2];
	for seed in 0..300 {
		let edges = Edges::new(seed);
		let reached = edges.reached();
		let mut agree = |torn: bool, context: &str, run: &dyn Fn(bool)| {
			verdicts[usize::from(torn)] += 1;
			run(false);
			let told = catch_unwind(AssertUnwindSafe(|| run(true)));
			assert_eq!(told.is_err(), torn, "seed {seed} {context}: {edges:?}");
			if let Err(panic) = told {
				let message = panic.downcast_ref::<String>().unwrap();
				// A step back into the state it left has a message of its own.
				assert!(
					message.contains("keys that tell equal states apart")
						|| message.contains("led back to an equal state of an unequal"),
					"seed {seed} {context}: {message}"
				);
			}
		};
		let key = |tagged: bool| move |e: &Edges| (e.at, if tagged { e.tag } else { 0 });
		let run = || checker(edges.clone());
		agree(edges.torn(&reached), "canonical", &|tagged| {
			drop(run().canonical(key(tagged)).audit().check());
		});
		agree(edges.torn(&reached), "quotient", &|tagged| {
			drop(run().quotient(key(tagged)).audit().check());
		});
		for bound in 1..NODES {
			let near: Vec<_> = reached.iter().copied().filter(|(_, depth)| *depth <= bound).collect();
			agree(edges.torn(&near), "max_depth", &|tagged| {
				drop(run().canonical(key(tagged)).max_depth(bound).audit().check());
			});
			let first = &reached[..bound.min(reached.len())];
			agree(edges.torn(first), "audit_limit", &|tagged| {
				drop(run().quotient(key(tagged)).audit_limit(bound).check());
			});
		}
	}
	// Both verdicts are common, so neither passes vacuously.
	assert!(verdicts.iter().all(|count| *count > 300), "{verdicts:?}");
}

/// Equal to any other of the same `at`, whose tag every hasher but the standard library's reads.
/// The tables an audit keeps so always find an equal one, as they do by chance where the tag does
/// feed them.
#[derive(Clone, Debug)]
struct Chance {
	at: u8,
	tag: u8,
}

impl PartialEq for Chance {
	fn eq(&self, other: &Self) -> bool {
		self.at == other.at
	}
}

impl Eq for Chance {}

impl Hash for Chance {
	fn hash<H: Hasher>(&self, state: &mut H) {
		self.at.hash(state);
		if std::any::type_name::<H>() != std::any::type_name::<DefaultHasher>() {
			self.tag.hash(state);
		}
	}
}

/// 0 leads to 1 and to 2, which leads to 1 tagged anew.
impl Machine for Chance {
	type Event = u8;

	fn events(&self, out: &mut Vec<u8>) {
		out.extend([1, 2]);
	}

	fn step(&self, to: &u8, cx: Step<'_, Self>) -> klaw::Transition {
		if !matches!((self.at, to), (0, 1 | 2) | (2, 1)) {
			return cx.refuse();
		}
		cx.replace(Self { at: *to, tag: self.at }).done()
	}

	fn quiet(&self) -> Result<(), &'static str> {
		Ok(())
	}
}

/// An audit's own tables may find an equal state or key of unequal `Hash`, by chance.
#[test]
fn found_equals_must_hash_alike() {
	let base = || checker(Chance { at: 0, tag: 0 });
	let run = || base().audit();
	let limited = |n| base().audit_limit(n);
	let states = "equal states of unequal `Hash` after [1] and [2, 1]";
	rejects(states, || drop(run().check()));
	// Told apart only by a step past the frontier.
	rejects(states, || drop(run().max_depth(1).check()));
	rejects(states, || drop(limited(3).check()));

	// 1 and 2 share a key, with no step between them that the audit takes first.
	let keyed = |s: &Chance| Chance {
		at: s.at.min(1),
		tag: s.at,
	};
	let canonical = "canonical returned equal keys of unequal `Hash` after [1] and [2]";
	let quotient = "quotient returned equal keys of unequal `Hash` after [1] and [2]";
	rejects(canonical, || drop(run().canonical(keyed).check()));
	rejects(quotient, || drop(run().quotient(keyed).check()));
	// The audit keeps neither state.
	rejects(canonical, || drop(run().canonical(keyed).max_depth(0).check()));
	rejects(quotient, || drop(limited(1).quotient(keyed).check()));
}

/// 0 forks into 1 and 2, which share a key but not how many events they take or refuse.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Uneven {
	/// Each takes three steps into the same two states, but 1 takes two into 3 and 2 two into 4.
	Steps,
	/// 2 is offered an event that it refuses.
	Refusals,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Lopsided(u8, Uneven);

impl Machine for Lopsided {
	type Event = u8;

	fn events(&self, out: &mut Vec<u8>) {
		out.extend([0, 1, 2]);
		if self.1 == Uneven::Refusals && self.0 == 2 {
			out.push(9);
		}
	}

	fn step(&self, event: &u8, cx: Step<'_, Self>) -> klaw::Transition {
		let value = match (self.0, *event) {
			(_, 9) => return cx.refuse(),
			(0, 0 | 1) => *event + 1,
			(1, 0 | 1) | (2, 0) => 3,
			(1, 2) | (2, 2) => 4,
			(2, 1) if self.1 == Uneven::Steps => 4,
			(2, 1) => 3,
			_ => return cx.refuse(),
		};
		cx.update(|next| next.0 = value)
	}

	fn quiet(&self) -> Result<(), &'static str> {
		Ok(())
	}
}

/// A symmetry keeps how many events each state takes and refuses, so that every search counts
/// alike, where a bisimulation need not.
#[test]
fn canonical_keys_count_steps_and_refusals() {
	for uneven in [Uneven::Steps, Uneven::Refusals] {
		let run = || checker(Lopsided(0, uneven));
		let key = |s: &Lopsided| if s.0 == 2 { 1 } else { s.0 };
		run().canonical(key).assume_sound().check().unwrap();
		rejects("canonical key 1 disagrees after [0] and [1]", || {
			drop(run().canonical(key).audit().check());
		});
		run().quotient(key).audit().check().unwrap();
		rejects("canonical key 1 disagrees after [0] and [1]", || {
			drop(run().canonical(key).audit_merges().check());
		});
		run().quotient(key).audit_merges().check().unwrap();
	}
}

/// Refuses its second event after breaking a rule.
struct Impure;

impl ReplayHistory for Impure {
	type Event = ();
	type Observation = ();

	fn events(&self, _: &[()], (): &(), out: &mut Vec<()>) {
		out.push(());
	}

	fn replay(&self, history: &[()], cx: &mut ReplayRules) -> Result<(), Disabled> {
		cx.require(history.len() < 2, "impure");
		if history.len() < 2 { Ok(()) } else { Err(Disabled) }
	}
}

/// `find` ignores the rules, but not a refusal that broke one.
#[test]
fn refused_histories_break_no_rule() {
	let refused = "`replay` refused [(), ()] but broke rule \"impure\"";
	for audit in [false, true] {
		let run = || native_history(Impure).max_depth(3);
		rejects(refused, || {
			drop(if audit { run().audit().check() } else { run().check() });
		});
		rejects(refused, || {
			drop(if audit {
				run().audit().find(|_, _| false)
			} else {
				run().find(|_, _| false)
			});
		});
		rejects(refused, || {
			drop(if audit {
				run().audit().find_quiet(|_, _| false)
			} else {
				run().find_quiet(|_, _| false)
			});
		});
	}
}

/// The whole of what `run` panics with.
fn told(run: impl FnOnce()) -> String {
	let error = catch_unwind(AssertUnwindSafe(run)).expect_err("audit accepted a broken model");
	*error.downcast::<String>().expect("a string payload")
}

/// A key's disagreement names what differs, by the events to each state and to any key it steps to.
#[test]
fn a_disagreement_names_what_differs() {
	let canonical = |fault| told(|| drop(checker(Model(0, fault)).canonical(group).audit().check()));
	let leaves = "canonical key 2 disagrees after [1, 3] and [2, 4]";
	assert_eq!(
		canonical(Fault::AsymmetricRule),
		format!("{leaves}: invariant: Ok(()) vs Err(\"bad\")")
	);
	assert_eq!(
		canonical(Fault::AsymmetricQuiet),
		format!("{leaves}: quiet: Ok(()) vs Err(\"quiet\")")
	);
	assert_eq!(
		canonical(Fault::AsymmetricNext),
		format!("{leaves}: quiet: no event is enabled vs 5 is enabled")
	);
	let forks = "canonical key 1 disagrees after [1] and [2]";
	let into = "into key 2 (first reached after [1, 3])";
	let broken_into = "into key 1 (first reached after [1])";
	assert_eq!(
		canonical(Fault::AsymmetricEdge),
		format!(
			"{forks}: steps like 3 {into}, breaking no rule: 1 after [1] vs none after [2]; \
				 steps like 4 {broken_into}, breaking \"edge\": none after [1] vs 1 after [2]"
		)
	);
	let goals = || {
		checker(Model(0, Fault::None))
			.cover("any", |_| true)
			.cover("one", |s| s.0 == 1)
			.cover("two", |s| s.0 == 2)
	};
	let differ = "goal \"one\": true vs false, goal \"two\": false vs true";
	assert_eq!(
		told(|| drop(goals().canonical(group).audit().check())),
		format!("{forks}: {differ}")
	);
	assert_eq!(
		told(|| drop(goals().quotient(group).audit().check())),
		format!("quotient key 1 disagrees after [1] and [2]: {differ}")
	);

	let uneven = |uneven| {
		let key = |s: &Lopsided| if s.0 == 2 { 1 } else { s.0 };
		told(|| drop(checker(Lopsided(0, uneven)).canonical(key).audit().check()))
	};
	let twins = "canonical key 1 disagrees after [0] and [1]";
	assert_eq!(uneven(Uneven::Refusals), format!("{twins}: refused events: 0 vs 1"));
	assert_eq!(
		uneven(Uneven::Steps),
		format!(
			"{twins}: steps like 0 into key 2 (first reached after [0, 0]), breaking no rule: 2 after [0] vs 1 after [1]; \
			 steps like 1 into key 3 (first reached after [0, 2]), breaking no rule: 1 after [0] vs 2 after [1]"
		)
	);
}

/// As [`a_disagreement_names_what_differs`], of what only a liveness search reads.
#[test]
fn a_disagreement_names_fairness_and_properties() {
	let run = |split| {
		checker(Twins(0, split))
			.quotient(|t: &Twins| t.0 - u8::from(t.0 == 2))
			.audit()
	};
	let live =
		|split, properties: &[Property<'_, Twins>]| told(|| drop(run(split).with_properties(properties.iter()).live()));
	let twins = "quotient key 1 disagrees after [0] and [1]";
	let within = "steps like 0 into key 1 (first reached after [0]), breaking no rule";
	let onward = "steps like 1 into key 2 (first reached after [0, 1]), breaking no rule";
	let first = "some after [0] vs none after [1]";
	let second = "none after [0] vs some after [1]";
	let settles = [Property::settles("Settles", |t: &Twins| t.0 == 4)];
	assert_eq!(
		live(Split::Inner, &settles),
		format!(
			"{twins}: {within}, fairness [Weak(\"inner\")]: {first}; {within}, fairness [Weak(\"other\")]: {second}"
		)
	);
	assert_eq!(
		live(Split::Outer, &settles),
		format!(
			"{twins}: {onward}, fairness [Weak(\"outer\")]: {first}; {onward}, fairness [Weak(\"other\")]: {second}"
		)
	);
	// The other key it leads to.
	assert_eq!(
		live(Split::Next, &settles),
		format!(
			"{twins}: {onward}, fairness [Weak(\"outer\")]: {first}; steps like 1 into key 3 (first reached after \
			 [1, 1]), breaking no rule, fairness [Weak(\"outer\")]: {second}"
		)
	);
	// Only one twin takes it, as no step into its own state counts.
	assert_eq!(
		live(Split::Stutter, &settles),
		format!("{twins}: {within}, fairness [Weak(\"inner\")]: {first}")
	);
	let marks = [
		Property::settles("Holds", |_| true),
		Property::settles("P", |t: &Twins| t.0 != 2),
	];
	assert_eq!(
		live(Split::None, &marks),
		format!("{twins}: property \"P\": its state predicates disagree")
	);
	let judges = [
		Property::settles("Holds", |_| true),
		Property::steps_settle("P", |a: &Twins, b: &Twins| (a.0, b.0) != (2, 3)),
	];
	assert_eq!(
		live(Split::None, &judges),
		format!(
			"{twins}: {onward}, fairness [Weak(\"outer\")], property \"P\" true: {first}; \
			 {onward}, fairness [Weak(\"outer\")], property \"P\" false: {second}"
		)
	);
	// A stutter is told apart by its goal alone.
	assert_eq!(
		told(|| drop(
			run(Split::Idle)
				.cover_step("two", |_, e, _| *e == 2)
				.with_properties(settles.iter())
				.live()
		)),
		format!(
			"{twins}: steps like 2 into key 1 (first reached after [0]), breaking no rule, goal \"two\" true, \
			 which no property reads: {second}"
		)
	);
}

/// Each answer that changes when asked again says so, and shows both.
#[test]
fn nondeterminism_shows_both_answers() {
	for (fault, expected) in [
		(
			Fault::Events,
			"`events` after [] is not deterministic: [0, 1, 2], then [0]",
		),
		(
			Fault::Enabled,
			"step enabledness for 1 after [] is not deterministic: accepted, then refused",
		),
		(
			Fault::Next,
			"step for 1 after [] is not deterministic: taken twice, it produced unequal states:\n  first: Model(1, Next)\n second: Model(2, Next)",
		),
		(
			Fault::Output,
			"step output for 1 after [] is not deterministic: [false], then [true]",
		),
		(
			Fault::Rule,
			"step rule for 1 after [] is not deterministic: Some(\"step\"), then None",
		),
		(
			Fault::Transition,
			"transition for 1 after [] is not deterministic: Ok(()), then Err(\"edge\")",
		),
		(
			Fault::Invariant,
			"invariant after [] is not deterministic: Ok(()), then Err(\"bad\")",
		),
		(
			Fault::Quiet,
			"quiet after [1, 3] is not deterministic: Ok(()), then Err(\"quiet\")",
		),
	] {
		assert_eq!(told(|| drop(checker(Model(0, fault)).audit().check())), expected);
	}
	let run = || checker(Model(0, Fault::None)).audit();
	assert_eq!(
		told(|| drop(run().cover("calm", |_| false).cover("shaky", |_| flip()).check())),
		"goal \"shaky\" after [] is not deterministic: false, then true"
	);
	assert_eq!(
		told(|| drop(run().find_step(|_, _, _| flip()))),
		"goal \"find\" for 1 after [] is not deterministic: false, then true"
	);
	assert_eq!(
		told(|| drop(run().property(Property::settles("shaky", |_| flip())).live())),
		"property \"shaky\" after [] is not deterministic: its predicates answer differently when asked again"
	);
	assert_eq!(
		told(|| drop(run().property(Property::steps_settle("shaky", |_, _| flip())).live())),
		"property \"shaky\" for 1 after [] is not deterministic: Some(false), then Some(true)"
	);
	assert_eq!(
		told(|| drop(checker(Model(0, Fault::Fairness)).audit().property(never()).live())),
		"fairness for 1 after [] is not deterministic: [], then [Weak(())]"
	);
	// A key that reads a flag of its own.
	let shaky = |s: &Model| (s.0, flip());
	assert_eq!(
		told(|| drop(checker(Model(0, Fault::None)).canonical(shaky).audit().check())),
		"klaw: the canonical key panicked after events []: canonical is not deterministic: it returned unequal keys for \
		 one state"
	);
}

#[test]
fn audit_rejects_duplicate_equal_events() {
	#[derive(Clone, Debug, PartialEq, Eq, Hash)]
	struct Duplicate;

	impl Machine for Duplicate {
		type Event = u8;

		fn events(&self, out: &mut Vec<u8>) {
			out.extend([0, 0]);
		}

		fn step(&self, _: &u8, cx: Step<'_, Self>) -> klaw::Transition {
			cx.refuse()
		}
	}

	rejects("duplicate equal events", || drop(checker(Duplicate).audit().check()));
}

/// A goal that reads what a later one sets answers alike twice in a row, but not once every goal
/// is asked again.
#[test]
fn goals_may_not_depend_on_each_other() {
	let seen = AtomicBool::new(false);
	let run = checker(Model(0, Fault::None))
		.cover("after", |_| seen.load(Ordering::Relaxed))
		.cover("mark", |s| {
			seen.fetch_or(s.0 == 1, Ordering::Relaxed);
			s.0 == 1
		});
	assert_eq!(
		told(|| drop(run.audit().check())),
		"goal \"after\" after [1] is not deterministic: false, then true"
	);
}

/// A collision says whether a state or its key hashes too little, and what to fix.
#[test]
fn a_collision_names_what_collides() {
	let fix = "`Hash` must feed every field `Eq` compares, and the length of each collection";
	let run = |fault| checker(Model(0, fault)).audit();
	assert_eq!(
		told(|| drop(run(Fault::Hash).check())),
		format!("Hash collision for unequal states after [] and [1]: {fix}")
	);
	let keyed = |s: &Model| Model(group(s), Fault::Hash);
	assert_eq!(
		told(|| drop(run(Fault::None).canonical(keyed).check())),
		format!("Hash collision for unequal canonical keys after [] and [1]: {fix}")
	);
	assert_eq!(
		told(|| drop(run(Fault::None).quotient(keyed).check())),
		format!("Hash collision for unequal quotient keys after [] and [1]: {fix}")
	);
}

/// A count up to `last`, whose clones share one token.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Counted {
	at: u16,
	last: u16,
	token: Arc<()>,
}

impl Machine for Counted {
	type Event = ();

	fn events(&self, out: &mut Vec<()>) {
		out.push(());
	}

	fn step(&self, (): &(), cx: Step<'_, Self>) -> klaw::Transition {
		if self.at == self.last {
			return cx.refuse();
		}
		cx.update(|next| next.at += 1)
	}

	fn quiet(&self) -> Result<(), &'static str> {
		Ok(())
	}
}

/// An audit without a key keeps each state once, besides the two samples of 256 and the few at hand.
#[test]
fn an_audit_keeps_each_state_once() {
	let most = AtomicUsize::new(0);
	let token = Arc::new(());
	let init = Counted {
		at: 0,
		last: 3_000,
		token: Arc::clone(&token),
	};
	let report = checker(init)
		.audit()
		.cover("end", |s| {
			most.fetch_max(Arc::strong_count(&token), Ordering::Relaxed);
			s.at == s.last
		})
		.check()
		.unwrap();
	assert_eq!(report.stats.distinct, 3_001);
	let most = most.into_inner();
	assert!(
		(3_001..3_001 + 512 + 16).contains(&most),
		"{most} clones of 3,001 states"
	);
}

/// A reading that is not equal to itself, as a `NaN` is not.
#[derive(Clone, Debug)]
struct Reading;

impl PartialEq for Reading {
	fn eq(&self, _: &Self) -> bool {
		false
	}
}

impl Eq for Reading {}

impl Hash for Reading {
	fn hash<H: Hasher>(&self, _: &mut H) {}
}

impl Machine for Reading {
	type Event = ();

	fn events(&self, _: &mut Vec<()>) {}

	fn step(&self, _: &(), cx: Step<'_, Self>) -> klaw::Transition {
		cx.refuse()
	}
}

#[test]
fn a_state_must_equal_itself() {
	assert_eq!(
		told(|| drop(checker(Reading).audit().check())),
		"klaw: `Hash` or `Eq` panicked after events []: a state is unequal to its clone: it must equal itself, and \
		 `Clone` must keep all that `Eq` compares"
	);
}

/// The key is stable even when cloning a concrete state changes its value or just its hash.
#[test]
fn reductions_check_concrete_clones_at_the_root_and_past_the_frontier() {
	#[derive(Debug)]
	struct Broken {
		at: u8,
		break_at: u8,
		hash_only: bool,
	}

	impl Clone for Broken {
		fn clone(&self) -> Self {
			Self {
				at: self.at + u8::from(self.at == self.break_at),
				..*self
			}
		}
	}

	impl PartialEq for Broken {
		fn eq(&self, other: &Self) -> bool {
			self.hash_only || self.at == other.at
		}
	}
	impl Eq for Broken {}

	impl Hash for Broken {
		fn hash<H: Hasher>(&self, state: &mut H) {
			self.at.hash(state);
		}
	}

	impl Machine for Broken {
		type Event = ();

		fn events(&self, out: &mut Vec<()>) {
			out.push(());
		}

		fn step(&self, _: &(), cx: Step<'_, Self>) -> klaw::Transition {
			cx.update(|next| next.at = 1)
		}
	}

	for break_at in [0, 1] {
		for (hash_only, message) in [
			(false, "a state is unequal to its clone"),
			(true, "a state and its clone are equal but of unequal `Hash`"),
		] {
			let run = || {
				checker(Broken {
					at: 0,
					break_at,
					hash_only,
				})
				.max_depth(0)
			};
			let expected = told(|| drop(run().audit().check()));
			assert!(expected.contains(message), "{expected}");
			assert_eq!(told(|| drop(run().canonical(|_| ()).audit().check())), expected);
			assert_eq!(told(|| drop(run().quotient(|_| ()).audit_merges().check())), expected);
		}
	}
}

/// Each event leads to its own leaf. The last leaf compares equal to a chosen
/// earlier one, even though its event still feeds the hash.
#[derive(Clone, Debug)]
struct Fan {
	event: u16,
	last_equals: u16,
}

impl Fan {
	const LAST: u16 = 1024;

	fn value(&self) -> u16 {
		if self.event == Self::LAST {
			self.last_equals
		} else {
			self.event
		}
	}
}

impl PartialEq for Fan {
	fn eq(&self, other: &Self) -> bool {
		self.value() == other.value()
	}
}

impl Eq for Fan {}

impl Hash for Fan {
	fn hash<H: Hasher>(&self, state: &mut H) {
		self.event.hash(state);
	}
}

impl Machine for Fan {
	type Event = u16;

	fn events(&self, out: &mut Vec<u16>) {
		if self.event == 0 {
			out.extend(1..=Self::LAST);
		}
	}

	fn step(&self, event: &u16, cx: Step<'_, Self>) -> klaw::Transition {
		cx.update(|next| next.event = *event)
	}

	fn quiet(&self) -> Result<(), &'static str> {
		Ok(())
	}
}

#[test]
fn equal_states_and_keys_beyond_the_prefix() {
	let run = |last_equals| checker(Fan { event: 0, last_equals });
	// 255 ends the fixed prefix. The reservoir has already filled when 704
	// arrives, and the fixed seed keeps it until the last event.
	for prior in [255, 704] {
		let conflict = format!("of unequal `Hash` after [{prior}] and [1024]");
		rejects(&format!("equal states {conflict}"), || drop(run(prior).audit().check()));
		// Give the concrete leaves distinct identities and break only the key.
		let key = |leaf: &Fan| Fan {
			last_equals: prior,
			..*leaf
		};
		rejects(&format!("canonical returned equal keys {conflict}"), || {
			drop(run(Fan::LAST).canonical(key).audit_merges().check());
		});
		rejects(&format!("quotient returned equal keys {conflict}"), || {
			drop(run(Fan::LAST).quotient(key).audit_limit(1).check());
		});
	}
}

/// The step into a rule-breaking target is named once, as the event, not also as a step taken.
#[test]
fn a_panic_comparing_a_rule_breaking_target_names_its_step_once() {
	#[derive(Debug, PartialEq, Eq, Hash)]
	struct Uncopied(u8);

	impl Clone for Uncopied {
		fn clone(&self) -> Self {
			assert!(self.0 != 2, "clone boom");
			Self(self.0)
		}
	}

	impl Machine for Uncopied {
		type Event = u8;

		fn events(&self, out: &mut Vec<u8>) {
			out.push(self.0 + 1);
		}

		fn step(&self, event: &u8, cx: Step<'_, Self>) -> klaw::Transition {
			let (next, mut commit) = cx.mutate();
			next.0 = *event;
			commit.require(*event != 2, "NotTwo");
			commit.done()
		}
	}

	assert_eq!(
		told(|| drop(checker(Uncopied(0)).canonical(|state| state.0).audit().check())),
		"klaw: `Hash` or `Eq` panicked on 2 after events [1]: clone boom"
	);
}

/// A rule-breaking step into an admitted state of the same hash needs no look at the others.
#[test]
fn a_rule_breaking_step_into_a_known_state_compares_it_with_no_other() {
	const LEAVES: u8 = 200;

	thread_local!(static UNEQUAL: Cell<usize> = const { Cell::new(0) });

	/// A root with many leaves, one of which steps to another, breaking a rule, if `breaks`.
	#[derive(Clone, Debug, Eq)]
	struct Star {
		at: u8,
		breaks: bool,
	}

	impl PartialEq for Star {
		fn eq(&self, other: &Self) -> bool {
			UNEQUAL.with(|unequal| unequal.set(unequal.get() + usize::from(self.at != other.at)));
			self.at == other.at
		}
	}

	impl Hash for Star {
		fn hash<H: Hasher>(&self, state: &mut H) {
			self.at.hash(state);
		}
	}

	impl Machine for Star {
		type Event = u8;

		fn events(&self, out: &mut Vec<u8>) {
			match self.at {
				0 => out.extend(1..=LEAVES),
				1 if self.breaks => out.push(2),
				_ => {}
			}
		}

		fn step(&self, event: &u8, cx: Step<'_, Self>) -> klaw::Transition {
			let (next, mut commit) = cx.mutate();
			next.at = *event;
			commit.require(self.at == 0, "FromRoot");
			commit.done()
		}

		fn quiet(&self) -> Result<(), &'static str> {
			Ok(())
		}
	}

	let compared = |breaks| {
		UNEQUAL.with(|unequal| unequal.set(0));
		let result = checker(Star { at: 0, breaks })
			.canonical(|star| star.at)
			.audit()
			.check();
		assert_eq!(result.is_err(), breaks);
		UNEQUAL.with(Cell::get)
	};
	// Hash tables compare a few unequal states by chance.
	let (without, with) = (compared(false), compared(true));
	assert!(
		with < without + usize::from(LEAVES) / 2,
		"{with} comparisons, or {without} without the step"
	);
}

/// Wherever an audit hashes or compares a fairness class, a panic names the step promising it.
#[test]
fn a_panicking_fairness_class_names_its_step() {
	thread_local!(static LEFT: Cell<usize> = const { Cell::new(0) });

	fn call() {
		LEFT.with(|left| left.set(left.get().checked_sub(1).expect("class boom")));
	}

	#[derive(Clone, Debug, Eq)]
	struct Class(u8);

	impl PartialEq for Class {
		fn eq(&self, other: &Self) -> bool {
			call();
			self.0 == other.0
		}
	}

	impl Hash for Class {
		fn hash<H: Hasher>(&self, state: &mut H) {
			call();
			self.0.hash(state);
		}
	}

	#[derive(Clone, Debug, PartialEq, Eq, Hash)]
	struct Line(u8);

	impl Machine for Line {
		type Event = u8;

		fn events(&self, out: &mut Vec<u8>) {
			out.extend((self.0 < 3).then_some(self.0 + 1));
		}

		fn step(&self, event: &u8, cx: Step<'_, Self>) -> klaw::Transition {
			cx.update(|next| next.0 = *event)
		}

		fn quiet(&self) -> Result<(), &'static str> {
			Ok(())
		}
	}

	impl Fair for Line {
		type Class = Class;

		fn fairness(&self, _: &u8, _: &Self, out: &mut Vec<Fairness<Class>>) {
			out.extend([Fairness::Weak(Class(0)), Fairness::Weak(Class(1))]);
		}
	}

	let mut steps = HashSet::new();
	for calls in 0.. {
		LEFT.with(|left| left.set(calls));
		let done = Property::eventually("done", |line: &Line| line.0 == 3);
		let result = catch_unwind(AssertUnwindSafe(|| {
			checker(Line(0)).audit().property(done).live().unwrap()
		}));
		let Err(error) = result else { break };
		let message = error.downcast::<String>().expect("a message");
		let Some(rest) = message.strip_prefix("klaw: `Hash` or `Eq` of a fairness class panicked on ") else {
			// The audit passed. The search after it blames `fairness`.
			assert!(message.starts_with("klaw: `fairness` panicked on "), "{message}");
			continue;
		};
		let (step, _) = rest.split_once(": class boom").expect("the class's own message");
		steps.insert(step.to_owned());
	}
	let expected = ["1 after events []", "2 after events [1]", "3 after events [1, 2]"];
	assert_eq!(steps, HashSet::from(expected.map(str::to_owned)));
}

#[test]
fn two_step_merge_compares_renamed_suffixes() {
	for fault in [Fault::AsymmetricRule, Fault::AsymmetricQuiet, Fault::AsymmetricNext] {
		let key = || checker(Model(0, fault));
		for search in [
			&(|| drop(key().quotient(group).audit_merges().check())) as &dyn Fn(),
			&|| drop(key().canonical(group).audit_merges().check()),
			&|| drop(key().quotient(group).audit_merges().threads(2).check()),
			&|| drop(key().canonical(group).audit_merges().threads(2).check()),
		] {
			rejects("disagrees after [1, 3] and [2, 4]", search);
		}
	}
}

#[test]
fn two_step_merge_observes_goals_and_properties() {
	let run = || checker(Model(0, Fault::None));
	rejects(r#"goal "four""#, || {
		drop(
			run()
				.canonical(group)
				.audit_merges()
				.cover("four", |m| m.0 == 4)
				.check(),
		);
	});
	rejects(r#"property "four""#, || {
		let property = Property::eventually("four", |m: &Model| m.0 == 4);
		drop(run().quotient(group).audit_merges().property(property).live());
	});
}

#[test]
fn two_step_history_uses_only_the_admitted_prefix() {
	struct Fork;

	impl klaw::History for Fork {
		type State = u8;
		type Event = u8;

		fn init(&self, _: &mut klaw::Rules) -> u8 {
			0
		}

		fn events(&self, _: &[u8], state: &u8, out: &mut Vec<u8>) {
			match state {
				0 => out.extend([1, 2]),
				1 | 2 => out.push(3),
				3 | 4 => out.push(5),
				_ => {}
			}
		}

		fn step(&self, state: u8, event: &u8, cx: klaw::HistoryStep<'_, u8>) -> klaw::Transition {
			cx.accept(if state == 0 { *event } else { state + 2 })
		}

		fn quiet(&self, _: &u8) -> Result<(), &'static str> {
			Ok(())
		}
	}

	let goal = |_: &Fork, state: &u8| *state == 6;
	let key = |state: &u8| state.div_ceil(2);
	let run = || klaw::history(Fork).max_depth(3).key(key).audit_merges();
	// The merge at 2 precedes the last slot. Which keys fit is decided in
	// search order. No goals on the over-budget child or grandchild.
	for cap in [2, 3] {
		let result = run().max_histories(cap).find(|_, state| {
			assert!(usize::from(key(state)) < cap);
			false
		});
		assert_eq!(result.unwrap_err().bound, klaw::Bound::Histories(cap));
	}
	let cut = klaw::history(Fork).max_depth(2).key(key).audit_merges().find(goal);
	assert_eq!(cut.unwrap_err().bound, klaw::Bound::Depth(2));
	let leaf = klaw::history(Fork).up_to(2).key(key).audit_merges().find(goal);
	assert_eq!(leaf.unwrap(), None);
	for cap in [4, 5] {
		rejects("histories [1, 3, 5] and [2, 3, 5]", || {
			drop(run().max_histories(cap).find(goal))
		});
	}
}

/// Every user `Eq`, `Hash`, and `Clone` call inside `Agreement::target`,
/// `Agreement::broken`, `Agreement::remember`, and `Reduction::number` must carry
/// full event-path panic attribution.
#[test]
fn audit_blames_key_and_state_panics_in_agreement_and_reduction() {
	#[derive(Clone, Copy, Debug, PartialEq, Eq)]
	enum Where {
		/// `Agreement::target`: `key.value == own.value`
		TargetKeyEqOwn,
		/// `Agreement::target`: `*prior == key.value` on colliding key hashes
		TargetKeyEqPrior,
		/// `Agreement::target`: `self.seen.get(next)` / `sampled.conflict`
		TargetStateSeen,
		/// `Agreement::broken`: `self.seen.get(next)` / `sampled.conflict`
		BrokenStateSeen,
		/// `Agreement::remember`: `state.clone()` / `seen.insert`
		RememberState,
		/// `Reduction::number`: `self.keys.entry(value.clone())` / `sampled`
		ReductionNumberKey,
	}

	#[derive(Debug)]
	struct FaultyState {
		at: u8,
		fault: Where,
		broken: bool,
		hits: Arc<AtomicUsize>,
	}

	impl Clone for FaultyState {
		fn clone(&self) -> Self {
			if self.fault == Where::RememberState && self.at == 1 {
				// Step 1->next clones: 1st/2nd in determinism::step, 3rd in Agreement::key (reduced),
				// 4th in Agreement::remember (`sampled.keep` / `seen.insert`).
				let n = self.hits.fetch_add(1, Ordering::Relaxed);
				if n == 2 {
					panic!("remember state clone boom");
				}
			}
			Self {
				at: self.at,
				fault: self.fault,
				broken: self.broken,
				hits: self.hits.clone(),
			}
		}
	}

	impl PartialEq for FaultyState {
		fn eq(&self, other: &Self) -> bool {
			if self.fault == Where::TargetStateSeen && (self.at == 1 || other.at == 1) {
				// Panics when `self.seen.get(next)` / `sampled.conflict` compares against state 0.
				if self.at != other.at && self.hits.fetch_add(1, Ordering::Relaxed) >= 1 {
					panic!("target state seen eq boom");
				}
			}
			if self.fault == Where::BrokenStateSeen && (self.at == 1 || other.at == 1) {
				// Panics when `Agreement::broken` probes `self.seen.get(next)` / `sampled.conflict`.
				if self.at != other.at && self.hits.fetch_add(1, Ordering::Relaxed) >= 1 {
					panic!("broken state seen eq boom");
				}
			}
			self.at == other.at
		}
	}

	impl Eq for FaultyState {}

	impl Hash for FaultyState {
		fn hash<H: Hasher>(&self, h: &mut H) {
			if matches!(self.fault, Where::TargetStateSeen | Where::BrokenStateSeen) {
				// Force HashMap bucket collision with state 0 so `self.seen.get(next)` calls `Eq`.
				0u8.hash(h);
			} else {
				self.at.hash(h);
			}
		}
	}

	impl Machine for FaultyState {
		type Event = u8;

		fn events(&self, out: &mut Vec<u8>) {
			if self.at == 0 {
				out.push(1);
			}
		}

		fn step(&self, event: &u8, cx: Step<'_, Self>) -> klaw::Transition {
			let (next, mut commit) = cx.mutate();
			next.at = *event;
			if self.broken {
				commit.require(false, "broken");
			}
			commit.done()
		}

		fn quiet(&self) -> Result<(), &'static str> {
			Ok(())
		}
	}

	#[derive(Debug)]
	struct FaultyKey {
		val: u8,
		fault: Where,
		hits: Arc<AtomicUsize>,
	}

	impl Clone for FaultyKey {
		fn clone(&self) -> Self {
			if self.fault == Where::ReductionNumberKey && self.val == 1 {
				// 1st clone is inside `Agreement::key` (clone-agreement check);
				// 2nd clone is inside `Reduction::number` (`self.keys.entry(value.clone())`).
				if self.hits.fetch_add(1, Ordering::Relaxed) == 1 {
					panic!("reduction number key clone boom");
				}
			}
			Self {
				val: self.val,
				fault: self.fault,
				hits: self.hits.clone(),
			}
		}
	}

	impl PartialEq for FaultyKey {
		fn eq(&self, other: &Self) -> bool {
			if self.fault == Where::TargetKeyEqOwn && self.val != other.val {
				panic!("target key eq own boom");
			}
			if self.fault == Where::TargetKeyEqPrior && self.val != other.val {
				// 1st unequal eq is `key.value == own.value`, 2nd is `*prior == key.value` on colliding hash!
				if self.hits.fetch_add(1, Ordering::Relaxed) == 1 {
					panic!("target key eq prior boom");
				}
			}
			self.val == other.val
		}
	}

	impl Eq for FaultyKey {}

	impl Hash for FaultyKey {
		fn hash<H: Hasher>(&self, h: &mut H) {
			if self.fault == Where::TargetKeyEqPrior {
				// Same hash for key 0 and key 1 so `self.keys.get(&key.hash)` triggers `*prior == key.value`.
				0u8.hash(h);
			} else {
				self.val.hash(h);
			}
		}
	}

	for (fault, broken, expected) in [
		(
			Where::TargetKeyEqOwn,
			false,
			"klaw: the canonical key panicked on 1 after events []: target key eq own boom",
		),
		(
			Where::TargetKeyEqPrior,
			false,
			"klaw: the canonical key panicked on 1 after events []: target key eq prior boom",
		),
		(
			Where::TargetStateSeen,
			false,
			"klaw: `Hash` or `Eq` panicked on 1 after events []: target state seen eq boom",
		),
		(
			Where::BrokenStateSeen,
			true,
			"klaw: `Hash` or `Eq` panicked on 1 after events []: broken state seen eq boom",
		),
		(
			Where::RememberState,
			false,
			"klaw: `Hash` or `Eq` panicked on 1 after events []: remember state clone boom",
		),
		(
			Where::ReductionNumberKey,
			false,
			"klaw: the canonical key panicked on 1 after events []: reduction number key clone boom",
		),
	] {
		let state_hits = Arc::new(AtomicUsize::new(0));
		let key_hits = Arc::new(AtomicUsize::new(0));
		let init = FaultyState {
			at: 0,
			fault,
			broken,
			hits: state_hits,
		};
		let result = catch_unwind(AssertUnwindSafe(|| {
			let _ = checker(init)
				.canonical(move |s: &FaultyState| FaultyKey {
					val: s.at,
					fault,
					hits: key_hits.clone(),
				})
				.audit()
				.check();
		}))
		.expect_err("expected audit panic");
		let msg = result
			.downcast_ref::<String>()
			.map(String::as_str)
			.or_else(|| result.downcast_ref::<&str>().copied())
			.unwrap();
		assert_eq!(msg, expected, "{fault:?}");
	}
}
