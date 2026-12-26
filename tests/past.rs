//! Rules about the past against a search of the machine beside an explicit monitor of it.

#[path = "common/liveness/mod.rs"]
mod common;
#[path = "common/shards.rs"]
mod sharding;
#[path = "common/support.rs"]
mod support;

use common::past::{Rule, agrees};
use common::recover::steps;
use common::{N, Prop, Walk, WalkStep, has, oracle, random, validate, walk};
use klaw::{Checker, Error, Graph, Property, checker};
use sharding::{SHARDS, shards};
use support::violation;

/// Every graph of up to three nodes, stutters included, with every rule.
fn matches_a_monitor_on_every_small_graph(shard: usize) {
	let (mut broken, mut cases) = (0, 0);
	for nodes in 1..=3u8 {
		let all = 1u64 << nodes;
		let rules: Vec<Rule> = (0..all * all)
			.flat_map(|sets| {
				let (p, q) = (sets / all, sets % all);
				let since = (0..all).map(move |r| Rule::Since(p, q, r));
				[Rule::Once(p, q), Rule::Historically(p, q)].into_iter().chain(since)
			})
			.collect();
		for edges in 0..1u64 << (nodes * nodes) {
			// An even share of the 512 graphs of three nodes, with every smaller graph in the first.
			if edges as usize / (512 / SHARDS) != shard {
				continue;
			}
			let steps: Vec<WalkStep> = (0..nodes * nodes)
				.filter(|&e| has(edges, e))
				.map(|e| (e / nodes, e % nodes, N.into()))
				.collect();
			let init = walk(nodes, &steps);
			for &rule in &rules {
				let result = checker(init.clone()).properties(&[rule.property("rule")]);
				broken += usize::from(agrees(&init, rule, result).is_some());
				cases += 1;
			}
		}
	}
	assert!((cases / 4..cases * 3 / 4).contains(&broken), "{broken} of {cases}");
}

shards!(matches_a_monitor_on_every_small_graph);

/// Larger graphs, each way to match states, audited or not, with and without fairness.
#[test]
fn every_mode_matches_a_monitor() {
	let mut next = random(0x3c6e_f372_fe94_f82b);
	// Broken deep, and by a path that passes a node twice.
	let (mut deep, mut twice) = (0, 0);
	for _ in 0..6_000 {
		let nodes = 4 + next(5) as u8;
		let init = walk(nodes, &steps(&mut next, nodes, 20));
		let rule = Rule::random(&mut next, nodes);
		for run in [
			|c: Checker<'static, Walk>| c,
			|c: Checker<'static, Walk>| c.fingerprint(),
			|c: Checker<'static, Walk>| c.audit(),
			|c: Checker<'static, Walk>| c.fingerprint().audit(),
		] {
			let plain = run(checker(init.clone())).properties(&[rule.property("rule")]);
			if let Err(Error::Violation(violation)) = &plain {
				let mut path: Vec<u8> = violation.replay().steps().iter().map(|step| step.state.at).collect();
				path.push(0);
				path.sort_unstable();
				twice += usize::from(path.windows(2).any(|pair| pair[0] == pair[1]));
			}
			let found = agrees(&init, rule, plain);
			let live = run(checker(init.clone())).live(&[rule.property("rule")]);
			agrees(&init, rule, live);
			deep += usize::from(found.is_some_and(|depth| depth >= 3));
		}
	}
	assert!(deep >= 500, "{deep} deep");
	assert!(twice >= 100, "{twice} twice");
}

/// Both kinds of property in one `live` search: the first broken in order is reported.
#[test]
fn mixes_with_fair_properties() {
	const NAMES: [&str; 3] = ["0", "1", "2"];
	let mut next = random(0xa54f_f53a_5f1d_36f1);
	let mut first = [0; 3];
	for _ in 0..4_000 {
		let nodes = 2 + next(4) as u8;
		let init = walk(nodes, &steps(&mut next, nodes, 14));
		let mixed: Vec<Result<Prop, Rule>> = (0..3)
			.map(|_| match next(4) {
				0 => Ok(Prop::random(&mut next, nodes)),
				1 => Ok(Prop::Settles(u64::MAX)),
				_ => Err(Rule::random(&mut next, nodes)),
			})
			.collect();
		let properties: Vec<Property<'_, Walk>> = mixed
			.iter()
			.zip(NAMES)
			.map(|(kind, name)| match kind {
				Ok(prop) => prop.named(name),
				Err(rule) => rule.property::<Graph>(name).into(),
			})
			.collect();
		let result = checker(init.clone()).live(&properties);
		let expected = mixed.iter().position(|kind| match kind {
			Ok(prop) => oracle(&init.spec, *prop).is_some(),
			Err(rule) => rule.shortest(&init.spec).is_some(),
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
			Err(rule) => {
				first[2] += 1;
				agrees(&init, rule, result);
			}
		}
	}
	assert!(first.iter().all(|&n| n >= 200), "{first:?}");
}

/// Two copies of each node of a random graph, stepping alike, matched as one: the quotient's
/// verdict and trace length are the whole graph's.
#[test]
fn a_quotient_matches_the_whole_graph() {
	let mut next = random(0x510e_527f_ade6_82d1);
	let (mut broken, mut inner) = (0, 0);
	for _ in 0..3_000 {
		let nodes = 2 + next(3) as u8;
		let mut lifted = Vec::new();
		for (u, v, class) in steps(&mut next, nodes, 9) {
			let shift = next(2) as u8;
			inner += usize::from(u == v && shift == 1);
			lifted.extend((0..2).map(|i| (2 * u + i, 2 * v + (i + shift) % 2, class)));
		}
		let rule = Rule::random(&mut next, nodes).map(|set| {
			(0..2 * nodes)
				.filter(|s| has(set, s / 2))
				.fold(0, |all, s| all | 1 << s)
		});
		let init = walk(2 * nodes, &lifted);
		for fingerprint in [false, true] {
			let checker = checker(init.clone()).quotient(|w: &Walk| w.at / 2).audit();
			let checker = if fingerprint { checker.fingerprint() } else { checker };
			let result = checker.properties(&[rule.property("rule")]);
			broken += usize::from(agrees(&init, rule, result).is_some());
		}
	}
	assert!(broken > 500, "{broken} broken");
	assert!(inner > 500, "{inner} within a key");
}

/// What each rule says of 0 -> 1 -> 2 -> 3, in the cases its definition turns on.
#[test]
fn rules_read_as_defined() {
	let line = walk(4, &[(0, 1, N), (1, 2, N), (2, 3, N)]);
	for (rule, expected) in [
		// The state itself counts, the initial one too.
		(Rule::Once(0b0001, 0b0001), None),
		(Rule::Once(0b0001, 0b1000), Some(0)),
		(Rule::Once(0b1100, 0b0100), None),
		(Rule::Historically(0b0100, 0b0011), Some(2)),
		(Rule::Historically(0b0100, 0b0111), None),
		// `kept` need not hold where `since_when` does.
		(Rule::Since(0b0010, 0b0000, 0b0010), None),
		(Rule::Since(0b0100, 0b0000, 0b0010), Some(2)),
		(Rule::Since(0b1000, 0b1101, 0b0001), Some(3)),
		// It holds again after `kept` fails.
		(Rule::Since(0b1000, 0b1001, 0b0101), None),
		// It never held, though `kept` always did.
		(Rule::Since(0b0001, 0b1111, 0b0000), Some(0)),
	] {
		let result = checker(line.clone())
			.cover("end", |w| w.at == 3)
			.properties(&[rule.property("rule")]);
		assert_eq!(agrees(&line, rule, result), expected, "{rule:?}");
	}
	let kept = || [Rule::Once(0b1000, 0b0001).property("kept")];
	let missing = checker(line.clone()).cover("nowhere", |w| w.at == 4);
	assert!(matches!(missing.properties(&kept()), Err(Error::Uncovered(_))));
	let bounded = checker(line).max_depth(1);
	assert!(matches!(bounded.properties(&kept()), Err(Error::Exceeded(_))));
}
