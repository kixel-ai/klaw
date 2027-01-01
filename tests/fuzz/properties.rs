//! Properties of every kind, several at once, against brute force over random graphs: which one a
//! search reports, by how long a path, and why a lasso is fair, or which ones never applied.

use klaw::{Bound, Checker, Counterexample, Error, Property, Report, Trace, checker};

use super::liveness::nine::{Kind, NAMES, nine};
use super::liveness::quotient::{Copies, edges, lift, spread};
use super::liveness::recover::all_pairs;
use super::liveness::{Prop, Walk, distances, explains, oracle, validate};
use super::{Tally, fuzz, seed_count};

type Ended = Result<Report<Trace<Walk>>, Error<Trace<Walk>>>;

/// A property `live` takes.
#[derive(Clone, Copy, Debug)]
enum Any {
	Fair(Prop),
	Graph(Kind),
}

impl Any {
	fn trigger(self, nodes: u8) -> Option<u64> {
		match self {
			Self::Fair(prop) => prop.trigger(),
			Self::Graph(kind) => kind.trigger(nodes),
		}
	}

	/// A name for its kind.
	fn label(self, nodes: u8) -> String {
		match self {
			Self::Fair(prop) => format!("{prop:?}").split('(').next().expect("a name").into(),
			Self::Graph(kind) => format!("graph {}", kind.index(nodes)),
		}
	}
}

/// A graph, the key its copies share, and properties over it, with whether each may be vacuous.
struct Case {
	init: Walk,
	key: [u8; 8],
	/// The steps to each state if reachable, and to the nearest sharing each key.
	states: Vec<Option<usize>>,
	keys: Vec<Option<usize>>,
	paths: Vec<Vec<Option<usize>>>,
	properties: Vec<(Any, bool)>,
}

/// What a search must end with.
#[derive(Debug)]
enum Expected {
	/// The first registered of those that break, by a path, or the stem of a lasso, this long.
	Broken(usize, usize),
	/// Those that never applied, in the order registered.
	Vacuous(Vec<&'static str>),
	Pass,
}

/// Bounds, and what a search admits under them before it passes one.
#[derive(Clone, Copy, Debug)]
struct Bounds {
	states: Option<usize>,
	depth: Option<usize>,
}

impl Bounds {
	/// The bound passed, how many states were admitted, and how deep the nearest left out is.
	fn passed(self, depths: &[Option<usize>]) -> Option<(Bound, usize, usize)> {
		let mut depths: Vec<_> = depths.iter().flatten().copied().collect();
		depths.sort_unstable();
		let shallow = depths.partition_point(|&depth| self.depth.is_none_or(|most| depth <= most));
		let admitted = shallow.min(self.states.unwrap_or(usize::MAX));
		let nearest = *depths.get(admitted)?;
		let bound = match self.states {
			Some(most) if most == admitted => Bound::States(most),
			_ => Bound::Depth(self.depth.expect("a bound left a state out")),
		};
		Some((bound, admitted, nearest))
	}
}

impl Case {
	fn new(next: &mut impl FnMut(u64) -> u64, live: bool) -> Self {
		let (nodes, copies) = [(3, 1), (4, 1), (5, 1), (6, 1), (1, 3), (2, 2), (2, 3), (3, 2)][next(8) as usize];
		let edges = [edges(next, nodes, copies), edges(next, nodes, copies)].concat();
		let Copies { init, key, .. } = lift(nodes, copies, &edges, Prop::Settles(0));
		let total = nodes * copies;
		let kinds = nine(next, nodes, |set| spread(set, total, &key));
		let properties = kinds[..1 + next(if live { 3 } else { 5 }) as usize]
			.iter()
			.map(|&kind| {
				let any = if live && next(4) != 0 {
					let small = Prop::random(next, nodes);
					Any::Fair(lift(nodes, copies, &edges, small).prop)
				} else {
					Any::Graph(kind)
				};
				(any, next(2) == 0)
			})
			.collect();
		let states = distances(&init.spec, 0, u64::MAX);
		let of = |node: u8| {
			let sharing = states.iter().zip(key).filter(|(_, key)| *key == node);
			sharing.filter_map(|(depth, _)| *depth).min()
		};
		Self {
			keys: (0..nodes).map(of).collect(),
			paths: all_pairs(&init.spec),
			states,
			init,
			key,
			properties,
		}
	}

	fn nodes(&self) -> u8 {
		self.init.spec.nodes
	}

	fn expected(&self) -> Expected {
		let broken = self.properties.iter().enumerate().find_map(|(i, (any, _))| {
			let length = match *any {
				Any::Fair(prop) => oracle(&self.init.spec, prop),
				Any::Graph(kind) => kind.shortest(&self.init, &self.paths),
			};
			Some(Expected::Broken(i, length?))
		});
		if let Some(broken) = broken {
			return broken;
		}
		let applies = |set: u64| {
			(0..)
				.zip(&self.states)
				.any(|(node, depth)| depth.is_some() && set >> node & 1 == 1)
		};
		let vacuous = self
			.properties
			.iter()
			.zip(NAMES)
			.filter(|((any, allowed), _)| !allowed && any.trigger(self.nodes()).is_some_and(|set| !applies(set)));
		let vacuous: Vec<_> = vacuous.map(|(_, name)| name).collect();
		if vacuous.is_empty() {
			Expected::Pass
		} else {
			Expected::Vacuous(vacuous)
		}
	}

	fn live(&self) -> Vec<Property<'static, Walk, klaw::Liveness>> {
		let named = self.properties.iter().zip(NAMES);
		let strict = named.map(|(&(any, allowed), name)| {
			let property = match any {
				Any::Fair(prop) => prop.strict(name),
				Any::Graph(kind) => kind.strict(name, self.nodes()).into(),
			};
			if allowed { property.allow_vacuous() } else { property }
		});
		strict.collect()
	}

	fn graph(&self) -> Vec<Property<'static, Walk, klaw::Graph>> {
		let named = self.properties.iter().zip(NAMES);
		let strict = named.map(|(&(any, allowed), name)| {
			let Any::Graph(kind) = any else {
				unreachable!("`properties` takes no fair property")
			};
			let property = kind.strict(name, self.nodes());
			if allowed { property.allow_vacuous() } else { property }
		});
		strict.collect()
	}

	/// Check a search without bounds, `keyed` if it matched states by key.
	fn agrees(&self, expected: &Expected, result: Ended, keyed: bool) {
		let depths = if keyed { &self.keys } else { &self.states };
		let states = depths.iter().flatten().count();
		match (expected, result) {
			(Expected::Pass, Ok(report)) => assert_eq!(report.stats.distinct, states),
			(Expected::Vacuous(names), Err(Error::Vacuous(vacuous))) => {
				assert_eq!(vacuous.properties, *names);
				assert_eq!(vacuous.stats.distinct, states);
			}
			(&Expected::Broken(i, length), Err(Error::Violation(violation))) => {
				assert_eq!(violation.rule, NAMES[i]);
				assert_eq!(violation.trace().events.len(), length, "not the shortest");
				match self.properties[i].0 {
					Any::Graph(kind) => {
						assert!(violation.lasso_fairness().is_none());
						kind.agrees(&self.init, &self.paths, Err(Error::Violation(violation)));
					}
					Any::Fair(prop) => {
						explains(&self.init, &violation);
						if keyed {
							let (init, key) = (self.init.clone(), self.key);
							Copies { init, key, prop }.validate(*violation);
						} else {
							validate(&self.init, prop, &violation);
						}
					}
				}
			}
			(_, got) => panic!("got {got:?}"),
		}
	}

	/// As [`agrees`](Self::agrees), within `bounds`. Whether the search passed one.
	fn bounded(&self, expected: &Expected, bounds: Bounds, result: Ended, keyed: bool) -> bool {
		let depths = if keyed { &self.keys } else { &self.states };
		let Some((bound, admitted, nearest)) = bounds.passed(depths) else {
			self.agrees(expected, result, keyed);
			return false;
		};
		let Err(Error::Exceeded(exceeded)) = result else {
			panic!("expected to pass {bound:?}: {result:?}")
		};
		assert_eq!((exceeded.bound, exceeded.stats.distinct), (bound, admitted));
		assert_eq!(exceeded.levels.iter().sum::<usize>(), admitted);
		assert_eq!(exceeded.trace.events.len(), nearest, "not the nearest state left out");
		assert_eq!(exceeded.trace.replay().steps().len(), nearest);
		true
	}
}

/// The same bounds on any checker.
macro_rules! within {
	($checker:expr, $bounds:expr) => {{
		let mut checker = $checker;
		if let Some(states) = $bounds.states {
			checker = checker.max_states(states);
		}
		if let Some(depth) = $bounds.depth {
			checker = checker.max_depth(depth);
		}
		checker
	}};
}

fn count_ended(tally: &mut Tally, case: &Case, expected: &Expected) {
	match expected {
		&Expected::Broken(i, _) => tally.count(case.properties[i].0.label(case.nodes())),
		Expected::Vacuous(names) => tally.count(format!("vacuous {}", names.len().min(2))),
		Expected::Pass => tally.count("pass"),
	}
	if case.keys.iter().flatten().count() < case.states.iter().flatten().count() {
		tally.count("merged");
	}
}

/// Count each part of a lasso's explanation that says something.
fn count_explained(tally: &mut Tally, result: &Ended) {
	if let Err(Error::Violation(violation)) = result
		&& let Some(fairness) = violation.lasso_fairness()
	{
		assert!(matches!(violation.path, Counterexample::Lasso { .. }));
		for (what, count) in [
			("taken", fairness.taken.len()),
			("disabled", fairness.disabled_weak.len()),
			("never", fairness.never_enabled.len()),
		] {
			if count > 0 {
				tally.count(what);
			}
		}
	}
}

fn bounds(next: &mut impl FnMut(u64) -> u64) -> Bounds {
	let states = (next(2) == 0).then(|| next(6) as usize);
	Bounds {
		states,
		depth: (states.is_none() || next(2) == 0).then(|| next(4) as usize),
	}
}

fn plain(case: &Case) -> Checker<'static, Walk> {
	checker(case.init.clone())
}

#[test]
#[ignore = "run the configurable batch with just fuzz-smoke"]
fn graph_properties_fuzz_smoke() {
	let tally = fuzz(seed_count(), |next, tally| {
		let case = Case::new(next, false);
		let (expected, graph) = (case.expected(), case.graph());
		count_ended(tally, &case, &expected);
		let key = case.key;
		let keyed = || plain(&case).canonical(move |walk: &Walk| key[walk.at as usize]);
		for (result, keyed) in [
			(plain(&case).with_properties(graph.iter()).properties(), false),
			(
				plain(&case).threads(2).with_properties(graph.iter()).properties(),
				false,
			),
			(
				plain(&case)
					.fingerprint()
					.assume_sound()
					.with_properties(graph.iter())
					.properties(),
				false,
			),
			(plain(&case).audit().with_properties(graph.iter()).properties(), false),
			(keyed().audit().with_properties(graph.iter()).properties(), true),
			(
				keyed()
					.fingerprint()
					.assume_sound()
					.threads(2)
					.with_properties(graph.iter())
					.properties(),
				true,
			),
		] {
			case.agrees(&expected, result, keyed);
		}
		let bounds = bounds(next);
		for (result, keyed) in [
			(
				within!(plain(&case), bounds).with_properties(graph.iter()).properties(),
				false,
			),
			(
				within!(plain(&case).threads(2), bounds)
					.with_properties(graph.iter())
					.properties(),
				false,
			),
			(
				within!(keyed().assume_sound(), bounds)
					.with_properties(graph.iter())
					.properties(),
				true,
			),
		] {
			if case.bounded(&expected, bounds, result, keyed) {
				tally.count("bounded");
			}
		}
	});
	tally.covers(
		5,
		&[
			"graph 0",
			"graph 1",
			"graph 2",
			"graph 3",
			"graph 4",
			"graph 5",
			"graph 6",
			"graph 7",
			"graph 8",
			"pass",
			"vacuous 1",
			"vacuous 2",
			"merged",
			"bounded",
		],
	);
}

#[test]
#[ignore = "run the configurable batch with just fuzz-smoke"]
fn liveness_fuzz_smoke() {
	let tally = fuzz(seed_count(), |next, tally| {
		let case = Case::new(next, true);
		let (expected, live) = (case.expected(), case.live());
		count_ended(tally, &case, &expected);
		let key = case.key;
		let keyed = || plain(&case).quotient(move |walk: &Walk| key[walk.at as usize]);
		for (result, keyed) in [
			(plain(&case).with_properties(live.iter()).live(), false),
			(plain(&case).threads(2).with_properties(live.iter()).live(), false),
			(
				plain(&case)
					.fingerprint()
					.assume_sound()
					.with_properties(live.iter())
					.live(),
				false,
			),
			(plain(&case).audit().with_properties(live.iter()).live(), false),
			(keyed().audit().with_properties(live.iter()).live(), true),
			(
				keyed()
					.fingerprint()
					.assume_sound()
					.threads(2)
					.with_properties(live.iter())
					.live(),
				true,
			),
		] {
			count_explained(tally, &result);
			case.agrees(&expected, result, keyed);
		}
		let bounds = bounds(next);
		for (result, keyed) in [
			(within!(plain(&case), bounds).with_properties(live.iter()).live(), false),
			(
				within!(plain(&case).threads(2), bounds)
					.with_properties(live.iter())
					.live(),
				false,
			),
			(
				within!(keyed().assume_sound(), bounds)
					.with_properties(live.iter())
					.live(),
				true,
			),
		] {
			if case.bounded(&expected, bounds, result, keyed) {
				tally.count("bounded");
			}
		}
	});
	tally.covers(
		5,
		&[
			"Eventually",
			"Settles",
			"LeadsTo",
			"StepsSettle",
			"pass",
			"vacuous 1",
			"merged",
			"bounded",
			"taken",
			"disabled",
			"never",
		],
	);
}
