//! Searches by a quotient key against what the properties mark, and on several threads against one.

use super::common::quotient::{Copies, NAMES, edges, keys, mixed, named, promises, spread as over};
use super::common::{Prop, Walk, distances, oracle, random, walk};
use crate::tests::{SHARDS, shards, spread};
use crate::{Error, Graph, Property, Report, Stats, Trace, checker};

/// Random graphs whose nodes have copies stepping to any copies of the same nodes, then often
/// one change: the audit accepts exactly the keys whose states behave alike, and with those the
/// quotient's verdict is what brute force finds in the whole graph. Its stem may be shorter, as
/// it reaches the key of a fair cycle, which the behavior may enter by another state.
#[test]
fn audits_accept_exactly_the_sound_quotients() {
	let mut next = random(0x9b05_688c_2b3e_6c1f);
	let (mut rejected, mut broken, mut shorter) = (0, 0, 0);
	let cases = 6_000;
	for _ in 0..cases {
		let nodes = 1 + next(3) as u8;
		let copies: Vec<u8> = (0..nodes).map(|_| 1 + next(2) as u8).collect();
		let key = keys(&copies);
		let total: u8 = copies.iter().sum();
		let of = |u: u8| (0..total).filter(move |&s| key[s as usize] == u);
		let mut steps = Vec::new();
		let mut bad = 0;
		for (u, v, _, class, fails) in edges(&mut next, nodes, 1) {
			for from in of(u) {
				// A step within a key leads to another copy, unless there is none.
				let mut to: Vec<u8> = of(v).filter(|&to| to != from).collect();
				if to.is_empty() {
					to.push(from);
				}
				let to = to[next(to.len() as u64) as usize];
				steps.push((from, to, class));
				bad |= u64::from(fails) << (from * 8 + to);
			}
		}
		let mut prop = match Prop::random(&mut next, nodes) {
			Prop::Eventually(p) => Prop::Eventually(over(p, total, &key)),
			Prop::Settles(p) => Prop::Settles(over(p, total, &key)),
			Prop::LeadsTo(p, q) => Prop::LeadsTo(over(p, total, &key), over(q, total, &key)),
			Prop::StepsSettle(_) => Prop::StepsSettle(bad),
		};
		let node = |next: &mut dyn FnMut(u64) -> u64| next(u64::from(total)) as u8;
		if !steps.is_empty() {
			let step = next(steps.len() as u64) as usize;
			match next(8) {
				0 => steps[step].1 = node(&mut next),
				1 => steps[step].2 = promises(&mut next),
				2 => drop(steps.remove(step)),
				3 => {
					let flip = 1 << node(&mut next);
					prop = match prop {
						Prop::Eventually(p) => Prop::Eventually(p ^ flip),
						Prop::Settles(p) => Prop::Settles(p ^ flip),
						Prop::LeadsTo(p, q) => Prop::LeadsTo(p, q ^ flip),
						Prop::StepsSettle(bad) => Prop::StepsSettle(bad ^ 1 << (steps[step].0 * 8 + steps[step].1)),
					};
				}
				_ => {}
			}
		}
		let copied = Copies {
			init: walk(total, &steps),
			key,
			prop,
		};

		let behavior = |s: u8| {
			let out = || steps.iter().filter(move |step| step.0 == s);
			let shapes: std::collections::HashSet<_> = out().filter_map(|step| copied.shape(step)).collect();
			let marks = prop.property().mark(&Walk {
				at: s,
				..copied.init.clone()
			});
			(shapes, marks, out().next().is_none())
		};
		let reached = distances(&copied.init.spec, 0, u64::MAX);
		let reached: Vec<u8> = (0..total).filter(|&s| reached[s as usize].is_some()).collect();
		let sound = reached.iter().all(|&a| {
			reached
				.iter()
				.all(|&b| copied.key(a) != copied.key(b) || behavior(a) == behavior(b))
		});

		let context = || format!("{prop:?} on {steps:?} by {key:?}");
		// Enumerate just the representatives independently, in event order. For
		// every edge out of one, compare its target with the first of that key.
		let mut reps = vec![0];
		let mut agrees = true;
		let mut i = 0;
		while i < reps.len() {
			let from = reps[i];
			for &(_, to, _) in steps.iter().filter(|step| step.0 == from) {
				match reps.iter().find(|&&s| copied.key(s) == copied.key(to)) {
					Some(&rep) => agrees &= behavior(rep) == behavior(to),
					None => reps.push(to),
				}
			}
			i += 1;
		}
		let merges = std::panic::AssertUnwindSafe(|| drop(copied.live(copied.checker().audit_merges())));
		let result = std::panic::catch_unwind(merges);
		assert_eq!(result.is_ok(), agrees, "{}", context());
		if let Err(panic) = result {
			let message = panic.downcast_ref::<String>().expect("a message");
			assert!(message.starts_with("quotient key"), "{message}: {}", context());
			// Below, every unsound key must also fail a full audit.
			assert!(!sound, "{}", context());
		}
		if !sound {
			let audited = std::panic::AssertUnwindSafe(|| drop(copied.live(copied.checker().audit())));
			let panic = std::panic::catch_unwind(audited).expect_err(&context());
			let message = panic.downcast_ref::<String>().expect("a message");
			assert!(message.starts_with("quotient key"), "{message}: {}", context());
			rejected += 1;
			continue;
		}
		let got = copied.run().map(|(stem, _)| stem);
		let expected = oracle(&copied.init.spec, prop);
		assert_eq!(got.is_some(), expected.is_some(), "{}", context());
		assert!(got <= expected, "{got:?} past {expected:?}: {}", context());
		broken += usize::from(got.is_some());
		shorter += usize::from(got < expected);
	}
	assert!(rejected >= cases / 20, "{rejected} of {cases} rejected");
	assert!(
		(cases / 5..cases * 3 / 4).contains(&broken),
		"{broken} of {cases} broken"
	);
	assert!(shorter < broken, "{shorter} of {broken} shorter");
}

/// Replay each path, comparing shortest lengths and the counts every quotient fixes.
fn ended(result: Result<Report<Trace<Walk>>, Error<Trace<Walk>>>) -> String {
	match result {
		Ok(report) => {
			let witnesses = report
				.witnesses()
				.iter()
				.map(|witness| witness.path.replay().steps().len());
			let Stats {
				distinct, depth, quiet, ..
			} = report.stats;
			format!("pass {distinct} {depth} {quiet} {:?}", witnesses.collect::<Vec<_>>())
		}
		Err(Error::Violation(violation)) => {
			violation.replay().finish();
			format!(
				"broken {} {} {}",
				violation.rule,
				violation.is_lasso(),
				violation.trace().events.len()
			)
		}
		Err(Error::Uncovered(uncovered)) => format!("uncovered {uncovered:?} {:?}", uncovered.reached),
		Err(Error::Exceeded(exceeded)) => panic!("unbounded, yet {exceeded:?}"),
		Err(Error::Vacuous(_)) => unreachable!("generated properties allow vacuity"),
	}
}

/// `live` by a quotient key, and `properties` by one and by the states alone, end on 1 to 4
/// threads as on one, which [`mixed_properties_match_the_whole_graph`] checks against brute force:
/// by the same verdict, shortest traces and stems, witness lengths, and counts.
fn threads_end_as_one_does(shard: usize) {
	let mut next = random(0x428a_2f98_d728_ae22);
	let mut seen = std::collections::BTreeMap::<_, usize>::new();
	for round in 0..if cfg!(miri) { 2 } else { 600 } {
		let (lifted, mixed) = mixed(&mut next);
		let at = next(4) as u8;
		if round % SHARDS != shard {
			continue;
		}
		let live = named(&lifted, &mixed);
		let graph: Vec<Property<'_, Walk, Graph>> = (mixed.iter().zip(NAMES))
			.filter_map(|(kind, name)| kind.graph(name, lifted.init.spec.nodes))
			.collect();
		let key = lifted.key;
		let within = move |a: &Walk, _: &usize, b: &Walk| a.at != b.at && key[a.at as usize] == key[b.at as usize];
		let at = move |w: &Walk| key[w.at as usize] == at;
		macro_rules! same {
			($way:literal, $one:expr, $run:ident, $properties:expr) => {
				for fingerprint in [false, true] {
					let one = || {
						let mut one = $one;
						one.fingerprint = fingerprint;
						one
					};
					let expected = [
						ended(
							one()
								.with_properties($properties[0].clone(), $properties.iter().skip(1).cloned())
								.$run(),
						),
						ended(
							one()
								.cover("at", at)
								.with_properties($properties[0].clone(), $properties.iter().skip(1).cloned())
								.$run(),
						),
						ended(
							one()
								.cover_step("within", within)
								.with_properties($properties[0].clone(), $properties.iter().skip(1).cloned())
								.$run(),
						),
					];
					for threads in 1..=4 {
						let many = || spread(one(), threads);
						let got = [
							ended(
								many()
									.with_properties($properties[0].clone(), $properties.iter().skip(1).cloned())
									.$run(),
							),
							ended(
								many()
									.cover("at", at)
									.with_properties($properties[0].clone(), $properties.iter().skip(1).cloned())
									.$run(),
							),
							ended(
								many()
									.cover_step("within", within)
									.with_properties($properties[0].clone(), $properties.iter().skip(1).cloned())
									.$run(),
							),
						];
						let steps = &lifted.init.spec.steps;
						assert_eq!(got, expected, "{} on {threads}: {mixed:?} on {steps:?}", $way);
					}
					for end in expected {
						let kind = end.split(' ').next().expect("a kind").to_owned();
						*seen.entry(($way, kind)).or_default() += 1;
					}
				}
			};
		}
		same!("quotient live", lifted.checker().assume_sound(), live, &live);
		same!(
			"quotient properties",
			lifted.checker().assume_sound(),
			properties,
			&graph
		);
		same!("properties", checker(lifted.init.clone()), properties, &graph);
	}
	assert!(
		cfg!(miri) || seen.len() == 9 && seen.values().all(|&n| n >= 100 / SHARDS - 1),
		"{seen:?}"
	);
}

shards!(threads_end_as_one_does);
