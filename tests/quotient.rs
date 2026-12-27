//! Searches matching by a quotient key against the unreduced graph's brute force.

use std::num::NonZeroUsize;

#[path = "common/liveness/mod.rs"]
mod common;
#[path = "common/support.rs"]
mod support;

use common::quotient::{Copies, Mixed, NAMES, edges, lift, mixed, named};
use common::{N, Promise, Prop, S, W, deadline, oracle, past, random, recover, walk};
use klaw::Error;
use support::violation;

#[test]
fn a_fair_step_within_a_key_is_no_stutter() {
	// 0 and 1 share a key, stepping to each other and each on to 2.
	let pair = |inner, outer, prop| Copies {
		init: walk(3, &[(0, 1, inner), (1, 0, inner), (0, 2, outer), (1, 2, outer)]),
		key: [0, 0, 1, 0, 0, 0, 0, 0],
		prop,
	};
	let at_two = Prop::Eventually(0b100);
	// Flapping takes the class forever, so the step out is never owed.
	assert_eq!(pair(W, W, at_two).run(), Some((0, true)));
	assert_eq!(pair(S, S, at_two).run(), Some((0, true)));
	// Owed a class of its own, it is.
	assert_eq!(pair(W, Promise::Weak(1), at_two).run(), None);
	assert_eq!(pair(N, W, at_two).run(), None);

	// Every step between 0 and 1 breaks the predicate, though none leaves the key.
	let flap = Prop::StepsSettle(1 << 1 | 1 << 8);
	assert_eq!(pair(W, W, flap).run(), Some((0, true)));
	assert_eq!(pair(N, W, flap).run(), None);
	assert_eq!(pair(N, N, flap).run(), Some((0, true)));
}

#[test]
fn quotient_parallel_lasso_fairness_is_reproducible() {
	let copies = Copies {
		init: walk(3, &[(0, 1, W), (1, 0, W), (0, 2, W), (1, 2, W)]),
		key: [0, 0, 1, 0, 0, 0, 0, 0],
		prop: Prop::Eventually(0b100),
	};
	let one = violation(copies.live(copies.checker()));
	let parallel = violation(
		copies
			.checker()
			.threads(NonZeroUsize::new(2).unwrap())
			.live(&[copies.prop.property()]),
	);
	assert_eq!(one.lasso_fairness(), parallel.lasso_fairness());
	assert_eq!(one.to_string(), parallel.to_string());
}

#[test]
fn replays_the_step_that_breaks_the_predicate() {
	// Both of a state's steps within its key are unpromised, and only the second breaks it.
	let ring = Copies {
		init: walk(3, &[(0, 1, N), (0, 2, N), (1, 2, N), (1, 0, N), (2, 0, N), (2, 1, N)]),
		key: [0; 8],
		prop: Prop::StepsSettle(1 << 2 | 1 << 8 | 1 << (2 * 8 + 1)),
	};
	assert_eq!(ring.run(), Some((0, true)));
}

/// Random graphs whose nodes have interchangeable copies: the quotient's verdict and stem are
/// those brute force finds in the whole graph.
#[test]
fn matches_brute_force_on_random_lifts() {
	let mut next = random(0x510e_527f_ade6_82d1);
	let (mut broken, mut inner) = (0, 0);
	let cases = 6_000;
	for _ in 0..cases {
		let (nodes, copies) = [(1, 2), (1, 3), (1, 6), (2, 2), (2, 3), (3, 2)][next(6) as usize];
		let edges = edges(&mut next, nodes, copies);
		let prop = Prop::random(&mut next, nodes);
		let lifted = lift(nodes, copies, &edges, prop);
		let got = lifted.run();
		let expected = oracle(&lifted.init.spec, lifted.prop);
		assert_eq!(got.map(|(stem, _)| stem), expected, "{prop:?} on {edges:?}");
		broken += usize::from(got.is_some());
		inner += usize::from(got.is_some_and(|(_, within)| within));
	}
	assert!(
		(cases / 4..cases * 3 / 4).contains(&broken),
		"{broken} of {cases} broken"
	);
	assert!(inner >= cases / 20, "{inner} of {cases} cycle within a key");
}

/// A fair, a past, a deadline and a recoverability property in one search of a random lift, in
/// any order: the first the whole graph breaks is reported, by a counterexample as short as the
/// whole graph's, which replays there.
#[test]
fn mixed_properties_match_the_whole_graph() {
	let mut next = random(0x1f83_d9ab_fb41_bd6b);
	// How often each kind is the first broken, then how often none is.
	let mut first = [0; 5];
	// How often a property after the first is the first broken.
	let mut later = 0;
	for _ in 0..4_000 {
		let (lifted, mixed) = mixed(&mut next);
		let init = &lifted.init;
		let paths = recover::all_pairs(&init.spec);
		let properties = named(&lifted, &mixed);
		let fair = oracle(&init.spec, lifted.prop);
		let expected = mixed.iter().position(|kind| match kind {
			Mixed::Fair => fair.is_some(),
			Mixed::Past(rule) => rule.shortest(&init.spec).is_some(),
			Mixed::Deadline(deadline) => deadline.counted(&init.spec).is_some(),
			Mixed::Recover(reach) => recover::nearest(&paths, reach.wedged(&paths)).is_some(),
		});
		later += usize::from(expected.is_some_and(|i| i > 0));
		first[expected.map_or(4, |i| match mixed[i] {
			Mixed::Fair => 0,
			Mixed::Past(_) => 1,
			Mixed::Deadline(_) => 2,
			Mixed::Recover(_) => 3,
		})] += 1;

		for checker in [
			lifted.checker(),
			lifted.checker().fingerprint(),
			lifted.checker().audit(),
			lifted.checker().fingerprint().audit(),
		] {
			let result = checker.live(&properties);
			let rule = result.as_ref().err().and_then(Error::rule);
			assert_eq!(rule, expected.map(|i| NAMES[i]), "{mixed:?} on {:?}", init.spec.steps);
			let Some(i) = expected else {
				assert!(result.is_ok(), "{mixed:?} on {:?}", init.spec.steps);
				continue;
			};
			match mixed[i] {
				Mixed::Fair => {
					let violation = violation(result);
					assert_eq!(Some(violation.trace().events.len()), fair);
					lifted.validate(violation);
				}
				Mixed::Past(rule) => drop(past::agrees(init, rule, result)),
				Mixed::Deadline(deadline) => {
					deadline::agrees(init, deadline, deadline.counted(&init.spec), result);
				}
				Mixed::Recover(reach) => drop(recover::agrees(init, &paths, reach.wedged(&paths), result)),
			}
		}
	}
	assert!(first.iter().all(|&n| n >= 200), "{first:?}");
	assert!(later >= 1_000, "{later}");
}

#[test]
fn coverage_and_bounds_count_keys() {
	let ring = lift(
		3,
		2,
		&[
			(0, 1, 0, W.into(), false),
			(1, 2, 1, W.into(), false),
			(2, 0, 1, W.into(), false),
		],
		Prop::Eventually(4),
	);
	let live = |states| {
		ring.checker()
			.max_states(states)
			.cover("two", |w| w.at >= 4)
			.live(&[ring.prop.property()])
	};
	let report = live(3).unwrap();
	assert_eq!(report.stats.distinct, 3);
	assert_eq!(report.witness("two").unwrap().events.len(), 2);
	assert!(matches!(live(2), Err(Error::Exceeded(_))));
}
