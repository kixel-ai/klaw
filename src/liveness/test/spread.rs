//! Levels of a few states spread over several threads, on graphs small enough to answer by brute
//! force or, for the TLC suite's, that TLC answers on one thread.

use super::common::nine::{NAMES, nine};
use super::common::quotient::{Copies, edges, lift, spread as over};
use super::common::recover;
use super::*;
use crate::tests::{SHARDS, Workers, shards, spread};
use crate::{Counterexample, Report};

#[path = "../../../tests/common/tlc.rs"]
mod tlc;
use tlc::{At, CASES, Lift, PROPERTIES};

/// A canonical key over copies a rotation maps to each other: on one thread and on 2 to 4, each of
/// the nine graph properties alone, then all together, break by a path as short as over every state.
fn canonical_properties_match_brute_force_on_threads(shard: usize) {
	let mut next = random(0xbb67_ae85_84ca_a73b);
	let workers = Workers::default();
	// How often each kind broke and held, how often a key merged states, and the searches that ran
	// on more than one thread.
	let mut broke = [[0; 2]; 9];
	let (mut merged, mut crowded) = (0, 0);
	for round in 0..if cfg!(miri) { 2 } else { 600 } {
		let (nodes, copies) = [(2, 2), (2, 3), (3, 2), (4, 2), (2, 4)][next(5) as usize];
		let edges = [edges(&mut next, nodes, copies), edges(&mut next, nodes, copies)].concat();
		let Copies { init, key, .. } = lift(nodes, copies, &edges, Prop::Settles(u64::MAX));
		let total = nodes * copies;
		let kinds = nine(&mut next, nodes, |set| over(set, total, &key));
		if round % SHARDS != shard {
			continue;
		}
		let paths = recover::all_pairs(&init.spec);
		let reached = (0..total).filter(|&s| paths[0][s as usize].is_some());
		let (reached, mut keys): (Vec<_>, Vec<_>) = reached.map(|s| (s, key[s as usize])).unzip();
		keys.sort_unstable();
		keys.dedup();
		merged += usize::from(keys.len() < reached.len());
		let by = |walk: &Walk| {
			workers.note();
			key[walk.at as usize]
		};
		let one = |fingerprint| {
			let mut one = checker(init.clone()).canonical(by).assume_sound();
			one.fingerprint = fingerprint;
			one
		};
		let shortest = kinds.map(|kind| kind.shortest(&init, &paths));
		let first = shortest.iter().position(Option::is_some);
		// The first state, then those it steps to.
		let early = 1 + common::moves(&init.spec).filter(|step| step.0 == 0).count();
		for threads in 1..=4 {
			let fingerprint = (round + threads) % 2 == 0;
			for (kind, shortest) in kinds.into_iter().zip(shortest) {
				let property = kind.property("alone", total);
				match threads {
					1 => workers.begin_alone(),
					_ => workers.begin(early),
				}
				let result = match threads {
					1 => one(fingerprint).property(property).properties(),
					_ => spread(one(fingerprint), threads).property(property).properties(),
				};
				crowded += usize::from(workers.met());
				if let Ok(report) = &result {
					assert_eq!(report.stats.distinct, keys.len(), "{kind:?} on {:?}", init.spec.steps);
				}
				kind.agrees(&init, &paths, result);
				if threads == 1 {
					broke[kind.index(total)][usize::from(shortest.is_some())] += 1;
				}
			}
			let all = kinds
				.into_iter()
				.zip(NAMES)
				.map(|(kind, name)| kind.property(name, total));
			workers.begin(early);
			let result = spread(one(fingerprint), threads).with_properties(all).properties();
			let context = || format!("{kinds:?} on {:?}, {threads} threads", init.spec.steps);
			match first {
				None => assert!(result.is_ok(), "{}", context()),
				Some(i) => {
					let found = violation(result);
					assert!(matches!(found.path, Counterexample::Trace(_)), "{}", context());
					let length = found.trace().events.len();
					assert_eq!(
						(found.rule.as_ref(), Some(length)),
						(NAMES[i], shortest[i]),
						"{}",
						context()
					);
				}
			}
		}
	}
	if cfg!(miri) {
		return;
	}
	assert!(broke.iter().flatten().all(|&n| n >= 40 / SHARDS), "{broke:?}");
	assert!(merged >= 200 / SHARDS, "{merged} merged");
	assert!(crowded >= 20 / SHARDS, "{crowded} on several threads");
}

shards!(canonical_properties_match_brute_force_on_threads);

type Ended<'g> = Result<Report<Trace<At<'g>>>, Error<Trace<At<'g>>>>;

/// What a search must end with however many threads it runs on. Rules broken equally soon may tie.
fn ended<'g>(result: Ended<'g>, validate: impl Fn(&crate::Violation<Trace<At<'g>>>)) -> String {
	match result {
		Ok(report) => {
			let Stats {
				distinct, depth, quiet, ..
			} = report.stats;
			format!("pass {distinct} {depth} {quiet}")
		}
		Err(Error::Violation(violation)) => {
			validate(&violation);
			let rule = match &violation.path {
				Counterexample::Lasso { .. } => violation.rule.as_ref(),
				Counterexample::Trace(_) => "a rule",
			};
			format!("{rule} {}", violation.trace().events.len())
		}
		Err(error) => panic!("no verdict: {error}"),
	}
}

/// The graphs of `tests/tlc_oracle.rs`, which checks that TLC gives the one-thread verdict of each:
/// on 2 to 4 threads `live` by state, by fingerprint and by a key that steps may stay within, and
/// `check`, end the same, by counterexamples that hold.
fn tlc_graphs_end_as_on_one_thread(shard: usize) {
	let workers = Workers::default();
	let mut seen = std::collections::BTreeMap::<_, usize>::new();
	// The searches of each way that ran on more than one thread.
	let mut crowded = std::collections::BTreeMap::<_, usize>::new();
	let cases = if cfg!(miri) { 4 } else { CASES };
	for seed in (0..cases).filter(|seed| *seed as usize % SHARDS == shard) {
		let plain = tlc::Graph::random(seed);
		let lift = Lift::random(seed);
		// A key of its own for each node of the plain graph, whose cycles return to the node itself.
		for (graph, lift) in [(&plain, None), (&lift.flat, Some(&lift))] {
			let copies = lift.map_or(1, |lift| lift.copies);
			let lawful = graph.lawful();
			for asked in 0..=PROPERTIES.len() + 1 {
				// The rules, each property without them, then everything at once.
				let graph = if (1..=PROPERTIES.len()).contains(&asked) {
					&lawful
				} else {
					graph
				};
				let asked_lift = lift.map(|lift| Lift {
					flat: graph.clone(),
					..lift.clone()
				});
				let keyed = |violation: &_| match &asked_lift {
					Some(lift) => lift.validate(violation),
					None => graph.validate(violation),
				};
				let properties: Vec<_> = (PROPERTIES.iter().enumerate())
					.filter(|(i, _)| asked == i + 1 || asked > PROPERTIES.len())
					.map(|(_, name)| tlc::property(name).allow_vacuous())
					.collect();
				let whole = |fingerprint| {
					let mut one = checker(At {
						node: 0,
						graph,
						parity: None,
					});
					one.fingerprint = fingerprint;
					one
				};
				let by = |at: &At<'_>| {
					workers.note();
					at.node / copies
				};
				let reduced = || whole(seed % 2 == 0).quotient(by).assume_sound();
				// The first state and those it steps to, each asked about once by a property, and by
				// the key for every step.
				let first = graph.edges.iter().filter(|edge| edge.from == 0).map(|edge| edge.to);
				let steps = 1 + first.clone().count();
				let states = 1 + first
					.filter(|&to| to != 0)
					.collect::<std::collections::BTreeSet<_>>()
					.len();
				// Always holds, and last, so it only watches who asks.
				let watch = [Property::settles("watch", |_: &At<'_>| {
					workers.note();
					true
				})];
				macro_rules! same {
					($way:literal, $one:expr, $early:expr, $watch:expr, $validate:expr) => {{
						let run = |threads| match (threads, asked) {
							(1, 0) => ended($one.check(), $validate),
							(1, _) => ended($one.with_properties(properties.iter()).live(), $validate),
							(_, 0) => ended(spread($one, threads).check(), $validate),
							_ => ended(
								spread($one, threads)
									.with_properties(properties.iter().chain($watch))
									.live(),
								$validate,
							),
						};
						workers.begin_alone();
						let expected = run(1);
						for threads in 2..=4 {
							workers.begin($early);
							assert_eq!(
								run(threads),
								expected,
								"seed {seed}, {} {threads} threads, asked {asked}: {graph:?}",
								$way
							);
							*crowded.entry($way).or_default() += usize::from(workers.met());
						}
						let kind = expected.split(' ').next().expect("a kind").to_owned();
						*seen.entry(($way, kind)).or_default() += 1;
					}};
				}
				same!("exact", whole(false), states, &watch, |violation: &_| graph
					.validate(violation));
				same!("fingerprint", whole(true), states, &watch, |violation: &_| graph
					.validate(violation));
				same!("quotient", reduced(), steps, &[], keyed);
			}
		}
	}
	if cfg!(miri) {
		return;
	}
	for way in ["exact", "fingerprint", "quotient"] {
		for kind in ["pass", "a"].into_iter().chain(PROPERTIES) {
			let n = seen.get(&(way, kind.to_owned())).copied().unwrap_or(0);
			assert!(n >= 40 / SHARDS, "{way} {kind}: {seen:?}");
		}
	}
	assert!(
		crowded.values().all(|&n| n >= 20 / SHARDS),
		"{crowded:?} on several threads"
	);
}

shards!(tlc_graphs_end_as_on_one_thread);
