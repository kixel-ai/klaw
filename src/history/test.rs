//! The history search checked two independent ways: against a brute-force enumeration of
//! every event sequence over a small alphabet, and against the graph checker on a machine
//! whose state is the full history. Graph machines that merge equal observations or check a
//! history twice show the comparisons catch both.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::hash::{Hash, Hasher};
use std::rc::Rc;

use super::*;
use crate::{Error, Explore, Machine, checker};

/// A history model the tests can also ask for a goal, and for a key a broken checker would
/// merge equal observations by.
trait Probe: History<Event = u8> {
	fn goal(&self, observation: &Self::Observation) -> bool;

	fn key(&self, observation: &Self::Observation) -> u64;
}

fn splitmix(mut z: u64) -> u64 {
	z = z.wrapping_add(0x9e37_79b9_7f4a_7c15);
	z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
	z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
	z ^ (z >> 31)
}

/// A number drawn from `seed`, `history`, and what it is for.
fn draw(seed: u64, history: &[u8], salt: u8) -> u64 {
	let mut x = splitmix(seed ^ u64::from(salt) << 56);
	for &event in history {
		x = splitmix(x ^ (u64::from(event) + 1));
	}
	splitmix(x ^ history.len() as u64)
}

const ALPHABET: u8 = 3;

/// A model drawn from a seed: which events each history offers, in which order and with which
/// repeated, which extensions it refuses, and what each observes, all follow from hashing it.
struct Tiny {
	seed: u64,
}

/// What a [`Tiny`] history observes, with no derives: the search may not clone, compare, or
/// hash it.
struct Seen {
	/// Few classes, so many histories observe the same.
	class: u64,
	/// Events offered from this observation so every differential test exercises reading it.
	offers: Vec<u8>,
	bad: bool,
	odd: bool,
	goal: bool,
	quiet: Result<(), &'static str>,
}

impl History for Tiny {
	type Event = u8;
	type Observation = Seen;

	fn events(&self, _: &[u8], seen: &Seen, out: &mut Vec<u8>) {
		out.extend_from_slice(&seen.offers);
	}

	fn replay(&self, history: &[u8]) -> Result<Seen, Disabled> {
		if !history.is_empty() && draw(self.seed, history, 20).is_multiple_of(3) {
			return Err(Disabled);
		}
		let mut offers: Vec<u8> = (0..ALPHABET)
			.filter(|&event| !draw(self.seed, history, event).is_multiple_of(4))
			.collect();
		if draw(self.seed, history, 10).is_multiple_of(2) {
			offers.reverse();
		}
		if let Some(&first) = offers.first()
			&& draw(self.seed, history, 11).is_multiple_of(3)
		{
			offers.push(first);
		}
		Ok(Seen {
			class: draw(self.seed, history, 30) % 3,
			offers,
			bad: draw(self.seed, history, 31).is_multiple_of(7),
			odd: draw(self.seed, history, 32).is_multiple_of(11),
			goal: draw(self.seed, history, 33).is_multiple_of(5),
			quiet: match draw(self.seed, history, 34) % 3 {
				0 => Ok(()),
				1 => Err("Deadlock"),
				_ => Err("Stuck"),
			},
		})
	}

	fn invariant(&self, seen: &Seen) -> Result<(), &'static str> {
		match seen {
			Seen { bad: true, .. } => Err("Bad"),
			Seen { odd: true, .. } => Err("Odd"),
			_ => Ok(()),
		}
	}

	fn quiet(&self, seen: &Seen) -> Result<(), &'static str> {
		seen.quiet
	}
}

impl Probe for Tiny {
	fn goal(&self, seen: &Seen) -> bool {
		seen.goal
	}

	fn key(&self, seen: &Seen) -> u64 {
		seen.class
	}
}

/// What a search asked of a [`Recorded`] model.
#[derive(Debug, Default)]
struct Log {
	/// Each history replayed, how many times, and whether it was accepted.
	replays: BTreeMap<Vec<u8>, (usize, bool)>,
	/// `invariant` calls.
	invariants: usize,
	/// `quiet` calls.
	quiets: usize,
}

/// `model`, logging every replay and invariant check into a log the test keeps.
struct Recorded<P> {
	model: P,
	log: Rc<RefCell<Log>>,
}

impl<P: Probe> Recorded<P> {
	fn new(model: P) -> (Self, Rc<RefCell<Log>>) {
		let log = Rc::default();
		(
			Self {
				model,
				log: Rc::clone(&log),
			},
			log,
		)
	}
}

impl<P: Probe> History for Recorded<P> {
	type Event = u8;
	type Observation = P::Observation;

	fn events(&self, history: &[u8], observation: &P::Observation, out: &mut Vec<u8>) {
		self.model.events(history, observation, out);
	}

	fn replay(&self, history: &[u8]) -> Result<P::Observation, Disabled> {
		let result = self.model.replay(history);
		let mut log = self.log.borrow_mut();
		log.replays.entry(history.to_vec()).or_insert((0, result.is_ok())).0 += 1;
		result
	}

	fn invariant(&self, observation: &P::Observation) -> Result<(), &'static str> {
		self.log.borrow_mut().invariants += 1;
		self.model.invariant(observation)
	}

	fn quiet(&self, observation: &P::Observation) -> Result<(), &'static str> {
		self.log.borrow_mut().quiets += 1;
		self.model.quiet(observation)
	}
}

impl<P: Probe> Probe for Recorded<P> {
	fn goal(&self, observation: &P::Observation) -> bool {
		self.model.goal(observation)
	}

	fn key(&self, observation: &P::Observation) -> u64 {
		self.model.key(observation)
	}
}

/// What a fresh replay says of an accepted history.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Judged {
	invariant: Result<(), &'static str>,
	quiet: Result<(), &'static str>,
	goal: bool,
}

/// What every event sequence up to a depth says of a model, found by trying each sequence
/// over the alphabet from scratch, with no tree.
#[derive(Debug)]
struct Oracle {
	accepted: BTreeMap<Vec<u8>, Judged>,
	/// Each history whose last event its prefix offers and the model refuses.
	refused: BTreeSet<Vec<u8>>,
	/// Each accepted history shorter than the depth that no event extends, whose quiet rule
	/// `check` asks.
	terminals: BTreeSet<Vec<u8>>,
}

impl Oracle {
	fn new<P: Probe>(model: &P, depth: usize) -> Self {
		let mut sequences = vec![Vec::new()];
		let mut last = sequences.clone();
		for _ in 0..depth {
			last = (last.iter())
				.flat_map(|sequence: &Vec<u8>| (0..ALPHABET).map(move |event| [&sequence[..], &[event]].concat()))
				.collect();
			sequences.extend(last.iter().cloned());
		}
		let mut offers: BTreeMap<Vec<u8>, Vec<u8>> = BTreeMap::new();
		let mut oracle = Self {
			accepted: BTreeMap::new(),
			refused: BTreeSet::new(),
			terminals: BTreeSet::new(),
		};
		for sequence in &sequences {
			// Sequences are enumerated shortest first, so every prefix is already checked.
			let offered = sequence
				.split_last()
				.is_none_or(|(&event, prefix)| offers.get(prefix).is_some_and(|list| list.contains(&event)));
			if !offered {
				continue;
			}
			match model.replay(sequence) {
				Ok(observation) => {
					let judged = Judged {
						invariant: model.invariant(&observation),
						quiet: model.quiet(&observation),
						goal: model.goal(&observation),
					};
					if sequence.len() < depth {
						let mut out = Vec::new();
						model.events(sequence, &observation, &mut out);
						offers.insert(sequence.clone(), out);
					}
					oracle.accepted.insert(sequence.clone(), judged);
				}
				Err(Disabled) => {
					assert!(!sequence.is_empty(), "the empty history replays");
					oracle.refused.insert(sequence.clone());
				}
			}
		}
		for history in oracle.accepted.keys() {
			let extended = (0..ALPHABET).any(|event| oracle.accepted.contains_key(&[&history[..], &[event]].concat()));
			if history.len() < depth && !extended {
				oracle.terminals.insert(history.clone());
			}
		}
		oracle
	}

	fn deepest(&self) -> usize {
		self.accepted.keys().map(Vec::len).max().expect("the empty history")
	}

	fn shortest(&self, mut holds: impl FnMut(&Vec<u8>, &Judged) -> bool) -> Option<usize> {
		(self.accepted.iter())
			.filter(|(history, judged)| holds(history, judged))
			.map(|(history, _)| history.len())
			.min()
	}

	/// Whether `check` returned what the sequences say: a pass covering every accepted
	/// history, or a shortest broken invariant, else a shortest terminal history breaking its
	/// quiet rule, whose events a fresh replay breaks.
	fn expect_check<P: Probe>(&self, model: &P, got: &Result<Stats, Broken<u8>>) -> Result<(), String> {
		let invariant = self.shortest(|_, judged| judged.invariant.is_err());
		let quiet = self.shortest(|history, judged| self.terminals.contains(history) && judged.quiet.is_err());
		let want = match (invariant, quiet) {
			(None, None) => {
				let Ok(stats) = got else {
					return Err(format!("expected a pass, got {got:?}"));
				};
				let want = (self.accepted.len(), self.deepest(), self.refused.len());
				if (stats.distinct, stats.depth, stats.refused) != want {
					return Err(format!(
						"expected {want:?} histories, depth, and refusals, got {stats:?}"
					));
				}
				return Ok(());
			}
			(Some(invariant), quiet) if quiet.is_none_or(|quiet| invariant <= quiet) => (invariant, false),
			(_, Some(quiet)) => (quiet, true),
			(Some(_), None) => unreachable!("an invariant alone breaks first"),
		};
		let Err(broken) = got else {
			return Err(format!("expected a broken rule at {want:?}, got {got:?}"));
		};
		if broken.events.len() != want.0 {
			return Err(format!("not a shortest history: {broken:?}, want {want:?}"));
		}
		let breaks = match (model.replay(&broken.events), want.1) {
			(Ok(observation), true) => {
				model.quiet(&observation) == Err(broken.rule) && self.terminals.contains(&broken.events)
			}
			(Ok(observation), false) => model.invariant(&observation) == Err(broken.rule),
			(Err(Disabled), _) => false,
		};
		if !breaks || !self.accepted.contains_key(&broken.events) {
			return Err(format!("{broken:?} does not break its rule"));
		}
		Ok(())
	}

	/// Whether `find` returned a shortest history its goal holds of, or exhaustion once there
	/// is none.
	fn expect_find<P: Probe>(&self, model: &P, got: &Result<Vec<u8>, Unreached>) -> Result<(), String> {
		match (self.shortest(|_, judged| judged.goal), got) {
			(None, Err(Unreached { stats })) => {
				let want = (self.accepted.len(), self.deepest(), self.refused.len());
				if (stats.distinct, stats.depth, stats.refused) != want {
					return Err(format!(
						"expected {want:?} histories, depth, and refusals, got {stats:?}"
					));
				}
				Ok(())
			}
			(Some(len), Ok(events)) => {
				let holds = model.replay(events).is_ok_and(|observation| model.goal(&observation));
				if events.len() != len || !holds || !self.accepted.contains_key(events) {
					return Err(format!("{events:?} is not a shortest witness of {len} events"));
				}
				Ok(())
			}
			(want, got) => Err(format!("expected a witness of {want:?} events, got {got:?}")),
		}
	}

	/// How many times a search replays `history`: once, and again for its quiet rule where it
	/// is terminal and the search checks `quiet`.
	fn replays(&self, history: &[u8], quiet: bool) -> usize {
		1 + usize::from(quiet && self.terminals.contains(history))
	}

	/// Whether a search that covered every history replayed exactly the accepted and refused
	/// histories, each once, and the terminal ones once more where it checks `quiet`.
	fn expect_coverage(&self, log: &Log, quiet: bool) -> Result<(), String> {
		let mut errors = Vec::new();
		let accepted: BTreeSet<_> = (log.replays.iter())
			.filter(|(_, (_, ok))| *ok)
			.map(|(h, _)| h)
			.collect();
		let refused: BTreeSet<_> = (log.replays.iter())
			.filter(|(_, (_, ok))| !*ok)
			.map(|(h, _)| h)
			.collect();
		let missing: Vec<_> = (self.accepted.keys()).filter(|h| !accepted.contains(h)).collect();
		let extra: Vec<_> = accepted.iter().filter(|h| !self.accepted.contains_key(**h)).collect();
		let unrefused: Vec<_> = self.refused.iter().filter(|h| !refused.contains(h)).collect();
		let wrongly: Vec<_> = refused.iter().filter(|h| !self.refused.contains(**h)).collect();
		let twice: Vec<_> = (log.replays.iter())
			.filter(|(h, (n, _))| *n > self.replays(h, quiet))
			.map(|(h, _)| h)
			.collect();
		let once: Vec<_> = (log.replays.iter())
			.filter(|(h, (n, _))| *n < self.replays(h, quiet))
			.map(|(h, _)| h)
			.collect();
		for (what, list) in [
			("missing", format!("{missing:?}")),
			("extra", format!("{extra:?}")),
			("refusals not seen", format!("{unrefused:?}")),
			("refusals not expected", format!("{wrongly:?}")),
			("replayed twice", format!("{twice:?}")),
			("terminal not replayed again", format!("{once:?}")),
		] {
			if list != "[]" {
				errors.push(format!("{what}: {list}"));
			}
		}
		if errors.is_empty() {
			Ok(())
		} else {
			Err(errors.join("; "))
		}
	}
}

/// How a [`Graphed`] machine tells states apart.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Variant {
	/// By the full history: the exact graph equivalent of the history search.
	Exact,
	/// By observation, merging histories that observe the same.
	Merge,
	/// By the full history, but replaying it again to check the invariant.
	Twice,
}

/// A [`Probe`] as a graph machine whose state is the history, with the depth in its events
/// and quiet rule.
struct Graphed<P> {
	model: Rc<P>,
	depth: usize,
	variant: Variant,
	history: Vec<u8>,
	invariant: Result<(), &'static str>,
	quiet: Result<(), &'static str>,
	goal: bool,
	key: u64,
	offers: Vec<u8>,
}

impl<P: Probe> Graphed<P> {
	fn new(model: Rc<P>, depth: usize, variant: Variant) -> Self {
		let observation = model.replay(&[]).expect("the empty history replays");
		let mut root = Self {
			model,
			depth,
			variant,
			history: Vec::new(),
			invariant: Ok(()),
			quiet: Ok(()),
			goal: false,
			key: 0,
			offers: Vec::new(),
		};
		root.observe(&observation);
		root
	}

	fn observe(&mut self, observation: &P::Observation) {
		if self.variant != Variant::Twice {
			self.invariant = self.model.invariant(observation);
		}
		self.quiet = self.model.quiet(observation);
		self.goal = self.model.goal(observation);
		self.key = self.model.key(observation);
		self.offers.clear();
		if self.history.len() < self.depth {
			self.model.events(&self.history, observation, &mut self.offers);
		}
	}

	fn identity(&self) -> (Option<&[u8]>, u64) {
		match self.variant {
			Variant::Merge => (None, self.key),
			Variant::Exact | Variant::Twice => (Some(self.history.as_slice()), 0),
		}
	}
}

impl<P> Clone for Graphed<P> {
	fn clone(&self) -> Self {
		Self {
			model: Rc::clone(&self.model),
			history: self.history.clone(),
			offers: self.offers.clone(),
			..*self
		}
	}
}

impl<P: Probe> PartialEq for Graphed<P> {
	fn eq(&self, other: &Self) -> bool {
		self.identity() == other.identity()
	}
}

impl<P: Probe> Eq for Graphed<P> {}

impl<P: Probe> Hash for Graphed<P> {
	fn hash<H: Hasher>(&self, hasher: &mut H) {
		self.identity().hash(hasher);
	}
}

impl<P: Probe> Machine for Graphed<P> {
	type Event = u8;
	type Output = ();

	fn step(&mut self, event: u8, _: &mut Vec<()>) -> Result<(), Disabled> {
		self.history.push(event);
		match self.model.replay(&self.history) {
			Ok(observation) => {
				self.observe(&observation);
				Ok(())
			}
			Err(Disabled) => {
				self.history.pop();
				Err(Disabled)
			}
		}
	}

	fn invariant(&self) -> Result<(), &'static str> {
		match self.variant {
			Variant::Twice => {
				let observation = self.model.replay(&self.history).expect("an accepted history replays");
				self.model.invariant(&observation)
			}
			Variant::Exact | Variant::Merge => self.invariant,
		}
	}
}

impl<P: Probe> Explore for Graphed<P> {
	fn events(&self, out: &mut Vec<u8>) {
		out.extend_from_slice(&self.offers);
	}

	fn quiet(&self) -> Result<(), &'static str> {
		if self.history.len() < self.depth {
			self.quiet
		} else {
			Ok(())
		}
	}
}

/// A graph check of `model` as a [`Graphed`] machine, as `check` returns it.
fn graph_check<P: Probe>(model: P, depth: usize, variant: Variant) -> (Result<Stats, Broken<u8>>, Rc<RefCell<Log>>) {
	let (model, log) = Recorded::new(model);
	let result = match checker(Graphed::new(Rc::new(model), depth, variant)).exact().check() {
		Ok(stats) => Ok(stats),
		Err(Error::Violation(violation)) => Err(Broken {
			rule: violation.rule,
			events: violation.trace.events,
		}),
		Err(Error::Exceeded(_) | Error::Uncovered(_)) => unreachable!("unbounded without goals"),
	};
	(result, log)
}

fn graph_find<P: Probe>(model: P, depth: usize) -> Option<Vec<u8>> {
	let root = Graphed::new(Rc::new(model), depth, Variant::Exact);
	match checker(root).exact().find(|state, _| state.goal) {
		Ok(found) => found.map(|trace| trace.events),
		Err(_) => unreachable!("unbounded"),
	}
}

fn check<P: Probe>(model: P, depth: usize) -> (Result<Stats, Broken<u8>>, Log) {
	let (model, log) = Recorded::new(model);
	let result = history(model, depth).check().map_err(|error| match error {
		super::Error::Broken(e) => e,
		super::Error::Uncovered(_) => unreachable!(),
	});
	(
		result,
		Rc::try_unwrap(log).expect("the search dropped the model").into_inner(),
	)
}

fn find<P: Probe>(model: P, depth: usize) -> (Result<Vec<u8>, Unreached>, Log) {
	let (model, log) = Recorded::new(model);
	let result = history(model, depth).find(|model, observation| model.goal(observation));
	(
		result,
		Rc::try_unwrap(log).expect("the search dropped the model").into_inner(),
	)
}

const SEEDS: u64 = 1500;

/// What `check` returned, of which the graph checker counts the same: a pass's histories and
/// depth, or the broken rule and its history.
fn summary(result: &Result<Stats, Broken<u8>>) -> Result<(usize, usize), &Broken<u8>> {
	result.as_ref().map(|stats| (stats.distinct, stats.depth))
}

/// A label for the coverage tally.
fn kind(result: &Result<Stats, Broken<u8>>) -> String {
	match result {
		Ok(_) => "pass".to_string(),
		Err(broken) if broken.events.is_empty() => format!("{} at 0", broken.rule),
		Err(broken) => broken.rule.to_string(),
	}
}

/// Every small drawn model at every depth up to three: `check` and `find` report what the
/// enumeration of its sequences says, replay each history at most once (a terminal one twice
/// in `check`) and, when they cover every history, exactly the accepted and refused ones, and
/// agree exactly with the graph
/// checker on a machine keyed by the full history.
#[test]
fn verdicts_match_every_small_history() {
	let mut seen = BTreeMap::<String, usize>::new();
	for seed in 0..SEEDS {
		for depth in 0..=3 {
			let oracle = Oracle::new(&Tiny { seed }, depth);
			let context = || format!("seed {seed} depth {depth}: {oracle:?}");
			let tally = |seen: &mut BTreeMap<_, _>, kind: String| *seen.entry(kind).or_insert(0) += 1;
			if oracle.accepted.keys().any(|history| {
				let mut out = Vec::new();
				let obs = Tiny { seed }.replay(history).unwrap();
				Tiny { seed }.events(history, &obs, &mut out);
				history.len() < depth && out.iter().enumerate().any(|(i, e)| out[..i].contains(e))
			}) {
				tally(&mut seen, "repeated offer".to_string());
			}
			if !oracle.refused.is_empty() {
				tally(&mut seen, "refusal".to_string());
			}

			let (checked, log) = check(Tiny { seed }, depth);
			tally(&mut seen, kind(&checked));
			if checked.is_ok() && !oracle.terminals.is_empty() {
				tally(&mut seen, "quiet terminal".to_string());
			}
			let complete = checked.is_ok();
			let verdict = oracle.expect_check(&Tiny { seed }, &checked).and_then(|()| {
				if complete {
					oracle.expect_coverage(&log, true)?;
					if log.invariants != oracle.accepted.len() {
						return Err(format!("{} invariant checks", log.invariants));
					}
					if log.quiets != oracle.terminals.len() {
						return Err(format!("{} quiet checks", log.quiets));
					}
				} else if (log.replays.iter()).any(|(h, &(n, _))| n > oracle.replays(h, true)) {
					return Err("replayed twice".to_string());
				}
				Ok(())
			});
			if let Err(error) = verdict {
				panic!("check: {error}\n{}", context());
			}
			let (graph, _) = graph_check(Tiny { seed }, depth, Variant::Exact);
			assert_eq!(
				summary(&checked),
				summary(&graph),
				"the graph checker disagrees: {}",
				context()
			);

			let (recorded, calls) = Recorded::new(Tiny { seed });
			let covered = history(recorded, depth)
				.cover("goal", Probe::goal)
				.cover("empty", |_, _| true)
				.check();
			match (&checked, covered) {
				(Err(want), Err(super::Error::Broken(got))) => assert_eq!(want, &got),
				(Ok(stats), result) => {
					oracle.expect_coverage(&calls.borrow(), true).unwrap();
					let model = Tiny { seed };
					let expected = oracle
						.accepted
						.iter()
						.filter(|(_, j)| j.goal)
						.map(|(path, _)| path)
						.min_by_key(|path| {
							let positions: Vec<_> = path
								.iter()
								.enumerate()
								.map(|(i, e)| {
									let mut events = Vec::new();
									let obs = model.replay(&path[..i]).unwrap();
									model.events(&path[..i], &obs, &mut events);
									events.iter().position(|offered| offered == e).unwrap()
								})
								.collect();
							(path.len(), positions)
						});
					match (expected, result) {
						(Some(path), Ok(report)) => {
							assert_eq!(&report.stats, stats);
							assert_eq!(report.witness("goal"), Some(path));
							assert!(model.goal(&model.replay(path).unwrap()));
							assert!(report.witness("empty").unwrap().is_empty());
						}
						(None, Err(super::Error::Uncovered(e))) => {
							assert_eq!(&e.stats, stats);
							assert_eq!(e.missing, ["goal"]);
							assert_eq!(e.reached.len(), 1);
							assert!(e.reached[0].path.is_empty());
						}
						other => panic!("{other:?}"),
					}
				}
				other => panic!("{other:?}"),
			}
			let (found, log) = find(Tiny { seed }, depth);
			tally(
				&mut seen,
				match &found {
					Ok(events) if events.is_empty() => "found at 0".to_string(),
					Ok(_) => "found".to_string(),
					Err(_) => "unreached".to_string(),
				},
			);
			let verdict = oracle.expect_find(&Tiny { seed }, &found).and_then(|()| match &found {
				Err(_) => oracle.expect_coverage(&log, false),
				Ok(_) if log.replays.values().any(|&(n, _)| n > 1) => Err("replayed twice".to_string()),
				Ok(_) => Ok(()),
			});
			if let Err(error) = verdict {
				panic!("find: {error}\n{}", context());
			}
			assert_eq!((log.invariants, log.quiets), (0, 0), "find checks no rules");
			assert_eq!(
				found.ok(),
				graph_find(Tiny { seed }, depth),
				"the graph finder disagrees: {}",
				context()
			);
		}
	}
	for kind in [
		"pass",
		"Bad at 0",
		"Odd at 0",
		"Deadlock at 0",
		"Stuck at 0",
		"Bad",
		"Odd",
		"Deadlock",
		"Stuck",
		"quiet terminal",
		"found at 0",
		"found",
		"unreached",
		"repeated offer",
		"refusal",
	] {
		assert!(seen.get(kind).is_some_and(|&n| n >= 20), "{kind}: {seen:?}");
	}
}

/// The same comparisons fail a graph search that merges histories observing the same, and
/// one that replays a history again to check it, or replays a repeated offer.
#[test]
fn comparisons_catch_merged_and_rechecked_histories() {
	let (mut merged, mut passes) = (0, 0);
	for seed in 0..SEEDS {
		for depth in 1..=3 {
			let oracle = Oracle::new(&Tiny { seed }, depth);
			let (result, log) = graph_check(Tiny { seed }, depth, Variant::Merge);
			let caught = oracle
				.expect_check(&Tiny { seed }, &result)
				.and_then(|()| match result {
					Ok(_) => oracle.expect_coverage(&log.borrow(), false),
					Err(_) => Ok(()),
				});
			merged += usize::from(caught.is_err());

			let (result, log) = graph_check(Tiny { seed }, depth, Variant::Twice);
			if result.is_ok() {
				passes += 1;
				let caught = oracle
					.expect_coverage(&log.borrow(), false)
					.expect_err("a second replay is caught");
				assert!(caught.contains("replayed twice"), "{caught}");
			}
		}
	}
	assert!(merged >= 100, "merging went unnoticed: {merged}");
	assert!(passes >= 100, "{passes}");

	// The exact graph search replays an offer repeated under one history once each time.
	let (result, log) = graph_check(Offers, 1, Variant::Exact);
	assert!(result.is_ok());
	let caught = Oracle::new(&Offers, 1)
		.expect_coverage(&log.borrow(), false)
		.expect_err("caught");
	assert_eq!(caught, "replayed twice: [[0], [2]]");
}

/// Two histories observing the same, `[0]` and `[1]`, of which only the second leads to a
/// broken rule, at `[1, 2]`.
struct Fork;

/// The history's length, and whether it is `[1, 2]`.
struct Forked {
	len: usize,
	bad: bool,
}

impl History for Fork {
	type Event = u8;
	type Observation = Forked;

	fn events(&self, history: &[u8], _: &Forked, out: &mut Vec<u8>) {
		match history {
			[] => out.extend([0, 1]),
			[0] => out.push(0),
			[1] => out.push(2),
			_ => {}
		}
	}

	fn replay(&self, history: &[u8]) -> Result<Forked, Disabled> {
		Ok(Forked {
			len: history.len(),
			bad: history == [1, 2],
		})
	}

	fn invariant(&self, forked: &Forked) -> Result<(), &'static str> {
		if forked.bad { Err("Bad") } else { Ok(()) }
	}
}

impl Probe for Fork {
	fn goal(&self, forked: &Forked) -> bool {
		forked.bad
	}

	fn key(&self, forked: &Forked) -> u64 {
		forked.len as u64 * 2 + u64::from(forked.bad)
	}
}

#[test]
fn histories_observing_the_same_keep_their_own_futures() {
	let (result, _) = check(Fork, 2);
	assert_eq!(result.unwrap_err().events, [1, 2]);
	assert_eq!(find(Fork, 2).0, Ok(vec![1, 2]));
	let (graph, _) = graph_check(Fork, 2, Variant::Exact);
	assert_eq!(graph.unwrap_err().events, [1, 2]);

	// Merging `[1]` into `[0]` never extends it, so the rule goes unchecked.
	let (merged, _) = graph_check(Fork, 2, Variant::Merge);
	assert!(merged.is_ok());
	assert!(Oracle::new(&Fork, 2).expect_check(&Fork, &merged).is_err());
}

/// One level of offers, repeated and refused: `[2, 0, 2, 1, 0]`, refusing `0`.
struct Offers;

impl History for Offers {
	type Event = u8;
	type Observation = ();

	fn events(&self, _: &[u8], (): &(), out: &mut Vec<u8>) {
		out.extend([2, 0, 2, 1, 0]);
	}

	fn replay(&self, history: &[u8]) -> Result<(), Disabled> {
		if history == [0] { Err(Disabled) } else { Ok(()) }
	}
}

impl Probe for Offers {
	fn goal(&self, (): &()) -> bool {
		true
	}

	fn key(&self, (): &()) -> u64 {
		0
	}
}

#[test]
fn evaluates_a_repeated_offer_once_at_its_first_position() {
	let (result, log) = check(Offers, 1);
	let stats = result.unwrap();
	assert_eq!(
		(stats.distinct, stats.generated, stats.depth, stats.queue, stats.refused),
		(3, 2, 1, 1, 1)
	);
	let replays: Vec<_> = log.replays.into_iter().collect();
	assert_eq!(
		replays,
		[
			(vec![], (1, true)),
			(vec![0], (1, false)),
			(vec![1], (1, true)),
			(vec![2], (1, true))
		]
	);
	// The first history the goal holds of beyond the empty one is the first offered.
	let first = history(Offers, 1).find(|_, ()| true).unwrap();
	assert!(first.is_empty());
	struct Deeper(Offers);
	impl History for Deeper {
		type Event = u8;
		type Observation = usize;

		fn events(&self, history: &[u8], _: &usize, out: &mut Vec<u8>) {
			self.0.events(history, &(), out);
		}

		fn replay(&self, history: &[u8]) -> Result<usize, Disabled> {
			self.0.replay(history).map(|()| history.len())
		}
	}
	assert_eq!(history(Deeper(Offers), 1).find(|_, len| *len == 1), Ok(vec![2]));
}

/// Three histories of one event: `[0]` leads to a broken rule, `[1]` refuses its first offer
/// and accepts its second, and `[2]` deadlocks where `deadlock` is set.
struct Level {
	deadlock: bool,
}

impl History for Level {
	type Event = u8;
	type Observation = bool;

	fn events(&self, history: &[u8], _: &bool, out: &mut Vec<u8>) {
		match history {
			[] => out.extend([0, 1, 2]),
			[0] => out.extend([5, 6]),
			[1] => out.extend([3, 4, 7]),
			[2] => out.push(8),
			_ => {}
		}
	}

	fn replay(&self, history: &[u8]) -> Result<bool, Disabled> {
		match history {
			[1, 3] => Err(Disabled),
			[2, 8] if self.deadlock => Err(Disabled),
			_ => Ok(history == [0, 5]),
		}
	}

	fn invariant(&self, bad: &bool) -> Result<(), &'static str> {
		if *bad { Err("Bad") } else { Ok(()) }
	}
}

impl Probe for Level {
	fn goal(&self, bad: &bool) -> bool {
		*bad
	}

	fn key(&self, _: &bool) -> u64 {
		0
	}
}

/// Once a child breaks a rule, each later history of its parent's level is offered events
/// only until one is accepted, which shows it is not a deadlock: a shorter deadlock still wins.
#[test]
fn a_shorter_deadlock_later_in_the_level_wins() {
	let (result, log) = check(Level { deadlock: true }, 2);
	assert_eq!(
		result,
		Err(Broken {
			rule: "Deadlock",
			events: vec![2]
		})
	);
	let replayed: Vec<_> = log.replays.keys().cloned().collect();
	// Neither `[0, 6]` nor `[1, 7]` is replayed.
	let want: [&[u8]; 8] = [&[], &[0], &[0, 5], &[1], &[1, 3], &[1, 4], &[2], &[2, 8]];
	assert_eq!(replayed, want);
	assert_eq!(graph_check(Level { deadlock: true }, 2, Variant::Exact).0, result);

	let (result, log) = check(Level { deadlock: false }, 2);
	assert_eq!(
		result,
		Err(Broken {
			rule: "Bad",
			events: vec![0, 5]
		})
	);
	assert_eq!(log.replays.len(), 8);
	assert_eq!(graph_check(Level { deadlock: false }, 2, Variant::Exact).0, result);
	// One event short of the broken rule, the search passes.
	assert!(check(Level { deadlock: false }, 1).0.is_ok());
}

#[test]
fn checks_the_empty_history_at_depth_zero() {
	let (result, log) = check(Offers, 0);
	let stats = result.unwrap();
	assert_eq!(
		(stats.distinct, stats.generated, stats.depth, stats.queue),
		(1, 0, 0, 0)
	);
	assert_eq!(log.replays.len(), 1);
	assert_eq!(history(Offers, 0).find(|_, ()| true), Ok(vec![]));

	struct Broke;
	impl History for Broke {
		type Event = u8;
		type Observation = ();

		fn events(&self, _: &[u8], (): &(), _: &mut Vec<u8>) {
			unreachable!("nothing is extended at depth zero");
		}

		fn replay(&self, _: &[u8]) -> Result<(), Disabled> {
			Ok(())
		}

		fn invariant(&self, (): &()) -> Result<(), &'static str> {
			Err("Never")
		}
	}
	assert_eq!(
		history(Broke, 0).check(),
		Err(super::Error::Broken(Broken {
			rule: "Never",
			events: vec![]
		}))
	);
	let unreached = history(Broke, 0).find(|_, ()| false).unwrap_err();
	assert_eq!(unreached.stats.distinct, 1);
}

#[test]
#[should_panic(expected = "the empty history is disabled")]
fn panics_where_the_empty_history_is_disabled() {
	struct Never;
	impl History for Never {
		type Event = u8;
		type Observation = ();

		fn events(&self, _: &[u8], (): &(), _: &mut Vec<u8>) {}

		fn replay(&self, _: &[u8]) -> Result<(), Disabled> {
			Err(Disabled)
		}
	}
	let _ = history(Never, 1).check();
}

/// A counter its model caps at `limit`, whose increments never check it.
struct Counter {
	limit: usize,
}

impl History for Counter {
	type Event = ();
	type Observation = usize;

	fn events(&self, _: &[()], _: &usize, out: &mut Vec<()>) {
		out.push(());
	}

	fn replay(&self, history: &[()]) -> Result<usize, Disabled> {
		Ok(history.len())
	}

	fn invariant(&self, count: &usize) -> Result<(), &'static str> {
		if *count > self.limit {
			Err("AtMostLimit")
		} else {
			Ok(())
		}
	}
}

/// A goal reads the model's own configuration to witness a broken rule, and the search goes
/// on past one.
#[test]
fn find_witnesses_a_broken_rule_and_goes_past_it() {
	let broken = history(Counter { limit: 2 }, 5)
		.find(|model, count| model.invariant(count) == Err("AtMostLimit"))
		.unwrap();
	assert_eq!(broken.len(), 3);
	assert_eq!(
		history(Counter { limit: 2 }, 5)
			.find(|_, count| *count == 5)
			.unwrap()
			.len(),
		5
	);
	let unreached = history(Counter { limit: 2 }, 5)
		.find(|_, count| *count == 6)
		.unwrap_err();
	assert_eq!((unreached.stats.distinct, unreached.stats.depth), (6, 5));
	assert_eq!(
		unreached.to_string(),
		"no history reaches the goal: checked 6 histories, the longest of 5 events"
	);

	let broken = history(Counter { limit: 2 }, 5).check().unwrap_err();
	assert_eq!(broken.to_string(), "AtMostLimit broken after 3 events: [(), (), ()]");
	let error: Box<dyn std::error::Error> = Box::new(broken);
	assert!(error.to_string().starts_with("AtMostLimit"));
}

/// Terminal histories `[0]`, `[2]`, and `[1, 2]` under offers `[] -> [0, 1, 2]` and
/// `[1] -> [2]`, whose quiet rule passes unless a flag breaks it, beside an invariant broken at
/// `[2]` or `[1, 2]`.
#[derive(Clone, Copy, Default)]
struct Ends {
	/// `[0]` breaks its quiet rule.
	stuck: bool,
	/// `[2]` breaks the invariant.
	bad_two: bool,
	/// `[1, 2]` breaks the invariant.
	bad_deep: bool,
	/// `[2]` breaks its quiet rule.
	unfinished: bool,
}

impl History for Ends {
	type Event = u8;
	type Observation = Vec<u8>;

	fn events(&self, history: &[u8], _: &Vec<u8>, out: &mut Vec<u8>) {
		match history {
			[] => out.extend([0, 1, 2]),
			[1] => out.push(2),
			_ => {}
		}
	}

	fn replay(&self, history: &[u8]) -> Result<Vec<u8>, Disabled> {
		Ok(history.to_vec())
	}

	fn invariant(&self, history: &Vec<u8>) -> Result<(), &'static str> {
		match history.as_slice() {
			[2] if self.bad_two => Err("Bad"),
			[1, 2] if self.bad_deep => Err("Bad"),
			_ => Ok(()),
		}
	}

	fn quiet(&self, history: &Vec<u8>) -> Result<(), &'static str> {
		match history.as_slice() {
			[0] if self.stuck => Err("Stuck"),
			[2] if self.unfinished => Err("Unfinished"),
			_ => Ok(()),
		}
	}
}

impl Probe for Ends {
	fn goal(&self, _: &Vec<u8>) -> bool {
		false
	}

	fn key(&self, history: &Vec<u8>) -> u64 {
		history.iter().fold(1, |key, &event| key * 4 + u64::from(event))
	}
}

/// Accepted terminal histories end the search nowhere, each paying one extra replay; a broken
/// quiet rule names its own rule; and of the shortest, an invariant beats a quiet rule, which
/// beats any longer broken rule. Each verdict matches the oracle and the graph checker.
#[test]
fn quiet_terminal_histories() {
	let cases = [
		(Ends::default(), Ok((5, 2))),
		(
			Ends {
				stuck: true,
				..Ends::default()
			},
			Err(("Stuck", vec![0])),
		),
		(
			Ends {
				unfinished: true,
				bad_deep: true,
				..Ends::default()
			},
			Err(("Unfinished", vec![2])),
		),
		(
			Ends {
				stuck: true,
				bad_two: true,
				..Ends::default()
			},
			Err(("Bad", vec![2])),
		),
		(
			Ends {
				bad_deep: true,
				..Ends::default()
			},
			Err(("Bad", vec![1, 2])),
		),
	];
	for (index, (model, want)) in cases.into_iter().enumerate() {
		let oracle = Oracle::new(&model, 2);
		let (got, log) = check(model, 2);
		assert_eq!(oracle.expect_check(&model, &got), Ok(()), "case {index}");
		assert_eq!(
			summary(&got).map_err(|broken| (broken.rule, broken.events.clone())),
			want,
			"case {index}"
		);
		assert_eq!(
			summary(&graph_check(model, 2, Variant::Exact).0),
			summary(&got),
			"case {index}"
		);
		if got.is_ok() {
			assert_eq!(oracle.expect_coverage(&log, true), Ok(()));
			// Only the terminal histories shorter than the depth are replayed again.
			assert_eq!(log.replays[&vec![0]].0, 2);
			assert_eq!(log.replays[&vec![1, 2]].0, 1);
			assert_eq!(log.quiets, 2);
		}
	}
}

/// A terminal witness counts only if the rules pass, even with another goal missing.
#[test]
fn covered_terminal_histories() {
	fn search(model: Ends, terminal: &[u8]) -> Histories<Ends, crate::HistoryGoals<'_, Ends>> {
		history(model, 2).cover("end", move |_, path| path == terminal)
	}

	for stuck in [false, true] {
		let model = Ends {
			stuck,
			..Ends::default()
		};
		let oracle = Oracle::new(&model, 2);
		let terminal = vec![0];
		assert!(oracle.terminals.contains(&terminal));
		let covered = search(model, &terminal).check();
		let missing = search(model, &terminal).cover("missing", |_, _| false).check();
		match oracle.accepted[&terminal].quiet {
			Ok(()) => {
				assert_eq!(covered.unwrap().witness("end"), Some(&terminal));
				let Err(super::Error::Uncovered(report)) = missing else {
					panic!("{missing:?}")
				};
				assert_eq!(report.missing, ["missing"]);
				assert_eq!(report.reached[0].path, terminal);
			}
			Err(rule) => {
				let broken = super::Error::Broken(Broken { rule, events: terminal });
				assert_eq!(covered.unwrap_err(), broken);
				assert_eq!(missing.unwrap_err(), broken);
			}
		}
	}
}

/// A root no event extends is terminal below any positive depth, and never at depth zero.
#[test]
fn quiet_root_history() {
	struct Root(Result<(), &'static str>);
	impl History for Root {
		type Event = u8;
		type Observation = ();

		fn events(&self, _: &[u8], (): &(), _: &mut Vec<u8>) {}

		fn replay(&self, _: &[u8]) -> Result<(), Disabled> {
			Ok(())
		}

		fn quiet(&self, (): &()) -> Result<(), &'static str> {
			self.0
		}
	}
	impl Probe for Root {
		fn goal(&self, (): &()) -> bool {
			false
		}

		fn key(&self, (): &()) -> u64 {
			0
		}
	}

	let (got, log) = check(Root(Ok(())), 3);
	assert_eq!(got.map(|stats| (stats.distinct, stats.depth)), Ok((1, 0)));
	assert_eq!((log.replays[&vec![]].0, log.quiets), (2, 1));
	let broken = Err(Broken {
		rule: "Empty",
		events: vec![],
	});
	assert_eq!(check(Root(Err("Empty")), 1).0, broken);
	assert_eq!(graph_check(Root(Err("Empty")), 1, Variant::Exact).0, broken);

	let (got, log) = check(Root(Err("Empty")), 0);
	assert!(got.is_ok());
	assert_eq!((log.replays[&vec![]].0, log.quiets), (1, 0));
	assert!(graph_check(Root(Err("Empty")), 0, Variant::Exact).0.is_ok());
}

#[test]
#[should_panic(expected = "duplicate coverage goal")]
fn duplicate_goals_fail_at_registration() {
	let _ = history(Counter { limit: 2 }, 1)
		.cover("same", |_, _| true)
		.cover("same", |_, _| false);
}

#[test]
fn error_accessors_distinguish_broken_rules_from_uncovered_goals() {
	// Broken rule: `broken`, `into_broken`, and `rule` return the broken rule and history.
	let err = history(Fork, 2).check().unwrap_err();
	assert_eq!(err.rule(), Some("Bad"));
	assert_ne!(err.rule(), Some("Other"));
	assert_eq!(err.broken().unwrap().rule, "Bad");
	assert_eq!(err.broken().unwrap().events, [1, 2]);
	let owned = err.into_broken().unwrap();
	assert_eq!(owned.rule, "Bad");
	assert_eq!(owned.events, [1, 2]);

	// Passing check: negative control sees no broken rule.
	let ok = history(Fork, 1).check();
	assert_eq!(ok.as_ref().err().and_then(super::Error::rule), None);

	// Uncovered goals: not a broken rule, so accessors return `None`.
	let uncovered = history(Fork, 1).cover("never", |_, _| false).check().unwrap_err();
	assert!(matches!(uncovered, super::Error::Uncovered(_)));
	assert_eq!(uncovered.rule(), None);
	assert!(uncovered.broken().is_none());
	assert!(uncovered.into_broken().is_none());
}

/// Each `History::events` call receives an empty buffer isolated from sibling histories: sorting
/// or mutating `out` in place must not reorder or corrupt earlier siblings' offers.
#[test]
fn events_buffer_is_isolated_between_siblings() {
	struct Sorting;
	impl History for Sorting {
		type Event = u8;
		type Observation = Vec<u8>;

		fn events(&self, _: &[u8], _: &Vec<u8>, out: &mut Vec<u8>) {
			assert!(out.is_empty(), "events buffer must start empty");
			out.extend([2, 1]);
			out.sort_unstable();
		}

		fn replay(&self, history: &[u8]) -> Result<Vec<u8>, Disabled> {
			Ok(history.to_vec())
		}

		fn invariant(&self, path: &Vec<u8>) -> Result<(), &'static str> {
			if path == &[1, 2] { Err("Crossed") } else { Ok(()) }
		}
	}

	let plain = history(Sorting, 2).check().unwrap_err();
	let audited = history(Sorting, 2).audit().check().unwrap_err();
	assert_eq!(plain, audited);
	assert_eq!(plain.rule(), Some("Crossed"));
	assert_eq!(plain.broken().unwrap().events, [1, 2]);
}
