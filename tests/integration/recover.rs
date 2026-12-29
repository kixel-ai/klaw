//! Recoverability against all-pairs shortest paths, on machines with and without fairness.

use crate::liveness_common as common;
use crate::support;

use common::recover::{Reach, agrees, all_pairs, nearest, reach, steps};
use common::{N, Prop, Walk, WalkStep, has, oracle, random, validate, walk};
use klaw::{Error, Machine, Property, Step, checker};
use support::violation;

/// Every graph of up to three nodes, stutters included, with every `from`, target and bound.
#[test]
fn matches_all_pairs_on_every_small_graph() {
	let (mut broken, mut cases) = (0, 0);
	for nodes in 1..=3u8 {
		for edges in 0..1u64 << (nodes * nodes) {
			let steps: Vec<WalkStep> = (0..nodes * nodes)
				.filter(|&e| has(edges, e))
				.map(|e| (e / nodes, e % nodes, N.into()))
				.collect();
			let init = walk(nodes, &steps);
			let paths = all_pairs(&init.spec);
			for masks in 0..1u64 << (2 * nodes) {
				for steps in [None, Some(0), Some(1), Some(2), Some(3), Some(4)] {
					let reach = Reach {
						from: masks >> nodes,
						target: masks & ((1 << nodes) - 1),
						steps,
					};
					let result = checker(init.clone())
						.property(reach.property("reach", nodes).clone())
						.properties();
					broken += usize::from(agrees(&init, &paths, reach.wedged(&paths), result).is_some());
					cases += 1;
				}
			}
		}
	}
	assert!((cases / 4..cases * 3 / 4).contains(&broken), "{broken} of {cases}");
}

/// Larger graphs, each way to match states, audited or not, with and without fairness.
#[test]
fn every_mode_matches_all_pairs() {
	let mut next = random(0x1f83_d9ab_fb41_bd6b);
	let mut deep = 0;
	for _ in 0..4_000 {
		let nodes = 4 + next(5) as u8;
		let init = walk(nodes, &steps(&mut next, nodes, 20));
		let paths = all_pairs(&init.spec);
		let reach = reach(&mut next, nodes);
		let wedged = reach.wedged(&paths);
		for (plain, live) in common::every_mode(
			&init,
			reach.property("reach", nodes),
			reach.property("reach", nodes).into(),
		) {
			let found = agrees(&init, &paths, wedged, plain);
			agrees(&init, &paths, wedged, live);
			deep += usize::from(found.is_some_and(|depth| depth >= 2));
		}
	}
	assert!(deep >= 500, "{deep} deep");
}

/// Both kinds of property in one `live` search: the first broken in order is reported.
#[test]
fn mixes_with_fair_properties() {
	const NAMES: [&str; 4] = ["0", "1", "2", "3"];
	let mut next = random(0x5be0_cd19_137e_2179);
	let mut first = [0; 3];
	for _ in 0..4_000 {
		let nodes = 2 + next(4) as u8;
		let init = walk(nodes, &steps(&mut next, nodes, 14));
		let paths = all_pairs(&init.spec);
		let mixed: Vec<Result<Prop, Reach>> = (0..4)
			.map(|_| match next(4) {
				0 => Ok(Prop::random(&mut next, nodes)),
				1 => Ok(Prop::Settles(u64::MAX)),
				_ => Err(reach(&mut next, nodes)),
			})
			.collect();
		let properties: Vec<Property<'_, Walk, klaw::Liveness>> = mixed
			.iter()
			.zip(NAMES)
			.map(|(kind, name)| match kind {
				Ok(prop) => prop.named(name),
				// As a helper shared with `properties` converts it.
				Err(reach) => reach.property(name, nodes).into(),
			})
			.collect();
		let result = checker(init.clone())
			.with_properties(properties[0].clone(), properties.iter().skip(1).cloned())
			.live();
		let expected = mixed.iter().position(|kind| match kind {
			Ok(prop) => oracle(&init.spec, *prop).is_some(),
			Err(reach) => nearest(&paths, reach.wedged(&paths)).is_some(),
		});
		let Some(i) = expected else {
			assert!(result.is_ok(), "{mixed:?} on {:?}", init.spec.steps);
			first[0] += 1;
			continue;
		};
		assert_eq!(result.as_ref().err().and_then(Error::rule), Some(NAMES[i]));
		match mixed[i] {
			Ok(prop) => {
				first[1] += 1;
				validate(&init, prop, &violation(result));
			}
			Err(reach) => {
				first[2] += 1;
				agrees(&init, &paths, reach.wedged(&paths), result);
			}
		}
	}
	assert!(first.iter().all(|&n| n >= 200), "{first:?}");
}

/// Two copies of each node of a random graph, stepping alike, matched as one: the quotient's
/// verdict and trace length are the whole graph's.
#[test]
fn a_quotient_matches_the_whole_graph() {
	let mut next = random(0xcbbb_9d5d_c105_9ed8);
	let (mut broken, mut inner) = (0, 0);
	for _ in 0..3_000 {
		let nodes = 2 + next(3) as u8;
		let mut lifted = Vec::new();
		for (u, v, class) in steps(&mut next, nodes, 9) {
			let shift = next(2) as u8;
			inner += usize::from(u == v && shift == 1);
			lifted.extend((0..2).map(|i| (2 * u + i, 2 * v + (i + shift) % 2, class)));
		}
		let small = reach(&mut next, nodes);
		let spread = |set| {
			(0..2 * nodes)
				.filter(|s| has(set, s / 2))
				.fold(0, |all, s| all | 1 << s)
		};
		let reach = Reach {
			from: spread(small.from),
			target: spread(small.target),
			..small
		};
		let init = walk(2 * nodes, &lifted);
		let paths = all_pairs(&init.spec);
		for fingerprint in [false, true] {
			let checker = checker(init.clone()).quotient(|w: &Walk| w.at / 2).audit();
			let checker = if fingerprint { checker.fingerprint() } else { checker };
			let result = checker
				.property(reach.property("reach", 2 * nodes).clone())
				.properties();
			broken += usize::from(agrees(&init, &paths, reach.wedged(&paths), result).is_some());
		}
	}
	assert!(broken > 500, "{broken} broken");
	assert!(inner > 500, "{inner} within a key");
}

/// Counts to 5 with no fairness to ask, breaking the invariant past `cap`.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Count {
	n: u8,
	cap: u8,
}

impl Machine for Count {
	type Event = ();

	fn events(&self, out: &mut Vec<()>) {
		out.push(());
	}

	fn step(&self, _: &(), cx: Step<'_, Self>) -> klaw::Transition {
		if self.n == 5 {
			return cx.refuse();
		}
		cx.update(|next| next.n += 1)
	}

	fn invariant(&self) -> Result<(), &'static str> {
		if self.n > self.cap { Err("cap") } else { Ok(()) }
	}

	fn quiet(&self) -> Result<(), &'static str> {
		Ok(())
	}
}

#[test]
fn rules_bounds_and_coverage_come_as_in_live() {
	let count = |cap| checker(Count { n: 0, cap });
	let ends = || [Property::recoverable("Ends", |c: &Count| c.n == 5)];
	let never = || [Property::recoverable("Never", |_: &Count| false)];

	let report = count(5)
		.cover("three", |c| c.n == 3)
		.with_properties(ends()[0].clone(), ends().iter().skip(1).cloned())
		.properties()
		.unwrap();
	assert_eq!((report.stats.distinct, report.stats.quiet), (6, 1));
	assert_eq!(report.witness("three").unwrap().events.len(), 3);
	// Whether a state is wedged is unknown while states are left out.
	for bounded in [count(5).max_states(3), count(5).max_depth(2)] {
		assert!(matches!(
			bounded
				.with_properties(never()[0].clone(), never().iter().skip(1).cloned())
				.properties(),
			Err(Error::Exceeded(_))
		));
	}
	assert_eq!(
		count(2)
			.with_properties(never()[0].clone(), never().iter().skip(1).cloned())
			.properties()
			.unwrap_err()
			.rule(),
		Some("cap")
	);
	let missing = || count(5).cover("six", |c| c.n == 6);
	assert_eq!(
		missing()
			.with_properties(never()[0].clone(), never().iter().skip(1).cloned())
			.properties()
			.unwrap_err()
			.rule(),
		Some("Never")
	);
	assert!(matches!(
		missing()
			.with_properties(ends()[0].clone(), ends().iter().skip(1).cloned())
			.properties(),
		Err(Error::Uncovered(_))
	));

	let early = [Property::recoverable("Early", |c: &Count| c.n <= 2)];
	let violation = violation(
		count(5)
			.with_properties(early[0].clone(), early.iter().skip(1).cloned())
			.properties(),
	);
	assert!(violation.to_string().starts_with("Early broken after 3 steps:\n"));
	assert_eq!(violation.replay().finish().n, 3);
}
