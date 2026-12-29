//! Properties of fair behaviors against brute force over every set of nodes one could repeat.

use crate::liveness_common as common;
use crate::support;

use std::cell::Cell;
use std::hash::Hash;
use std::rc::Rc;

use common::{N, Promise, Promises, Prop, S, W, Walk, WalkStep, oracle, random, validate, walk};
use klaw::{Bound, Checker, Error, Fair, Fairness, Machine, Property, Step, checker};
use support::violation;

/// Check `prop` on `init` with both fingerprint and exact matching, which must agree,
/// validating any lasso, and return its stem and cycle as nodes.
fn run(init: &Walk, prop: Prop) -> Option<(Vec<u8>, Vec<u8>)> {
	let fingerprint = lasso(checker(init.clone()).fingerprint().assume_sound(), init, prop);
	let exact = lasso(checker(init.clone()), init, prop);
	assert_eq!(exact, fingerprint, "exact matching disagrees on {prop:?}");
	for audited in [
		checker(init.clone()).audit(),
		checker(init.clone()).fingerprint().audit(),
		checker(init.clone()).audit_limit(2),
	] {
		assert_eq!(
			lasso(audited, init, prop),
			fingerprint,
			"an audit disagrees on {prop:?}"
		);
	}
	fingerprint
}

fn lasso(
	checker: Checker<'_, Walk, klaw::Full, klaw::Identity, impl klaw::AuditReady>,
	init: &Walk,
	prop: Prop,
) -> Option<(Vec<u8>, Vec<u8>)> {
	let result = checker.property(prop.property().clone()).live();
	if result.is_ok() {
		return None;
	}
	let violation = violation(result);
	validate(init, prop, &violation);
	// The stem's states, then the cycle's, as one replay through both reaches them.
	let mut nodes: Vec<u8> = violation.replay().steps().iter().map(|step| step.state.at).collect();
	let cycle = nodes.split_off(violation.trace().events.len());
	Some((nodes, cycle))
}

#[test]
fn weak_fairness_forbids_stopping() {
	let at_one = Prop::Eventually(0b10);
	// Unpromised, the walk may stop at 0 forever.
	assert_eq!(run(&walk(2, &[(0, 1, N)]), at_one), Some((vec![], vec![])));
	assert_eq!(run(&walk(2, &[(0, 1, W)]), at_one), None);
}

#[test]
fn strong_fairness_outlasts_flapping_where_weak_starves() {
	// 0 and 1 flap; only 1 may step to 2, so the step is enabled every other state.
	let flap = |fair| walk(3, &[(0, 1, Promise::Weak(1)), (1, 0, N), (1, 2, fair)]);
	let at_two = Prop::Eventually(0b100);
	assert_eq!(run(&flap(W), at_two), Some((vec![], vec![1, 0])));
	assert_eq!(run(&flap(S), at_two), None);
}

#[test]
fn strong_fairness_keeps_the_subcycle_that_never_enables_it() {
	// 1 enables the strongly fair exit to 2; 0 and 3 cycle on a weakly fair class without
	// ever enabling it, so that livelock survives once 1 is pruned.
	let init = walk(
		4,
		&[
			(0, 1, N),
			(1, 0, N),
			(1, 2, S),
			(0, 3, Promise::Weak(1)),
			(3, 0, Promise::Weak(1)),
		],
	);
	assert_eq!(run(&init, Prop::Eventually(0b100)), Some((vec![], vec![3, 0])));
}

#[test]
fn lasso_fairness_explains_taken_and_disabled_classes() {
	let init = walk(3, &[(0, 1, Promise::Weak(0)), (1, 0, N), (1, 2, Promise::Weak(1))]);
	let violation = violation(
		checker(init)
			.property(Prop::Eventually(0b100).property().clone())
			.live(),
	);
	let fairness = violation.lasso_fairness().expect("a lasso explanation");
	assert_eq!(fairness.taken.len(), 1);
	assert_eq!(fairness.taken[0].class, "0");
	assert!(!fairness.taken[0].strong);
	assert_eq!(fairness.taken[0].step, 1);
	assert_eq!(fairness.disabled_weak.len(), 1);
	assert_eq!(fairness.disabled_weak[0].class, "1");
	assert_eq!(fairness.disabled_weak[0].step, 0);
	let text = violation.to_string();
	assert!(
		text.contains("--- cycle repeats from step 1 to 2 forever ---"),
		"{text}"
	);
	assert!(
		text.contains("cycle fairness: taken Weak(0); disabled Weak(1) at step 0"),
		"{text}"
	);
}

#[test]
fn lasso_fairness_reports_a_strong_class_never_enabled() {
	let init = walk(
		4,
		&[
			(0, 1, N),
			(1, 0, N),
			(1, 2, Promise::Strong(2)),
			(0, 3, Promise::Weak(1)),
			(3, 0, Promise::Weak(1)),
		],
	);
	let violation = violation(
		checker(init)
			.property(Prop::Eventually(0b100).property().clone())
			.live(),
	);
	let fairness = violation.lasso_fairness().expect("a lasso explanation");
	assert_eq!(fairness.never_enabled.len(), 1);
	assert_eq!(fairness.never_enabled[0].class, "2");
	assert!(fairness.never_enabled[0].strong);
	assert!(violation.to_string().contains("never enabled: Strong(2)"));
}

#[test]
fn stuttering_lasso_explains_that_no_fair_class_is_enabled() {
	let init = walk(3, &[(0, 1, N), (1, 2, Promise::Strong(0))]);
	let violation = violation(
		checker(init)
			.property(Property::eventually("Never", |_: &Walk| false).clone())
			.live(),
	);
	let fairness = violation.lasso_fairness().expect("a lasso explanation");
	assert!(fairness.taken.is_empty());
	assert!(fairness.disabled_weak.is_empty());
	assert_eq!(fairness.never_enabled.len(), 1);
	assert_eq!(fairness.never_enabled[0].class, "0");
	let text = violation.to_string();
	assert!(text.contains("--- stutters forever ---"), "{text}");
	assert!(
		text.contains("cycle fairness: no fair class is enabled at step 0"),
		"{text}"
	);
	assert!(text.contains("never enabled: Strong(0)"), "{text}");
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct LongLasso(u8);

impl Machine for LongLasso {
	type Event = ();

	fn step(&self, _: &(), cx: Step<'_, Self>) -> klaw::Transition {
		let value = match self.0 {
			0..=79 => self.0 + 1,
			80 => 81,
			81 => 80,
			_ => return cx.refuse(),
		};
		cx.update(|next| next.0 = value)
	}

	fn events(&self, out: &mut Vec<()>) {
		out.push(());
	}
}

impl Fair for LongLasso {
	type Class = ();

	fn fairness(&self, (): &(), _: &Self, out: &mut Vec<Fairness>) {
		out.push(Fairness::Weak(()));
	}
}

#[test]
fn long_lasso_display_keeps_its_cycle_boundary_visible() {
	let violation = violation(
		checker(LongLasso(0))
			.property(Property::eventually("Never", |_| false).clone())
			.live(),
	);
	let text = violation.to_string();
	assert!(text.contains("\n80: ()\n"), "{text}");
	assert!(
		text.contains("--- cycle repeats from step 81 to 82 forever ---"),
		"{text}"
	);
	assert!(text.contains("\n81: ()\n"), "{text}");
}

#[test]
fn reported_fairness_breakdown_matches_random_cycle_edges() {
	let mut next = random(0x243f_6a88_85a3_08d3);
	for _ in 0..1_000 {
		let nodes = 1 + next(6) as u8;
		let steps: Vec<WalkStep> = (0..next(11))
			.map(|_| {
				let promises = Promises::random(&mut next, |next| match next(3) {
					0 => Promise::Weak(next(3) as u16),
					1 => Promise::Strong(3 + next(3) as u16),
					_ => N,
				});
				(next(nodes as u64) as u8, next(nodes as u64) as u8, promises)
			})
			.collect();
		let init = walk(nodes, &steps);
		let result = checker(init.clone())
			.property(Property::eventually("Never", |_| false).clone())
			.live();
		if let Err(error) = result {
			let violation = violation(Err(error));
			let Some(fairness) = violation.lasso_fairness() else {
				panic!("a lasso explanation");
			};
			let stem = violation.trace().events.len();
			let cycle = violation.cycle().expect("a lasso");
			let mut states = vec![init.at];
			let mut replay = violation.replay();
			while replay.step().is_some() {
				states.push(replay.state().at);
			}
			let enabled = |state: u8, class: u16| {
				init.spec.steps.iter().any(|&(from, to, promises)| {
					from == state && from != to && promises.classes().iter().any(|&(c, _)| c == class)
				})
			};
			let takes = |event: usize, class: u16| init.spec.steps[event].2.classes().iter().any(|&(c, _)| c == class);
			for taken in &fairness.taken {
				let class = taken.class.parse::<u16>().expect("numeric test class");
				let offset = taken.step.checked_sub(stem + 1).expect("cycle step");
				assert!(offset < cycle.len(), "{taken:?}");
				assert!(takes(cycle[offset], class), "{taken:?}");
				assert!((0..offset).all(|i| !takes(cycle[i], class)), "{taken:?}");
			}
			for disabled in &fairness.disabled_weak {
				let class = disabled.class.parse::<u16>().expect("numeric test class");
				let offset = disabled.step.checked_sub(stem).expect("cycle state");
				assert!(offset < cycle.len(), "{disabled:?}");
				assert!(!enabled(states[stem + offset], class), "{disabled:?}");
				assert!(
					(0..cycle.len()).any(|i| enabled(states[stem + i], class)),
					"{disabled:?}"
				);
				assert!((0..cycle.len()).all(|i| !takes(cycle[i], class)), "{disabled:?}");
			}
			for never in &fairness.never_enabled {
				let class = never.class.parse::<u16>().expect("numeric test class");
				assert!((0..cycle.len()).all(|i| !enabled(states[stem + i], class)), "{never:?}");
			}
		}
	}
}

#[test]
fn overlapping_classes_keep_a_behavior_disjoint_ones_forbid() {
	// 0 and 1 loop, and either exits to 2.
	let pc = |loops: Promises, exits: Promise| {
		let exits = exits.into();
		walk(3, &[(0, 1, loops), (1, 0, loops), (0, 2, exits), (1, 2, exits)])
	};
	let at_two = Prop::Eventually(0b100);
	let (next, exit) = (Promise::Weak(0), Promise::Weak(1));
	let loops = Promise::Strong(2);
	// `WF_pc(Next) /\ SF_pc(Loop)`: looping forever takes both.
	let livelock = Some((vec![], vec![1, 0]));
	assert_eq!(run(&pc(Promises([next, loops, N]), next), at_two), livelock);
	// In any order, and promised again.
	assert_eq!(run(&pc(Promises([loops, next, loops]), next), at_two), livelock);
	assert_eq!(run(&pc(Promises([N, loops, next]), next), at_two), livelock);
	// `WF_pc(Exit)` promises more: the exit is always enabled and never taken.
	assert_eq!(run(&pc(loops.into(), exit), at_two), None);
	// So does `WF_pc(Next) /\ SF_pc(Loop) /\ WF_pc(Exit)`.
	let both = walk(
		3,
		&[
			(0, 1, Promises([next, loops, N])),
			(1, 0, Promises([next, loops, N])),
			(0, 2, Promises([next, exit, N])),
			(1, 2, Promises([next, exit, N])),
		],
	);
	assert_eq!(run(&both, at_two), None);
}

#[test]
fn fairness_reads_where_a_step_leads() {
	/// Receiving drops the message at 0 and delivers it at 1, reaching 2, unless it is sent again.
	#[derive(Clone, Debug, PartialEq, Eq, Hash)]
	struct Link {
		at: u8,
		/// Whether only a receive that delivers takes the class.
		outcome: bool,
	}

	#[derive(Clone, Copy, Debug, PartialEq, Eq)]
	enum Event {
		Recv,
		Send,
	}

	impl Machine for Link {
		type Event = Event;

		fn step(&self, event: &Event, cx: Step<'_, Self>) -> klaw::Transition {
			let at = match (self.at, event) {
				(0 | 1, Event::Recv) => self.at + 1,
				(1, Event::Send) => 0,
				_ => return cx.refuse(),
			};
			cx.update(|next| next.at = at)
		}

		fn events(&self, out: &mut Vec<Event>) {
			out.extend([Event::Recv, Event::Send]);
		}

		fn quiet(&self) -> Result<(), &'static str> {
			Ok(())
		}
	}

	impl Fair for Link {
		type Class = &'static str;

		fn fairness(&self, event: &Event, next: &Self, out: &mut Vec<Fairness<&'static str>>) {
			out.push(Fairness::Weak("next"));
			if *event == Event::Recv && (next.at == 2 || !self.outcome) {
				out.push(Fairness::Strong("deliver"));
			}
		}
	}

	let delivers = || [Property::eventually("Delivers", |l: &Link| l.at == 2)];
	for fingerprint in [false, true] {
		let run = |outcome| {
			let search = checker(Link { at: 0, outcome });
			if fingerprint {
				search
					.fingerprint()
					.audit()
					.with_properties(delivers()[0].clone(), delivers().iter().skip(1).cloned())
					.live()
			} else {
				search
					.with_properties(delivers()[0].clone(), delivers().iter().skip(1).cloned())
					.live()
			}
		};
		assert!(run(true).is_ok());
		// Promised by the event alone, a drop takes the class too, so drops may go on forever.
		let violation = violation(run(false));
		assert_eq!(violation.cycle(), Some(&[Event::Recv, Event::Send][..]));
	}
}

#[test]
fn a_class_keeps_one_strength_on_a_step_and_across_them() {
	let steps = [
		walk(2, &[(0, 1, Promises([W, S, N]))]),
		walk(2, &[(0, 1, Promises([S, Promise::Weak(1), W]))]),
		walk(
			3,
			&[(0, 1, Promises([Promise::Weak(1), W, N])), (1, 2, Promises([S, N, N]))],
		),
	];
	for init in steps {
		for audited in [false, true] {
			let live = std::panic::AssertUnwindSafe(|| {
				let checker = checker(init.clone());
				let properties = [Prop::Eventually(0).property()];
				drop(if audited {
					checker
						.audit()
						.with_properties(properties[0].clone(), properties.iter().skip(1).cloned())
						.live()
				} else {
					checker
						.with_properties(properties[0].clone(), properties.iter().skip(1).cloned())
						.live()
				});
			});
			let panic = std::panic::catch_unwind(live).unwrap_err();
			let message = panic.downcast_ref::<String>().expect("a message");
			assert!(
				message.contains("promises class 0 both weak and strong fairness"),
				"{message}"
			);
		}
	}
}

#[test]
fn the_order_and_repeats_of_promises_say_nothing() {
	/// Two states stepping to each other, promised the same classes another way each call.
	#[derive(Clone, Debug)]
	struct Shuffled(bool, Rc<Cell<usize>>);

	impl PartialEq for Shuffled {
		fn eq(&self, other: &Self) -> bool {
			self.0 == other.0
		}
	}

	impl Eq for Shuffled {}

	impl Hash for Shuffled {
		fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
			self.0.hash(state);
		}
	}

	impl Machine for Shuffled {
		type Event = ();

		fn step(&self, _: &(), cx: Step<'_, Self>) -> klaw::Transition {
			cx.update(|next| next.0 = !self.0)
		}

		fn events(&self, out: &mut Vec<()>) {
			out.push(());
		}
	}

	impl Fair for Shuffled {
		type Class = u16;

		fn fairness(&self, (): &(), _: &Self, out: &mut Vec<Promise>) {
			let call = self.1.replace(self.1.get() + 1);
			out.extend([W, Promise::Strong(1), Promise::Weak(2)]);
			out.rotate_left(call % 3);
			out.push([N, W][call % 2]);
		}
	}

	let init = || checker(Shuffled(false, Rc::default()));
	let never = [Property::eventually("Never", |_: &Shuffled| false)];
	for result in [
		init()
			.with_properties(never[0].clone(), never.iter().skip(1).cloned())
			.live(),
		init()
			.audit()
			.with_properties(never[0].clone(), never.iter().skip(1).cloned())
			.live(),
		init()
			.quotient(|s: &Shuffled| s.0)
			.audit()
			.with_properties(never[0].clone(), never.iter().skip(1).cloned())
			.live(),
	] {
		assert_eq!(violation(result).cycle().map(<[_]>::len), Some(2));
	}
}

#[test]
fn reports_a_flapping_choice_that_never_settles() {
	// A relay fed through 0 or 2 keeps switching, unfed at 1 and 3, as WarmSettle's
	// `Pick` livelock does; both steps are the system's own, so weakly fair.
	let react = Promise::Weak(0);
	let deliver = Promise::Weak(1);
	let flap = walk(4, &[(0, 1, react), (1, 2, deliver), (2, 3, react), (3, 0, deliver)]);
	let fed = Prop::Settles(0b0101);
	assert_eq!(run(&flap, fed), Some((vec![], vec![1, 2, 3, 0])));
	// Each switch changes the route, so the routes never settle either.
	let switch = Prop::StepsSettle(1 << 1 | 1 << (2 * 8 + 3));
	assert_eq!(run(&flap, switch), Some((vec![], vec![1, 2, 3, 0])));

	// Once fed through 2 the relay stays.
	let settled = walk(4, &[(0, 1, Promise::Weak(0)), (1, 2, Promise::Weak(1))]);
	assert_eq!(run(&settled, fed), None);
	assert_eq!(run(&settled, switch), None);
}

#[test]
fn leads_to_reports_a_shortest_stem_to_the_trigger() {
	// 1 and 3 trigger, and 2 answers.
	let answered = walk(4, &[(0, 1, W), (1, 2, Promise::Weak(1)), (2, 3, W), (3, 2, W)]);
	assert_eq!(run(&answered, Prop::LeadsTo(0b1010, 0b100)), None);
	// An unpromised step to the dead end 3 leaves 1 unanswered; stopping at 1 is unfair.
	let detour = walk(4, &[(0, 1, W), (1, 2, Promise::Weak(1)), (1, 3, N)]);
	assert_eq!(run(&detour, Prop::LeadsTo(0b10, 0b100)), Some((vec![1, 3], vec![])));
	// `[]<>Q`, no livelock away from 2: the answer keeps coming back, unless the walk
	// may stop at 3.
	assert_eq!(run(&answered, Prop::LeadsTo(0b1111, 0b100)), None);
	assert_eq!(run(&detour, Prop::LeadsTo(0b1111, 0b100)), Some((vec![1, 3], vec![])));
}

#[test]
fn leads_to_finds_a_trigger_inside_the_cycle() {
	// Repeating the ring from 0 visits the trigger 1 forever, unanswered, with no stem;
	// reaching 1 first takes a step.
	let ring = walk(2, &[(0, 1, W), (1, 0, W)]);
	assert_eq!(run(&ring, Prop::LeadsTo(0b10, 0)), Some((vec![], vec![1, 0])));
	// Two steps reach either the dead end 2 through the trigger 1, or the ring of 4 and the
	// trigger 5; on a tie the stem passes the trigger, so the cycle needs nothing more.
	let fork = walk(6, &[(0, 1, W), (1, 2, W), (0, 3, W), (3, 4, W), (4, 5, W), (5, 4, W)]);
	assert_eq!(run(&fork, Prop::LeadsTo(0b100010, 0)), Some((vec![1, 2], vec![])));
}

#[test]
fn checks_rules_before_properties() {
	#[derive(Clone, Debug, PartialEq, Eq, Hash)]
	struct Capped(u8);

	impl Machine for Capped {
		type Event = ();

		fn step(&self, _: &(), cx: Step<'_, Self>) -> klaw::Transition {
			cx.update(|next| next.0 += 1)
		}

		fn invariant(&self) -> Result<(), &'static str> {
			if self.0 > 2 { Err("cap") } else { Ok(()) }
		}

		fn events(&self, out: &mut Vec<()>) {
			out.push(());
		}
	}

	impl Fair for Capped {
		type Class = ();

		fn fairness(&self, (): &(), _: &Self, out: &mut Vec<Fairness>) {
			out.push(Fairness::Unfair);
		}
	}

	// The predicates assume the invariant, as a property may, so they never see 3.
	let within = |c: &Capped| {
		assert!(c.0 <= 2, "saw a state breaking the invariant");
		false
	};
	let properties = [
		Property::eventually("never", within),
		Property::steps_settle("still", move |a, b| within(a) || within(b)),
	];
	let run = || checker(Capped(0));
	for result in [
		run()
			.with_properties(properties[0].clone(), properties.iter().skip(1).cloned())
			.live(),
		run()
			.audit()
			.with_properties(properties[0].clone(), properties.iter().skip(1).cloned())
			.live(),
	] {
		let violation = violation(result);
		assert_eq!(violation.rule, "cap");
		assert!(!violation.is_lasso());
	}
}

#[test]
fn replay_names_fairness_that_changed() {
	thread_local!(static CALLS: Cell<u32> = const { Cell::new(0) });

	/// Two states stepping to each other, whose every step takes a class of its own.
	#[derive(Clone, Debug, PartialEq, Eq, Hash)]
	struct Drift(bool);

	impl Machine for Drift {
		type Event = ();

		fn step(&self, _: &(), cx: Step<'_, Self>) -> klaw::Transition {
			cx.update(|next| next.0 = !self.0)
		}

		fn events(&self, out: &mut Vec<()>) {
			out.push(());
		}
	}

	impl Fair for Drift {
		type Class = u32;

		fn fairness(&self, (): &(), _: &Self, out: &mut Vec<Fairness<u32>>) {
			out.push(Fairness::Weak(CALLS.replace(CALLS.get() + 1)));
		}
	}

	let panic = std::panic::catch_unwind(|| {
		drop(
			checker(Drift(false))
				.property(Property::eventually("never", |_| false).clone())
				.live(),
		)
	})
	.unwrap_err();
	let message = panic.downcast_ref::<String>().unwrap();
	assert!(
		message.contains("takes class 2, which the search never saw"),
		"{message}"
	);
}

#[test]
fn live_stops_at_a_bound() {
	let ring = walk(3, &[(0, 1, W), (1, 2, W), (2, 0, W)]);
	let Err(Error::Exceeded(exceeded)) = checker(ring)
		.max_states(2)
		.property(Prop::Eventually(0b100).property().clone())
		.live()
	else {
		panic!("expected the bound exceeded");
	};
	assert_eq!(exceeded.bound, Bound::States(2));
	assert_eq!(exceeded.trace.events.len(), 2);
	// Nodes 0 and 1, each offered all three steps and taking its own alone.
	assert_eq!((exceeded.stats.refused, &exceeded.levels[..]), (2 * 2, &[1, 1][..]));
}

/// Random graphs of up to six nodes, every property kind, against [`oracle`].
#[test]
fn matches_brute_force_on_random_graphs() {
	let mut broken = 0;
	// How many steps are promised under each number of classes.
	let mut overlaps = [0; 4];
	let cases = common::GRAPHS;
	for (init, prop) in common::graphs() {
		for &(_, _, promises) in &init.spec.steps {
			overlaps[promises.classes().len()] += 1;
		}
		let expected = oracle(&init.spec, prop);
		let got = run(&init, prop).map(|(stem, _)| stem.len());
		assert_eq!(got, expected, "{prop:?} on {:?}", init.spec.steps);
		broken += usize::from(got.is_some());
	}
	// Both outcomes are well represented.
	assert!(
		(cases / 4..cases * 3 / 4).contains(&broken),
		"{broken} of {cases} broken"
	);
	assert!(overlaps.iter().all(|&n| n > 500), "{overlaps:?}");
}

/// A line of states into a ring, long enough to split the index into shards and fill chunks.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Line(u32);

impl Line {
	const RING: u32 = 270_000;
	const LEN: u32 = Self::RING + 10;
}

impl Machine for Line {
	type Event = ();

	fn step(&self, _: &(), cx: Step<'_, Self>) -> klaw::Transition {
		let value = if self.0 + 1 == Self::LEN {
			Self::RING
		} else {
			self.0 + 1
		};
		cx.update(|next| next.0 = value)
	}

	fn events(&self, out: &mut Vec<()>) {
		out.push(());
	}
}

impl Fair for Line {
	type Class = bool;

	fn fairness(&self, (): &(), _: &Self, out: &mut Vec<Fairness<bool>>) {
		out.push(Fairness::Strong(self.0 >= Self::RING));
	}
}

#[test]
fn finds_a_ring_past_a_long_line() {
	let properties = [
		Property::eventually("Ring", |l: &Line| l.0 == Line::RING),
		Property::settles("Last", |l: &Line| l.0 + 1 == Line::LEN),
	];
	let run = || checker(Line(0));
	for result in [
		run()
			.fingerprint()
			.assume_sound()
			.with_properties(properties[0].clone(), properties.iter().skip(1).cloned())
			.live(),
		run()
			.with_properties(properties[0].clone(), properties.iter().skip(1).cloned())
			.live(),
	] {
		let violation = violation(result);
		assert_eq!(violation.rule, "Last");
		assert_eq!(violation.trace().events.len(), Line::RING as usize);
		assert_eq!(violation.cycle().unwrap().len(), 10);
	}
}

#[test]
fn coverage_uses_the_live_graph_after_checking_properties() {
	let ring = || checker(walk(3, &[(0, 1, W), (1, 2, W), (2, 0, W)])).cover("two", |s| s.at == 2);
	let reached = || Prop::Eventually(0b100).property();
	let report = ring().property(reached().clone()).live().unwrap();
	assert_eq!(report.witness("two").unwrap().events, [0, 1]);
	assert_eq!((report.stats.generated, report.stats.refused), (3, 3 * 3 - 3));
	let missing = || ring().cover("never", |_| false);
	assert!(matches!(
		missing().property(Prop::Eventually(0).property().clone()).live(),
		Err(Error::Violation(_))
	));
	assert!(matches!(
		missing().max_states(1).property(reached().clone()).live(),
		Err(Error::Exceeded(_))
	));
	let Err(Error::Uncovered(e)) = missing().property(reached().clone()).live() else {
		panic!()
	};
	assert_eq!((e.reached[0].name.as_ref(), e.reached[0].depth), ("two", 2));
	assert_eq!(
		e.to_string(),
		"uncovered goals [\"never\"] after 3 distinct (depth 2, 0 quiet); reached: \"two\" (depth 2)"
	);
}

#[test]
fn liveness_keeps_owned_property_names() {
	let init = walk(2, &[(0, 1, W), (1, 0, W)]);
	let properties: Vec<_> = (0..4)
		.map(|i| Property::eventually(format!("peer-{i}"), move |s: &Walk| s.at == i))
		.collect();
	let search = || checker(init.clone());
	let results = [
		search()
			.with_properties(properties[0].clone(), properties.iter().skip(1).cloned())
			.live(),
		search()
			.parallel()
			.with_properties(properties[0].clone(), properties.iter().skip(1).cloned())
			.live(),
		search()
			.quotient(|s| s.at)
			.audit()
			.with_properties(properties[0].clone(), properties.iter().skip(1).cloned())
			.live(),
	];
	drop(properties);
	for result in results {
		let err = result.unwrap_err();
		assert_eq!(err.rule(), Some("peer-2"));
		assert!(err.to_string().starts_with("peer-2 broken by a lasso"));
		let violation = err.into_violation().unwrap();
		assert_eq!(violation.rule, "peer-2");
		validate(&init, Prop::Eventually(1 << 2), &violation);
	}
}

#[test]
fn threads_share_a_property_whatever_its_machine() {
	fn shared(_: &impl Sync) {}
	// An `Rc` is not, so only the predicates can make these `Sync`.
	shared(&Property::settles("States", |n: &Rc<u8>| **n == 0));
	shared(&Property::steps_settle("Steps", |a: &Rc<u8>, b| a == b));
	shared(&Property::<Rc<u8>, klaw::Graph>::recoverable("Graph", |n| **n == 0));
}
