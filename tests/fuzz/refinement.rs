//! Random concrete graphs held to random abstract ones, by any step or a named one, against a plain
//! breadth-first walk of both edge lists.

use std::fmt;
use std::hash::{Hash, Hasher};
use std::sync::Arc;

use klaw::{
	Bound, Error, EventMapping, Fair, Fairness, Machine, Property, Refinement, Report, Step, Trace, checker, refinement,
};

use super::liveness::has;
use super::{Draw, fuzz, seed_count};

#[derive(Clone, Copy, Debug)]
struct Edge {
	from: u8,
	to: u8,
	/// Whether taking it breaks the step's own rule, and the transition rule.
	step: bool,
	transition: bool,
}

/// A graph and the nodes that break each rule about a state.
#[derive(Clone, Debug)]
struct Net {
	edges: Vec<Edge>,
	invariant: u64,
	quiet: u64,
	/// What this graph calls a broken step, transition, invariant, and quiet rule.
	rules: [&'static str; 4],
}

impl Net {
	fn out(&self, node: u8) -> impl Iterator<Item = (usize, Edge)> + '_ {
		self.edges
			.iter()
			.copied()
			.enumerate()
			.filter(move |(_, edge)| edge.from == node)
	}

	/// The rule taking `edge` breaks, its own before the transition rule.
	fn breaks(&self, edge: Edge) -> Option<&'static str> {
		match edge {
			Edge { step: true, .. } => Some(self.rules[0]),
			Edge { transition: true, .. } => Some(self.rules[1]),
			_ => None,
		}
	}
}

#[derive(Clone)]
struct At {
	node: u8,
	net: Arc<Net>,
}

impl fmt::Debug for At {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		write!(f, "{}", self.node)
	}
}

impl PartialEq for At {
	fn eq(&self, other: &Self) -> bool {
		self.node == other.node
	}
}

impl Eq for At {}

impl Hash for At {
	fn hash<H: Hasher>(&self, hasher: &mut H) {
		self.node.hash(hasher);
	}
}

impl Machine for At {
	type Event = usize;

	fn events(&self, out: &mut Vec<usize>) {
		out.extend(0..self.net.edges.len());
	}

	fn step(&self, &event: &usize, cx: Step<'_, Self>) -> klaw::Transition {
		let edge = self.net.edges[event];
		if edge.from != self.node {
			return cx.refuse();
		}
		let (next, mut commit) = cx.mutate();
		next.node = edge.to;
		commit.emit(|| event);
		commit.require(!edge.step, self.net.rules[0]);
		commit.done()
	}

	fn transition(&self, &event: &usize, next: &Self) -> Result<(), &'static str> {
		let edge = self.net.edges[event];
		assert_eq!((self.node, next.node), (edge.from, edge.to), "asked about another step");
		if edge.transition {
			Err(self.net.rules[1])
		} else {
			Ok(())
		}
	}

	fn invariant(&self) -> Result<(), &'static str> {
		if has(self.net.invariant, self.node) {
			Err(self.net.rules[2])
		} else {
			Ok(())
		}
	}

	fn quiet(&self) -> Result<(), &'static str> {
		if has(self.net.quiet, self.node) {
			Err(self.net.rules[3])
		} else {
			Ok(())
		}
	}
}

impl Fair for At {
	type Class = usize;

	fn fairness(&self, &event: &usize, _: &Self, out: &mut Vec<Fairness<usize>>) {
		if event % 2 == 0 {
			out.push(Fairness::Weak(event));
		}
	}
}

#[derive(Debug)]
struct Case {
	concrete: Arc<Net>,
	specification: Arc<Net>,
	/// The abstract node each concrete one stands for, and the one the specification starts at.
	map: Vec<u8>,
	start: u8,
	/// The abstract edge each concrete one names, if the mapping is explicit.
	named: Option<Vec<Option<usize>>>,
	early: bool,
	states: Option<usize>,
	depth: Option<usize>,
}

/// A rule broken by the last of `events`, or by the state they lead to.
type Broken = (&'static str, Vec<usize>);

/// What a search must report.
#[derive(Debug)]
enum Expected {
	/// The first in the order searched, then every other as short.
	Broken(Vec<Broken>),
	/// The bound, how many states were admitted, and the path to the first left out.
	Exceeded(Bound, usize, Vec<usize>),
	Pass(usize),
}

impl Case {
	fn new(next: &mut Draw) -> Self {
		let (nodes, small) = (2 + next(5), 2 + next(3));
		let map: Vec<_> = (0..nodes).map(|_| next(small) as u8).collect();
		let edge = |next: &mut Draw, from, to| Edge {
			from,
			to,
			step: next(16) == 0,
			transition: next(16) == 0,
		};
		let edges: Vec<_> = (0..1 + next(9))
			.map(|_| {
				let from = next(nodes).min(next(nodes)) as u8;
				let to = next(nodes) as u8;
				edge(next, from, to)
			})
			.collect();
		// Most steps are ones the specification takes, some of them in several ways.
		let mut wider: Vec<_> = (0..next(3))
			.map(|_| {
				let (from, to) = (next(small) as u8, next(small) as u8);
				edge(next, from, to)
			})
			.collect();
		for taken in &edges {
			let (from, to) = (map[taken.from as usize], map[taken.to as usize]);
			if from != to {
				for _ in 0..[0, 1, 1, 1, 1, 1, 2, 2][next(8) as usize] {
					wider.push(edge(next, from, to));
				}
			}
		}
		let named = (next(2) == 0).then(|| {
			let one = |taken: &Edge, next: &mut Draw| {
				let step = (map[taken.from as usize], map[taken.to as usize]);
				let fits: Vec<_> = (0..wider.len())
					.filter(|&i| (wider[i].from, wider[i].to) == step)
					.collect();
				match next(12) {
					0 => None,
					1 if !wider.is_empty() => Some(next(wider.len() as u64) as usize),
					_ => (!fits.is_empty()).then(|| fits[next(fits.len() as u64) as usize]),
				}
			};
			edges.iter().map(|taken| one(taken, next)).collect()
		});
		let mut mask = |one_in: u64| {
			(0..8)
				.filter(|_| next(one_in) == 0)
				.fold(0, |mask, node| mask | 1 << node)
		};
		let net = |edges, invariant, quiet, rules| {
			Arc::new(Net {
				edges,
				invariant,
				quiet,
				rules,
			})
		};
		let (concrete, specification) = (
			net(edges, mask(24), mask(6), ["step", "transition", "invariant", "quiet"]),
			net(
				wider,
				mask(24),
				mask(4),
				[
					"abstract step",
					"abstract transition",
					"abstract invariant",
					"abstract quiet",
				],
			),
		);
		Self {
			concrete,
			specification,
			start: if next(12) == 0 { next(small) as u8 } else { map[0] },
			map,
			named,
			early: next(2) == 0,
			states: (next(5) == 0).then(|| 1 + next(nodes) as usize),
			depth: (next(5) == 0).then(|| next(4) as usize),
		}
	}

	fn project(&self, node: u8) -> u8 {
		self.map[node as usize]
	}

	/// What `node` breaks on its own.
	fn state(&self, node: u8) -> Option<&'static str> {
		let (concrete, specification) = (&self.concrete, &self.specification);
		if has(concrete.invariant, node) {
			Some(concrete.rules[2])
		} else if self.start != self.project(0) {
			Some("RefinementInit")
		} else {
			has(specification.invariant, self.project(node)).then_some(specification.rules[2])
		}
	}

	/// What stopping at `node` breaks, if nothing leads on.
	fn stop(&self, node: u8) -> Option<&'static str> {
		let at = self.project(node);
		if self.concrete.out(node).next().is_some() {
			None
		} else if has(self.concrete.quiet, node) {
			Some(self.concrete.rules[3])
		} else if self.specification.out(at).next().is_some() {
			(!self.early).then_some("RefinementQuiet")
		} else {
			has(self.specification.quiet, at).then_some(self.specification.rules[3])
		}
	}

	/// What the concrete edge `index` breaks.
	fn step(&self, index: usize) -> Option<&'static str> {
		let edge = self.concrete.edges[index];
		if let Some(rule) = self.concrete.breaks(edge) {
			return Some(rule);
		}
		let step = (self.project(edge.from), self.project(edge.to));
		if step.0 == step.1 {
			return None;
		}
		let named = |other: usize| self.named.as_ref().is_none_or(|named| named[index] == Some(other));
		let fits = self
			.specification
			.out(step.0)
			.filter(|&(i, other)| other.to == step.1 && named(i));
		let verdicts: Vec<_> = fits.map(|(_, other)| self.specification.breaks(other)).collect();
		match verdicts.first() {
			None => Some("RefinementStep"),
			Some(_) if verdicts.contains(&None) => None,
			Some(first) => *first,
		}
	}

	fn expected(&self) -> Expected {
		// Each node, and the events first reaching it.
		let mut order: Vec<(u8, Vec<usize>)> = vec![(0, Vec::new())];
		let mut at = 0;
		while at < order.len() {
			let (node, path) = order[at].clone();
			for (event, edge) in self.concrete.out(node) {
				if order.iter().all(|(seen, _)| *seen != edge.to) {
					order.push((edge.to, [&path[..], &[event]].concat()));
				}
			}
			at += 1;
		}
		let shallow = order.partition_point(|(_, path)| self.depth.is_none_or(|most| path.len() <= most));
		let admitted = shallow.min(self.states.unwrap_or(usize::MAX));
		let past = order.get(admitted).map(|(_, path)| path);

		// Each by how short it is, steps and the states they lead to before stops, then in order.
		let mut broken = Vec::new();
		for (place, (node, path)) in order[..admitted].iter().enumerate() {
			if let Some(rule) = self.state(*node) {
				let from = path.split_last().map(|(&event, _)| {
					let from = self.concrete.edges[event].from;
					let from = order.iter().position(|(node, _)| *node == from);
					(from, event)
				});
				broken.push(((path.len(), false, from, true), (rule, path.clone())));
			}
			if let Some(rule) = self.stop(*node) {
				broken.push(((path.len(), true, Some((Some(place), 0)), false), (rule, path.clone())));
			}
			// A search stops once it has taken every step out of the level that passes a bound.
			if past.is_none_or(|past| path.len() < past.len()) {
				for (event, _) in self.concrete.out(*node) {
					if let Some(rule) = self.step(event) {
						let path = [&path[..], &[event]].concat();
						broken.push(((path.len(), false, Some((Some(place), event)), false), (rule, path)));
					}
				}
			}
		}
		broken.sort_by_key(|(key, _)| *key);
		if let Some(shortest) = broken.first().map(|(key, _)| key.0) {
			let shortest = broken.into_iter().filter(|(key, _)| key.0 == shortest);
			return Expected::Broken(shortest.map(|(_, broken)| broken).collect());
		}
		match past {
			None => Expected::Pass(admitted),
			Some(path) => {
				let bound = match self.states {
					Some(most) if most == admitted => Bound::States(most),
					_ => Bound::Depth(self.depth.expect("a bound left a state out")),
				};
				Expected::Exceeded(bound, admitted, path.clone())
			}
		}
	}

	/// Build the refinement this describes and hand it to `run`.
	fn run(&self, run: &mut impl Run) {
		let at = |net: &Arc<Net>, node| At { node, net: net.clone() };
		let specification = self.specification.clone();
		let map = self.map.clone();
		let project = move |concrete: &At| At {
			node: map[concrete.node as usize],
			net: specification.clone(),
		};
		let refined = refinement(at(&self.concrete, 0), at(&self.specification, self.start), project);
		let named = self.named.clone();
		let name = named.map(|named| {
			move |before: &At, &event: &usize, after: &At| {
				let edge = before.net.edges[event];
				assert_eq!((before.node, after.node), (edge.from, edge.to));
				named[event]
			}
		});
		match (name, self.early) {
			(None, false) => run.run(refined),
			(None, true) => run.run(refined.allow_early_quiet()),
			(Some(name), false) => run.run(refined.map_event(name)),
			// Either order means the same.
			(Some(name), true) if self.map.len() % 2 == 0 => run.run(refined.map_event(name).allow_early_quiet()),
			(Some(name), true) => run.run(refined.allow_early_quiet().map_event(name)),
		}
	}
}

/// Takes a refinement of whatever type its projection and mapping give it.
trait Run {
	fn run<P, E>(&mut self, refined: Refinement<At, At, P, E>)
	where
		P: Clone + Fn(&At) -> At + Send + Sync + 'static,
		E: EventMapping<At, At> + Send + Sync + 'static;
}

/// A verdict that two machines with the same events can share.
#[derive(Debug, PartialEq, Eq)]
enum Ended {
	Pass(usize),
	Broken(String, Vec<usize>, Option<Vec<usize>>),
	Exceeded(Bound, usize, Vec<usize>),
}

fn ended<M: Machine<Event = usize>>(result: Result<Report<Trace<M>>, Error<Trace<M>>>) -> Ended {
	match result {
		Ok(report) => Ended::Pass(report.stats.distinct),
		Err(Error::Violation(violation)) => Ended::Broken(
			violation.rule.to_string(),
			violation.trace().events.clone(),
			violation.cycle().map(<[_]>::to_vec),
		),
		Err(Error::Exceeded(exceeded)) => {
			Ended::Exceeded(exceeded.bound, exceeded.stats.distinct, exceeded.trace.events.clone())
		}
		Err(error) => panic!("no verdict: {error}"),
	}
}

struct Against<'a> {
	case: &'a Case,
	expected: &'a Expected,
	/// Nodes a temporal property is about.
	target: u64,
	lassos: usize,
}

impl Run for Against<'_> {
	fn run<P, E>(&mut self, refined: Refinement<At, At, P, E>)
	where
		P: Clone + Fn(&At) -> At + Send + Sync + 'static,
		E: EventMapping<At, At> + Send + Sync + 'static,
	{
		let &mut Self {
			case, expected, target, ..
		} = self;
		macro_rules! within {
			($checker:expr) => {{
				let mut checker = $checker;
				if let Some(states) = case.states {
					checker = checker.max_states(states);
				}
				if let Some(depth) = case.depth {
					checker = checker.max_depth(depth);
				}
				checker
			}};
		}
		let one = || within!(checker(refined.clone()));
		for (i, result) in [
			one().check(),
			one().audit().check(),
			one().fingerprint().assume_sound().check(),
			one().fingerprint().audit().check(),
			one().threads(2).check(),
		]
		.into_iter()
		.enumerate()
		{
			if let Err(Error::Violation(violation)) = &result {
				let steps = violation.replay().steps();
				let outputs: Vec<_> = steps.iter().flat_map(|step| step.outputs.iter().cloned()).collect();
				let events = violation.trace().events.iter().map(ToString::to_string);
				assert_eq!(outputs, events.collect::<Vec<_>>(), "each concrete output once");
			}
			match (expected, ended(result)) {
				(Expected::Broken(broken), Ended::Broken(rule, events, None)) => {
					// Several threads may take another path as short, or break another rule as soon. A
					// rule about a step names the one that breaks it, and any other names a state.
					let of_step = matches!(
						&rule[..],
						"step" | "transition" | "abstract step" | "abstract transition" | "RefinementStep"
					);
					let end = |path: &[usize]| {
						let at = path.last().map_or(0, |&event| case.concrete.edges[event].to);
						(at, path.last().filter(|_| of_step).copied())
					};
					let same = |(want, path): &Broken| match i {
						4 => (*want, path.len(), end(path)) == (&rule[..], events.len(), end(&events)),
						_ => (*want, path) == (&rule[..], &events),
					};
					let broken = if i == 4 { &broken[..] } else { &broken[..1] };
					assert!(broken.iter().any(same), "way {i}: {rule} by {events:?}");
				}
				(Expected::Pass(states), Ended::Pass(got)) => assert_eq!(got, *states, "way {i}"),
				(Expected::Exceeded(bound, states, path), Ended::Exceeded(got, distinct, events)) => {
					assert_eq!((got, distinct, events.len()), (*bound, *states, path.len()), "way {i}");
					assert!(i == 4 || events == *path, "way {i}: {events:?}");
				}
				(_, got) => panic!("way {i}: {got:?}"),
			}
		}
		// Nothing it checks can break, so a property says of it what it does of the concrete graph.
		if matches!(expected, Expected::Pass(_)) {
			let concrete = || checker(refined.concrete().clone());
			let refined = || checker(refined.clone());
			let here = move |at: &At| has(target, at.node);
			let there = move |refined: &Refinement<At, At, P, E>| here(refined.concrete());
			for (concrete, refined) in [
				(
					ended(
						concrete()
							.property(Property::recoverable("recoverable", here))
							.properties(),
					),
					ended(
						refined()
							.property(Property::recoverable("recoverable", there))
							.properties(),
					),
				),
				(
					ended(concrete().property(Property::eventually("eventually", here)).live()),
					ended(refined().property(Property::eventually("eventually", there)).live()),
				),
				(
					ended(
						concrete()
							.threads(2)
							.property(Property::settles("settles", here))
							.live(),
					),
					ended(
						refined()
							.threads(2)
							.property(Property::settles("settles", there))
							.live(),
					),
				),
			] {
				self.lassos += usize::from(matches!(refined, Ended::Broken(_, _, Some(_))));
				assert_eq!(refined, concrete);
			}
		}
	}
}

#[test]
#[ignore = "run the configurable batch with just fuzz-smoke"]
fn refinement_fuzz_smoke() {
	let tally = fuzz(seed_count(), |next, tally| {
		let case = Case::new(next);
		let expected = case.expected();
		let mapping = if case.named.is_some() { "named" } else { "any" };
		tally.count(format!("{mapping} early {}", case.early));
		let label = match &expected {
			Expected::Broken(broken) => broken[0].0,
			Expected::Pass(1) => "pass at once",
			Expected::Pass(_) => "pass",
			Expected::Exceeded(Bound::States(_), ..) => "states",
			Expected::Exceeded(..) => "depth",
		};
		tally.count(label);
		let mut against = Against {
			case: &case,
			expected: &expected,
			target: next(64),
			lassos: 0,
		};
		let run = std::panic::AssertUnwindSafe(|| case.run(&mut against));
		if let Err(panic) = std::panic::catch_unwind(run) {
			eprintln!("expected {expected:?} of {case:?}");
			std::panic::resume_unwind(panic);
		}
		if against.lassos > 0 {
			tally.count("lasso");
		}
	});
	tally.covers(
		10,
		&[
			"any early false",
			"any early true",
			"named early false",
			"named early true",
			"pass",
			"states",
			"depth",
			"step",
			"transition",
			"invariant",
			"quiet",
			"abstract step",
			"abstract transition",
			"abstract invariant",
			"abstract quiet",
			"RefinementInit",
			"RefinementStep",
			"RefinementQuiet",
			"lasso",
		],
	);
}
