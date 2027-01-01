use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::ops::ControlFlow;
use std::sync::Arc;

use crate::tests::{Net, Rule, SHARDS, Spec, shards, spread};
use crate::{
	Bound, Checker, Error, Exceeded, Fair, Fairness, Full, Property, SearchPhase, Stats, Trace, ViolationKind, checker,
};

/// Every edge weakly fair, by its parity.
impl Fair for Net {
	type Class = bool;

	fn fairness(&self, edge: &usize, _: &Self, out: &mut Vec<Fairness<bool>>) {
		out.push(Fairness::Weak(edge.is_multiple_of(2)));
	}
}

/// Every field of a verdict, without its trace's outputs.
#[derive(Clone, Debug, PartialEq)]
enum Verdict {
	Pass(Stats),
	Violation {
		rule: Cow<'static, str>,
		kind: ViolationKind,
		stem: Vec<usize>,
		cycle: Option<Vec<usize>>,
		stats: Option<Stats>,
	},
	Exceeded {
		bound: Bound,
		stats: Stats,
		levels: Vec<usize>,
		trace: Vec<usize>,
	},
	Found(Vec<usize>),
	Unreachable,
}

impl Verdict {
	fn check(result: Result<Stats, Error<Trace<Net>>>) -> Self {
		match result {
			Ok(stats) => Self::Pass(stats),
			Err(Error::Violation(violation)) => Self::Violation {
				kind: violation.kind,
				stem: violation.trace().events.clone(),
				cycle: violation.cycle().map(<[usize]>::to_vec),
				stats: violation.stats,
				rule: violation.rule,
			},
			Err(Error::Exceeded(exceeded)) => Self::exceeded(*exceeded),
			Err(Error::Uncovered(_)) => unreachable!("no goals"),
			Err(Error::Vacuous(_)) => unreachable!("generated properties allow vacuity"),
		}
	}

	fn find(result: Result<Option<Trace<Net>>, Box<Exceeded<Trace<Net>>>>) -> Self {
		match result {
			Ok(Some(trace)) => Self::Found(trace.events),
			Ok(None) => Self::Unreachable,
			Err(exceeded) => Self::exceeded(*exceeded),
		}
	}

	fn exceeded(exceeded: Exceeded<Trace<Net>>) -> Self {
		// The path replays.
		let _ = exceeded.trace.replay().finish();
		Self::Exceeded {
			bound: exceeded.bound,
			stats: exceeded.stats,
			levels: exceeded.levels,
			trace: exceeded.trace.events,
		}
	}
}

/// The states in breadth-first order as `(node, depth)`, up to where a check stops, and the
/// position of the first state a step out of which breaks a rule. Shares nothing with the checker.
fn order(spec: &Spec) -> (Vec<(u8, usize)>, Option<usize>) {
	let breaks = |rule, node| spec.broken.contains(&(rule, node));
	let mut order = vec![(0, 0)];
	let mut broken: Option<(usize, usize)> = None;
	let mut at = 0;
	while at < order.len() {
		let (node, depth) = order[at];
		if broken.is_some_and(|(_, level)| depth > level) {
			break;
		}
		let out: Vec<u8> = (spec.edges.iter())
			.filter(|(from, _)| *from == node)
			.map(|(_, to)| *to)
			.collect();
		if out.is_empty() && breaks(Rule::Quiet, node) {
			at += 1;
			break;
		}
		for to in out {
			if broken.is_some() {
				break;
			}
			let new = !order.iter().any(|&(seen, _)| seen == to);
			if breaks(Rule::Step, to) || breaks(Rule::Transition, to) || new && breaks(Rule::Invariant, to) {
				broken = Some((at, depth));
			} else if new {
				order.push((to, depth + 1));
			}
		}
		at += 1;
	}
	order.truncate(at);
	(order, broken.map(|(at, _)| at))
}

fn nets(seed: u64, rounds: usize) -> impl Iterator<Item = Net> {
	let mut seed = seed;
	let mut next = move |bound: u64| {
		seed ^= seed << 13;
		seed ^= seed >> 7;
		seed ^= seed << 17;
		seed % bound
	};
	(0..rounds).map(move |_| {
		let nodes = 1 + next(10);
		let edges = (0..next(20)).map(|_| (next(nodes) as u8, next(nodes) as u8)).collect();
		let rules = [Rule::Invariant, Rule::Step, Rule::Transition, Rule::Quiet];
		let broken = (0..next(4))
			.map(|_| (rules[next(4) as usize], next(nodes) as u8))
			.collect();
		Net {
			at: 0,
			spec: Arc::new(Spec {
				edges,
				broken,
				merged: u8::MAX,
			}),
		}
	})
}

/// A property of each [`ViolationKind`].
fn properties() -> [Property<'static, Net>; 5] {
	[
		Property::once("Past", |net: &Net| net.at == 7, |net| net.at == 1)
			.allow_vacuous()
			.into(),
		Property::eventually_within("Deadline", 6, |net: &Net| net.at != 0).into(),
		Property::recoverable("Recoverability", |net: &Net| net.at < 5).into(),
		Property::leads_to("Liveness", |net: &Net| net.at == 2, |net| net.at == 3).allow_vacuous(),
		Property::eventually("Liveness too", |net: &Net| net.at >= 1),
	]
}

/// Random graphs and rules: a search told to go on reports what one without a callback does, one
/// told to stop before any state does so exactly there, unless a rule is already broken, and one on
/// several threads counts what one does.
fn stops_exactly_where_told(shard: usize) {
	let mut seen = BTreeMap::<&str, usize>::new();
	for (round, net) in nets(0x9e37_79b9_7f4a_7c15, 1200).enumerate() {
		if round % SHARDS != shard {
			continue;
		}
		let properties = properties();
		let (order, broken) = order(&net.spec);
		let mut initial = false;
		if net.spec.broken.contains(&(Rule::Invariant, 0)) {
			initial = true;
		}
		for exact in [false, true] {
			let context = || format!("{:?} {:?} exact {exact}", net.spec.edges, net.spec.broken);
			let one = || {
				let run = checker(net.clone()).audit();
				if exact { run } else { run.fingerprint() }
			};
			let goal = |net: &Net| net.at == 4;
			let into = |_: &Net, _: &usize, net: &Net| net.at == 4;
			type Search<'a> =
				&'a dyn Fn(Checker<'_, Net, Full, crate::builder::Identity, crate::builder::Audited>) -> Verdict;
			let searches: [(&str, Search<'_>); 6] = [
				("check", &|checker| {
					Verdict::check(checker.check().map(|report| report.stats))
				}),
				("covered", &|checker| {
					let covered = checker.cover("init", |net| net.at == 0).check();
					Verdict::check(covered.map(|report| {
						assert!(report.witness("init").unwrap().events.is_empty());
						report.stats
					}))
				}),
				("live", &|checker| {
					Verdict::check(
						checker
							.with_properties(properties.iter())
							.live()
							.map(|report| report.stats),
					)
				}),
				("find", &|checker| Verdict::find(checker.find(goal))),
				("find_quiet", &|checker| Verdict::find(checker.find_quiet(goal))),
				("find_step", &|checker| Verdict::find(checker.find_step(into))),
			];
			for (name, search) in searches {
				let finds = name.starts_with("find");
				let expected = search(one());
				// Each call, its phase and the states expanded before it.
				let calls = RefCell::new(Vec::new());
				let got = search(one().on_progress(|progress| {
					assert_eq!(progress.levels.len(), progress.stats.depth + 1);
					calls.borrow_mut().push(progress.phase);
					ControlFlow::Continue(())
				}));
				assert_eq!(got, expected, "{name} {}", context());
				let calls = calls.into_inner();
				let explored = calls.iter().filter(|&&phase| phase == SearchPhase::Explore).count();
				if !finds {
					assert_eq!(explored, if initial { 0 } else { order.len() }, "{name} {}", context());
				}
				let violated = matches!(expected, Verdict::Violation { .. });
				let later: Vec<_> = calls[explored..].to_vec();
				let (analyze, replay) = (SearchPhase::Analyze, SearchPhase::Replay);
				let temporal =
					matches!(&expected, Verdict::Violation { rule, .. } if properties.iter().any(|p| p.name == *rule));
				let want = match (name, violated) {
					("check" | "covered", true) => vec![replay],
					("live", _) if temporal && exact => vec![analyze],
					("live", _) if temporal => vec![analyze, replay],
					("live", false) => vec![analyze],
					_ => vec![],
				};
				assert_eq!(later, want, "{name} {}", context());

				for stop in 0..calls.len() {
					let asked = RefCell::new(0);
					let got = search(one().on_progress(|_| {
						*asked.borrow_mut() += 1;
						// Broken off once, and never asked again.
						assert!(*asked.borrow() <= stop + 1);
						match *asked.borrow() == stop + 1 {
							true => ControlFlow::Break(()),
							false => ControlFlow::Continue(()),
						}
					}));
					let pending =
						!finds && stop < explored && broken.is_some_and(|at| at < stop && order[at].1 == order[stop].1);
					if calls[stop] == replay || pending {
						assert_eq!(got, expected, "{name} at {stop} {}", context());
						assert!(violated);
						*seen.entry("pending").or_default() += usize::from(pending);
						continue;
					}
					let Verdict::Exceeded {
						bound,
						stats,
						levels,
						trace,
					} = got
					else {
						panic!("{name} at {stop} {got:?} {}", context());
					};
					assert_eq!((bound, levels.len()), (Bound::Stopped, stats.depth + 1));
					*seen
						.entry(if calls[stop] == analyze { "analyze" } else { "explore" })
						.or_default() += 1;
					if !finds {
						let (node, depth) = order[stop.min(order.len() - 1)];
						assert_eq!(
							(trace.len(), stats.depth),
							(depth, depth),
							"{name} at {stop} {}",
							context()
						);
						let last = trace.last().map_or(0, |&edge| net.spec.edges[edge].1);
						assert_eq!(last, node, "{name} at {stop} {}", context());
						if calls[stop] == analyze {
							assert_eq!(levels.iter().sum::<usize>(), order.len());
						}
					}
				}
			}

			for threads in [1, 3] {
				let many = || spread(one(), threads);
				let unqueued = |verdict| match verdict {
					// A pass counts the widest level instead.
					Verdict::Pass(stats) => Verdict::Pass(Stats { queue: 0, ..stats }),
					verdict => verdict,
				};
				let checked = Verdict::check(many().check().map(|report| report.stats));
				let expected = searches[0].1(one());
				let counts = match &checked {
					Verdict::Pass(stats) | Verdict::Violation { stats: Some(stats), .. } => *stats,
					_ => unreachable!("unbounded search"),
				};
				match (checked, expected) {
					(Verdict::Violation { stem, stats, .. }, Verdict::Violation { stem: expected, .. }) => {
						assert_eq!(stem.len(), expected.len(), "{threads} {}", context());
						if initial {
							assert_eq!(stats, Some(Stats::START));
						} else {
							assert!(stats.unwrap().distinct >= order.len(), "{threads} {}", context());
						}
					}
					(checked, expected) => assert_eq!(unqueued(checked), unqueued(expected), "{threads} {}", context()),
				}
				// The same parallel exploration counts the same work even on a
				// partial last level, where serial offer order can stop earlier.
				let live = Verdict::check(
					many()
						.with_properties(properties.iter())
						.live()
						.map(|report| report.stats),
				);
				let expected = searches[2].1(one());
				if let Verdict::Violation { kind, .. } = expected {
					*seen
						.entry(match kind {
							ViolationKind::Liveness => "liveness",
							ViolationKind::Recoverability => "recoverability",
							ViolationKind::Deadline => "deadline",
							ViolationKind::Past => "past",
							_ => "rule",
						})
						.or_default() += 1;
				}
				match (live, expected) {
					(
						Verdict::Violation {
							kind,
							rule,
							stem,
							cycle,
							stats: actual,
						},
						Verdict::Violation {
							kind: wanted,
							rule: name,
							stem: shortest,
							cycle: lasso,
							stats,
						},
					) => {
						assert_eq!(actual, Some(counts), "{threads} {}", context());
						assert_eq!(stem.len(), shortest.len(), "{threads} {}", context());
						assert_eq!(cycle.is_some(), lasso.is_some());
						if properties.iter().any(|p| p.name == name) {
							assert_eq!((kind, rule), (wanted, name));
							assert_eq!(
								Some(Stats {
									queue: stats.unwrap().queue,
									..counts
								}),
								stats
							);
						} else {
							let broken = match kind {
								ViolationKind::Invariant => Rule::Invariant,
								ViolationKind::StepRule => Rule::Step,
								ViolationKind::Transition => Rule::Transition,
								ViolationKind::Quiet => Rule::Quiet,
								_ => panic!("expected a safety failure"),
							};
							let last = stem.last().map_or(0, |&i| net.spec.edges[i].1);
							assert!(net.spec.broken.contains(&(broken, last)));
						}
					}
					(live, expected) => assert_eq!(unqueued(live), unqueued(expected), "{threads} {}", context()),
				}
			}
		}
	}
	for kind in [
		"pending",
		"analyze",
		"explore",
		"liveness",
		"recoverability",
		"deadline",
		"past",
		"rule",
	] {
		assert!(seen.get(kind).is_some_and(|&n| n >= 20 / SHARDS), "{kind}: {seen:?}");
	}
}

shards!(stops_exactly_where_told);

#[test]
fn no_poll_wraps_at_the_end_of_the_counter() {
	for hook in [super::Hook::new(|_| ControlFlow::Continue(())), super::Hook::default()] {
		assert_eq!(hook.due(usize::MAX, 1), usize::MAX);
		assert_eq!(hook.due(usize::MAX - 1, 4096), usize::MAX);
	}
}

#[test]
fn no_edge_predicate_after_a_step_past_the_depth_limit() {
	use std::sync::Mutex;

	// The two back edges would share a bin with the step past the bound.
	let net = Net {
		at: 0,
		spec: Arc::new(Spec {
			edges: vec![(0, 1), (0, 2), (1, 2), (1, 3), (1, 0)],
			broken: vec![],
			merged: 0,
		}),
	};
	for threads in [1, 2] {
		let calls = Mutex::new(Vec::new());
		let result = spread(checker(net.clone()), threads)
			.max_depth(1)
			.property(Property::steps_settle("edges", |from: &Net, to: &Net| {
				calls.lock().unwrap().push((from.at, to.at));
				true
			}))
			.live();
		let Err(Error::Exceeded(end)) = result else {
			panic!("expected a depth cut")
		};
		assert_eq!(end.bound, Bound::Depth(1));
		assert_eq!(end.trace.events, [0, 3]);
		// The order is known, so there is no serial reconstruction.
		assert_eq!(calls.into_inner().unwrap(), [(0, 1), (0, 2), (1, 2)]);
	}
}

/// The worker claims 2 before 1. A cut at 1 must not turn 2's quiet failure
/// into a cancellable restart, even if 3 has an edge left to observe.
#[test]
fn a_depth_cut_preserves_a_pending_violation() {
	let net = Net {
		at: 0,
		spec: Arc::new(Spec {
			edges: vec![(0, 3), (0, 1), (0, 2), (1, 4), (3, 0)],
			broken: vec![(Rule::Quiet, 2)],
			merged: u8::MAX,
		}),
	};
	let mut roots = 0;
	let result = spread(checker(net), 1)
		.max_depth(1)
		.property(Property::settles("states", |_: &Net| true))
		.on_progress(|p| {
			if p.stats.depth == 0 {
				roots += 1;
				if roots > 1 {
					return ControlFlow::Break(());
				}
			}
			ControlFlow::Continue(())
		})
		.live();
	let failure = crate::tests::violation(result);
	assert_eq!(failure.kind, ViolationKind::Quiet);
	assert_eq!(failure.trace().events, [2]);
	assert_eq!(roots, 1);
}
