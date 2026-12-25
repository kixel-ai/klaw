//! The history search checked two independent ways: against a brute-force enumeration of
//! every event sequence over a small alphabet, and against the graph checker on a machine
//! whose state is the full history. Graph machines that merge equal observations or check a
//! history twice show the comparisons catch both.

use std::any::Any;
use std::collections::{BTreeMap, BTreeSet};
use std::hash::{Hash, Hasher};
use std::num::NonZeroUsize;
use std::panic::{AssertUnwindSafe, catch_unwind, panic_any};
use std::rc::Rc;
use std::sync::{Arc, Condvar, Mutex};

use super::*;
use crate::tests::{SHARDS, shards};
use crate::{Bound, Machine, Step, Uncovered, checker};

type Broken = Violation<Vec<u8>>;

/// A violation without counts, whose kind the tests' rules name.
fn broken(rule: &'static str, events: Vec<u8>) -> Broken {
	let kind = match rule {
		"Mid" | "Later" | "First" => ViolationKind::StepRule,
		"Bad" | "Odd" | "Never" => ViolationKind::Invariant,
		"Deadlock" | "Stuck" | "Empty" | "Unfinished" => ViolationKind::Quiet,
		_ => unreachable!("{rule}"),
	};
	Violation {
		rule,
		kind,
		path: Counterexample::Trace(events),
		stats: None,
	}
}

/// `violation` less the counts a search must give it.
fn bare(violation: Broken) -> Broken {
	assert!(violation.stats.is_some());
	Violation {
		stats: None,
		..violation
	}
}

/// `error`, if a [`Violation`], less its counts.
fn uncounted(error: Error<Vec<u8>>) -> Error<Vec<u8>> {
	match error {
		Error::Violation(violation) => Error::Violation(Box::new(bare(*violation))),
		error => error,
	}
}

/// A history model the tests can also ask for a goal, and for a key a broken checker would
/// merge equal observations by.
trait Probe: History<Event = u8> {
	/// Whether the goal holds of a history observing this.
	fn goal(&self, observation: &Self::Observation) -> bool;

	fn key(&self, observation: &Self::Observation) -> u64;
}

/// What a fresh replay of `history` observes, and the replay rule or invariant it breaks.
fn judge<P: Probe>(model: &P, history: &[u8]) -> Result<(P::Observation, Result<(), &'static str>), Disabled> {
	let mut cx = ReplayCx::default();
	let observation = model.replay(history, &mut cx)?;
	let rule = cx.broken().map_or_else(|| model.invariant(&observation), Err);
	Ok((observation, rule))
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

	fn replay(&self, history: &[u8], cx: &mut ReplayCx) -> Result<Seen, Disabled> {
		if !history.is_empty() && draw(self.seed, history, 20).is_multiple_of(3) {
			return Err(Disabled);
		}
		cx.require(!draw(self.seed, history, 36).is_multiple_of(13), "Mid");
		cx.require(
			!draw(self.seed, history, 37).is_multiple_of(5) || cx.broken().is_none(),
			"Later",
		);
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
#[derive(Debug, Default, PartialEq, Eq)]
struct Log {
	/// Each history replayed, how many times, and whether it was accepted.
	replays: BTreeMap<Vec<u8>, (usize, bool)>,
	/// `invariant` calls.
	invariants: usize,
	/// `quiet` calls.
	quiets: usize,
	/// `goal` calls.
	goals: usize,
}

/// `model`, logging every replay and invariant check into a log the test keeps.
struct Recorded<P> {
	model: P,
	log: Arc<Mutex<Log>>,
}

impl<P: Probe> Recorded<P> {
	fn new(model: P) -> (Self, Arc<Mutex<Log>>) {
		let log = Arc::default();
		(
			Self {
				model,
				log: Arc::clone(&log),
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

	fn replay(&self, history: &[u8], cx: &mut ReplayCx) -> Result<P::Observation, Disabled> {
		let result = self.model.replay(history, cx);
		let mut log = self.log.lock().unwrap();
		log.replays.entry(history.to_vec()).or_insert((0, result.is_ok())).0 += 1;
		result
	}

	fn invariant(&self, observation: &P::Observation) -> Result<(), &'static str> {
		self.log.lock().unwrap().invariants += 1;
		self.model.invariant(observation)
	}

	fn quiet(&self, observation: &P::Observation) -> Result<(), &'static str> {
		self.log.lock().unwrap().quiets += 1;
		self.model.quiet(observation)
	}
}

impl<P: Probe> Probe for Recorded<P> {
	fn goal(&self, observation: &P::Observation) -> bool {
		self.log.lock().unwrap().goals += 1;
		self.model.goal(observation)
	}

	fn key(&self, observation: &P::Observation) -> u64 {
		self.model.key(observation)
	}
}

/// What a fresh replay says of an accepted history.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Judged {
	/// The replay rule or invariant broken.
	invariant: Result<(), &'static str>,
	quiet: Result<(), &'static str>,
	goal: bool,
}

/// What a check returns, then `find` and `find_quiet`.
type Bounded = (
	Result<Stats, Error<Vec<u8>>>,
	[Result<Option<Vec<u8>>, Box<Exceeded<Vec<u8>>>>; 2],
);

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
	/// The events each accepted history shorter than the depth offers, in order.
	offers: BTreeMap<Vec<u8>, Vec<u8>>,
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
		let mut oracle = Self {
			accepted: BTreeMap::new(),
			refused: BTreeSet::new(),
			terminals: BTreeSet::new(),
			offers: BTreeMap::new(),
		};
		for sequence in &sequences {
			// Sequences are enumerated shortest first, so every prefix is already checked.
			let offered = sequence
				.split_last()
				.is_none_or(|(&event, prefix)| oracle.offers.get(prefix).is_some_and(|list| list.contains(&event)));
			if !offered {
				continue;
			}
			match judge(model, sequence) {
				Ok((observation, invariant)) => {
					let judged = Judged {
						invariant,
						quiet: model.quiet(&observation),
						goal: model.goal(&observation),
					};
					if sequence.len() < depth {
						let mut out = Vec::new();
						model.events(sequence, &observation, &mut out);
						oracle.offers.insert(sequence.clone(), out);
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

	/// Whether the goal holds of an accepted history, which must be terminal if `quiet`.
	fn goal(&self, history: &[u8], quiet: bool) -> bool {
		self.accepted[history].goal && (!quiet || self.terminals.contains(history))
	}

	/// The first shortest accepted history `holds` of, in the order histories are offered.
	fn witness(&self, holds: impl Fn(&[u8]) -> bool) -> Option<&Vec<u8>> {
		(self.accepted.keys())
			.filter(|history| holds(history))
			.min_by_key(|history| {
				let positions: Vec<_> = (0..history.len())
					.map(|i| self.offers[&history[..i]].iter().position(|&e| e == history[i]))
					.collect();
				(history.len(), positions)
			})
	}

	/// The counts a search covering every history reports, but its widest level.
	fn counts(&self, stats: &Stats) -> Result<(), String> {
		let want = (
			self.accepted.len(),
			self.deepest(),
			self.refused.len(),
			self.terminals.len(),
		);
		if (stats.distinct, stats.depth, stats.refused, stats.quiet) != want {
			return Err(format!(
				"expected {want:?} histories, depth, refusals, and quiet histories, got {stats:?}"
			));
		}
		Ok(())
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
	fn expect_check<P: Probe>(&self, model: &P, got: &Result<Stats, Broken>) -> Result<(), String> {
		let invariant = self.shortest(|_, judged| judged.invariant.is_err());
		let quiet = self.shortest(|history, judged| self.terminals.contains(history) && judged.quiet.is_err());
		let want = match (invariant, quiet) {
			(None, None) => {
				let Ok(stats) = got else {
					return Err(format!("expected a pass, got {got:?}"));
				};
				return self.counts(stats);
			}
			(Some(invariant), quiet) if quiet.is_none_or(|quiet| invariant <= quiet) => (invariant, false),
			(_, Some(quiet)) => (quiet, true),
			(Some(_), None) => unreachable!("an invariant alone breaks first"),
		};
		let Err(broken) = got else {
			return Err(format!("expected a broken rule at {want:?}, got {got:?}"));
		};
		if broken.trace().len() != want.0 {
			return Err(format!("not a shortest history: {broken:?}, want {want:?}"));
		}
		let breaks = match (judge(model, broken.trace()), want.1) {
			(Ok((observation, _)), true) => {
				model.quiet(&observation) == Err(broken.rule) && self.terminals.contains(broken.trace())
			}
			(Ok((_, invariant)), false) => invariant == Err(broken.rule),
			(Err(Disabled), _) => false,
		};
		if !breaks || !self.accepted.contains_key(broken.trace()) {
			return Err(format!("{broken:?} does not break its rule"));
		}
		Ok(())
	}

	/// What a check, and `find` and `find_quiet` of the goal, return under `max_depth(bound)`, where this
	/// enumerates one event more, so a history past the bound shows what it cuts off.
	fn max_depth(&self, bound: usize) -> Bounded {
		let within = |history: &[u8]| history.len() <= bound;
		let parents: BTreeSet<_> = (self.accepted.keys())
			.filter(|history| !within(history))
			.map(|history| &history[..bound])
			.collect();
		// Past the bound, a history's offers are replayed only until one is accepted.
		let refused = (self.refused.iter())
			.filter(|history| {
				let (last, parent) = history.split_last().expect("the empty history replays");
				let offers = &self.offers[parent];
				let accepted = |event: &u8| self.accepted.contains_key(&[parent, &[*event]].concat());
				within(history)
					|| offers
						.iter()
						.position(accepted)
						.is_none_or(|first| !offers[first..].contains(last) || offers[..first].contains(last))
			})
			.count();
		let distinct = self.accepted.keys().filter(|history| within(history)).count();
		let stats = Stats {
			distinct,
			generated: distinct - 1 + parents.len(),
			depth: self.deepest().min(bound),
			queue: 0,
			refused,
			quiet: self.terminals.len(),
		};
		let past = self.witness(|history| !within(history)).map(|events| {
			Box::new(Exceeded {
				bound: Bound::Depth(bound),
				stats,
				levels: (0..=bound)
					.map(|length| self.accepted.keys().filter(|history| history.len() == length).count())
					.collect(),
				trace: events.clone(),
			})
		});
		let invariant = self.witness(|history| within(history) && self.accepted[history].invariant.is_err());
		let quiet = self.witness(|history| self.terminals.contains(history) && self.accepted[history].quiet.is_err());
		let first = match (invariant, quiet) {
			(Some(invariant), quiet) if quiet.is_none_or(|quiet| invariant.len() <= quiet.len()) => {
				Some((invariant, self.accepted[invariant].invariant))
			}
			(_, quiet) => quiet.map(|quiet| (quiet, self.accepted[quiet].quiet)),
		};
		let checked = match (first, &past) {
			(Some((events, rule)), _) => Err(Error::Violation(Box::new(broken(rule.unwrap_err(), events.clone())))),
			(None, Some(past)) => Err(Error::Exceeded(past.clone())),
			(None, None) => Ok(stats),
		};
		let found = [false, true].map(|quiet| {
			match (
				self.witness(|history| within(history) && self.goal(history, quiet)),
				&past,
			) {
				(Some(events), _) => Ok(Some(events.clone())),
				(None, Some(past)) => Err(past.clone()),
				(None, None) => Ok(None),
			}
		});
		(checked, found)
	}

	/// How many times a search replays `history`: once, and again for its quiet rule where it
	/// is terminal and the search asks about that, as `check` and `find_quiet` do.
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
		let (observation, invariant) = judge(&*model, &[]).expect("the empty history replays");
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
		root.observe(&observation, invariant);
		root
	}

	fn observe(&mut self, observation: &P::Observation, invariant: Result<(), &'static str>) {
		if self.variant != Variant::Twice {
			self.invariant = invariant;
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

	fn step(&self, event: u8, cx: &mut Step<'_, Self>) -> Result<(), Disabled> {
		let mut next = self.clone();
		next.history.push(event);
		let (observation, invariant) = judge(&*self.model, &next.history)?;
		next.observe(&observation, invariant);
		cx.replace(next);
		Ok(())
	}

	fn invariant(&self) -> Result<(), &'static str> {
		match self.variant {
			Variant::Twice => {
				judge(&*self.model, &self.history)
					.expect("an accepted history replays")
					.1
			}
			Variant::Exact | Variant::Merge => self.invariant,
		}
	}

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
fn graph_check<P: Probe>(model: P, depth: usize, variant: Variant) -> (Result<Stats, Broken>, Arc<Mutex<Log>>) {
	let (model, log) = Recorded::new(model);
	let result = match checker(Graphed::new(Rc::new(model), depth, variant)).check() {
		Ok(report) => Ok(report.stats),
		Err(Error::Violation(violation)) => Err(broken(violation.rule, violation.trace().events.clone())),
		Err(Error::Exceeded(_) | Error::Uncovered(_)) => unreachable!("unbounded without goals"),
	};
	(result, log)
}

fn graph_find<P: Probe>(model: P, depth: usize, quiet: bool) -> Option<Vec<u8>> {
	let search = checker(Graphed::new(Rc::new(model), depth, Variant::Exact));
	let found = if quiet {
		// The graph checker calls a history at the depth quiet, where the history search does not.
		search.find_quiet(|state| state.goal && state.history.len() < depth)
	} else {
		search.find(|state| state.goal)
	};
	match found {
		Ok(found) => found.map(|trace| trace.events),
		Err(_) => unreachable!("unbounded"),
	}
}

fn unwrap_log(log: Arc<Mutex<Log>>) -> Log {
	let log = Arc::into_inner(log).expect("the search dropped the model");
	log.into_inner().unwrap()
}

fn check<P: Probe>(model: P, depth: usize) -> (Result<Stats, Broken>, Log) {
	let (model, log) = Recorded::new(model);
	let result = history(model).up_to(depth).check().map(|report| report.stats);
	let result = result.map_err(|error| match error {
		Error::Violation(violation) => *violation,
		Error::Exceeded(_) | Error::Uncovered(_) => unreachable!("cut off at the depth without goals"),
	});
	(result, unwrap_log(log))
}

fn find<P: Probe>(model: P, depth: usize, quiet: bool) -> (Option<Vec<u8>>, Log) {
	let (model, log) = Recorded::new(model);
	let search = history(model).up_to(depth);
	let result = if quiet {
		search.find_quiet(Probe::goal)
	} else {
		search.find(Probe::goal)
	};
	(result.expect("cut off at the depth"), unwrap_log(log))
}

const SEEDS: u64 = 1500;

/// What `check` returned, of which the graph checker counts the same: a pass's histories and
/// depth, or the broken rule and its history.
fn summary(result: &Result<Stats, Broken>) -> Result<(usize, usize), &Broken> {
	result.as_ref().map(|stats| (stats.distinct, stats.depth))
}

/// A label for the coverage tally.
fn kind(result: &Result<Stats, Broken>) -> String {
	match result {
		Ok(_) => "pass".to_string(),
		Err(broken) if broken.trace().is_empty() => format!("{} at 0", broken.rule),
		Err(broken) => broken.rule.to_string(),
	}
}

/// Every small drawn model at every depth up to three: `check` and `find` report what the
/// enumeration of its sequences says, replay each history at most once (a terminal one
/// twice) and, when they cover every history, exactly the accepted and refused ones, and agree
/// exactly with the graph checker on a machine keyed by the full history.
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
				let obs = judge(&Tiny { seed }, history).unwrap().0;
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
				summary(&checked.clone().map_err(bare)),
				summary(&graph),
				"the graph checker disagrees: {}",
				context()
			);

			let (recorded, calls) = Recorded::new(Tiny { seed });
			let covered = history(recorded)
				.up_to(depth)
				.cover("goal", Probe::goal)
				.cover("empty", |_, _| true)
				.cover_quiet("quiet", |_, _| true)
				.cover_quiet("quiet goal", Probe::goal)
				.check();
			match (&checked, covered) {
				(Err(want), Err(Error::Violation(got))) => assert_eq!(*want, *got),
				(Ok(stats), result) => {
					oracle.expect_coverage(&calls.lock().unwrap(), true).unwrap();
					// Each goal is asked at most once of each history it applies to.
					let most = oracle.accepted.len() + oracle.terminals.len();
					assert!(calls.lock().unwrap().goals <= most, "{}", context());
					let goal = oracle.witness(|history| oracle.goal(history, false));
					let quiet_goal = oracle.witness(|history| oracle.goal(history, true));
					let quiet = oracle.witness(|history| oracle.terminals.contains(history));
					if quiet.is_some_and(|history| !history.is_empty()) {
						tally(&mut seen, "quiet witness".to_string());
					}
					let empty = Vec::new();
					let want = [
						("goal", goal),
						("empty", Some(&empty)),
						("quiet", quiet),
						("quiet goal", quiet_goal),
					];
					match result {
						Ok(report) => {
							tally(&mut seen, "covered".to_string());
							assert_eq!(&report.stats, stats, "{}", context());
							let got = report.witnesses().iter().map(|w| (w.name, Some(&w.path)));
							assert!(got.eq(want), "{:?} {}", report.witnesses(), context());
						}
						Err(Error::Uncovered(e)) => {
							tally(&mut seen, "uncovered".to_string());
							assert_eq!(&e.stats, stats, "{}", context());
							let reached = e.reached.iter().map(|goal| (goal.name, goal.depth));
							let want_reached = want
								.iter()
								.filter_map(|(name, path)| Some((*name, path.as_ref()?.len())));
							assert!(reached.eq(want_reached), "{e:?} {}", context());
							let missing = want.iter().filter(|(_, path)| path.is_none()).map(|(name, _)| *name);
							assert!(e.missing.iter().copied().eq(missing), "{e:?} {}", context());
						}
						other => panic!("{other:?}"),
					}
				}
				other => panic!("{other:?}"),
			}
			for quiet in [false, true] {
				let (found, log) = find(Tiny { seed }, depth, quiet);
				let kind = match &found {
					Some(events) if events.is_empty() => "found at 0",
					Some(_) => "found",
					None => "unreached",
				};
				tally(&mut seen, format!("{kind}{}", if quiet { " quiet" } else { "" }));
				let asked = if quiet {
					&oracle.terminals.len()
				} else {
					&oracle.accepted.len()
				};
				assert_eq!(
					found.as_ref(),
					oracle.witness(|history| oracle.goal(history, quiet)),
					"quiet {quiet} {}",
					context()
				);
				let verdict = match &found {
					None if log.goals != *asked => Err(format!("asked the goal {} times, not {asked}", log.goals)),
					None => oracle.expect_coverage(&log, quiet),
					Some(_) if (log.replays.iter()).any(|(h, &(n, _))| n > oracle.replays(h, quiet)) => {
						Err("replayed twice".to_string())
					}
					Some(_) if log.goals > *asked => Err("asked twice".to_string()),
					Some(_) => Ok(()),
				};
				if let Err(error) = verdict {
					panic!("find quiet {quiet}: {error}\n{}", context());
				}
				assert_eq!((log.invariants, log.quiets), (0, 0), "find checks no rules");
				assert_eq!(
					found,
					graph_find(Tiny { seed }, depth, quiet),
					"the graph finder disagrees: {}",
					context()
				);
			}
		}
	}
	for kind in [
		"pass",
		"Mid at 0",
		"Mid",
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
		"found at 0 quiet",
		"found quiet",
		"unreached quiet",
		"quiet witness",
		"covered",
		"uncovered",
		"repeated offer",
		"refusal",
	] {
		assert!(seen.get(kind).is_some_and(|&n| n >= 20), "{kind}: {seen:?}");
	}
}

/// `search` on `threads` threads, which share every level of two histories or more.
fn on<H: History>(search: Histories<H>, threads: usize) -> Threaded<H> {
	Threaded {
		spread: 1,
		..search.threads(NonZeroUsize::new(threads).unwrap())
	}
}

/// Every small drawn model at every depth up to four: on any count of threads, `check` returns
/// exactly what one thread does and, where that is a pass, evaluates exactly the same.
fn threads_match_the_serial_search(shard: usize) {
	let mut seen = BTreeMap::<String, usize>::new();
	for seed in (0..SEEDS).skip(shard).step_by(SHARDS) {
		for depth in 0..=4 {
			let (one, one_log) = check(Tiny { seed }, depth);
			*seen.entry(kind(&one)).or_default() += 1;
			for threads in [1, 2, 5] {
				let context = || format!("seed {seed} depth {depth} threads {threads}");
				let (model, log) = Recorded::new(Tiny { seed });
				let many = on(history(model).up_to(depth), threads)
					.check()
					.map(|report| report.stats);
				assert_eq!(
					many,
					one.clone().map_err(|broken| Error::Violation(Box::new(broken))),
					"{}",
					context()
				);
				if many.is_ok() || threads == 1 {
					assert_eq!(unwrap_log(log), one_log, "{}", context());
				}
			}

			let (model, log) = Recorded::new(Tiny { seed });
			let one = history(model).max_depth(depth).check();
			let one_log = unwrap_log(log);
			let kind = match &one {
				Ok(_) => "bounded",
				Err(Error::Exceeded(_)) => "exceeded",
				Err(_) => "broken",
			};
			*seen.entry(kind.to_string()).or_default() += 1;
			for threads in [2, 5] {
				let (model, log) = Recorded::new(Tiny { seed });
				let many = on(history(model).max_depth(depth), threads).check();
				assert_eq!(many, one, "seed {seed} max depth {depth} threads {threads}");
				// Past the bound, each thread also stops at a history's first accepted extension.
				if !matches!(many, Err(Error::Violation(_))) {
					assert_eq!(
						unwrap_log(log),
						one_log,
						"seed {seed} max depth {depth} threads {threads}"
					);
				}
			}
		}
	}
	for kind in [
		"pass", "Bad", "Odd", "Deadlock", "Stuck", "bounded", "exceeded", "broken",
	] {
		assert!(seen.get(kind).is_some_and(|&n| n >= 20 / SHARDS), "{kind}: {seen:?}");
	}
}

shards!(threads_match_the_serial_search);

/// Eight events, few of them refused and fewer still breaking a rule, so a level holds hundreds
/// of histories and each thread claims several at once.
struct Wide {
	seed: u64,
}

impl History for Wide {
	type Event = u8;
	type Observation = Vec<u8>;

	fn events(&self, _: &[u8], _: &Vec<u8>, out: &mut Vec<u8>) {
		out.extend(0..8);
	}

	fn replay(&self, history: &[u8], _: &mut ReplayCx) -> Result<Vec<u8>, Disabled> {
		if !history.is_empty() && draw(self.seed, history, 0).is_multiple_of(5) {
			return Err(Disabled);
		}
		Ok(history.to_vec())
	}

	fn invariant(&self, history: &Vec<u8>) -> Result<(), &'static str> {
		if draw(self.seed, history, 1).is_multiple_of(1500) {
			return Err("Bad");
		}
		Ok(())
	}
}

impl Probe for Wide {
	fn goal(&self, _: &Vec<u8>) -> bool {
		false
	}

	fn key(&self, _: &Vec<u8>) -> u64 {
		0
	}
}

#[test]
fn threads_claiming_several_histories_match_the_serial_search() {
	let (mut passed, mut broke) = (0, 0);
	for seed in 0..40 {
		let (one, one_log) = check(Wide { seed }, 4);
		*(if one.is_ok() { &mut passed } else { &mut broke }) += 1;
		for threads in [2, 5] {
			let (model, log) = Recorded::new(Wide { seed });
			let many = history(model)
				.up_to(4)
				.threads(NonZeroUsize::new(threads).unwrap())
				.check()
				.map(|report| report.stats);
			assert_eq!(
				many,
				one.clone().map_err(|broken| Error::Violation(Box::new(broken))),
				"seed {seed}"
			);
			if many.is_ok() {
				assert_eq!(unwrap_log(log), one_log, "seed {seed} threads {threads}");
			}
		}
	}
	assert!(passed >= 5 && broke >= 5, "{passed} passed, {broke} broke");
}

/// What goes wrong at one history of a [`Script`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Fault {
	/// It breaks the invariant.
	Broken,
	/// Its replay breaks a rule.
	Midway,
	/// It is terminal, and its quiet rule holds.
	Ends,
	/// It is terminal, and breaks its quiet rule.
	Stuck,
	PanicReplay,
	PanicInvariant,
	/// As `PanicInvariant`, with a payload that is not a string.
	PanicAny,
	PanicEvents,
	/// It is terminal, and its quiet rule panics.
	PanicQuiet,
	/// Every second replay is refused, which only an audit notices.
	FlickerReplay,
	/// Every second replay breaks the invariant.
	FlickerInvariant,
	/// Every second replay offers nothing.
	FlickerEvents,
	/// It is terminal, and every second quiet rule breaks.
	FlickerQuiet,
}

const FAULTS: [Fault; 13] = [
	Fault::Broken,
	Fault::Midway,
	Fault::Ends,
	Fault::Stuck,
	Fault::PanicReplay,
	Fault::PanicInvariant,
	Fault::PanicAny,
	Fault::PanicEvents,
	Fault::PanicQuiet,
	Fault::FlickerReplay,
	Fault::FlickerInvariant,
	Fault::FlickerEvents,
	Fault::FlickerQuiet,
];

/// The history `at` waits for a replay of `until` to begin.
struct Hold {
	at: &'static [u8],
	until: &'static [u8],
}

/// Four events, then two at a time, ending after three, with the `faults` at the histories they
/// name.
#[derive(Default)]
struct Script<'a> {
	faults: &'a [(&'static [u8], Fault)],
	/// Whether a fault happens only the first time its callback asks about its history.
	once: bool,
	holds: &'a [Hold],
	/// How many times each history was replayed.
	replays: Mutex<BTreeMap<Vec<u8>, usize>>,
	replayed: Condvar,
	/// The faults that have happened.
	spent: Mutex<BTreeSet<Vec<u8>>>,
}

/// A replayed history, and how many times it was replayed before.
struct Played {
	history: Vec<u8>,
	before: usize,
}

impl Script<'_> {
	fn fault(&self, history: &[u8]) -> Option<Fault> {
		(self.faults.iter())
			.find(|(at, _)| *at == history)
			.map(|&(_, fault)| fault)
	}

	/// Whether the fault at `history` happens now, given that it is one of the caller's.
	fn happens(&self, history: &[u8]) -> bool {
		!self.once || self.spent.lock().unwrap().insert(history.to_vec())
	}
}

impl History for Script<'_> {
	type Event = u8;
	type Observation = Played;

	fn events(&self, history: &[u8], played: &Played, out: &mut Vec<u8>) {
		match self.fault(history) {
			Some(Fault::PanicEvents) if self.happens(history) => panic!("events"),
			Some(Fault::FlickerEvents) if played.before % 2 == 1 => return,
			_ => {}
		}
		out.extend(0..if history.is_empty() { 4 } else { 2 });
	}

	fn replay(&self, history: &[u8], cx: &mut ReplayCx) -> Result<Played, Disabled> {
		let mut replays = self.replays.lock().unwrap();
		let count = replays.entry(history.to_vec()).or_default();
		let before = *count;
		*count += 1;
		self.replayed.notify_all();
		for hold in self.holds.iter().filter(|hold| hold.at == history) {
			replays = (self.replayed)
				.wait_while(replays, |replays| !replays.contains_key(hold.until))
				.unwrap();
		}
		drop(replays);
		let ends = history.split_last().and_then(|(_, parent)| self.fault(parent));
		if let Some(Fault::Ends | Fault::Stuck | Fault::PanicQuiet | Fault::FlickerQuiet) = ends {
			return Err(Disabled);
		}
		match self.fault(history) {
			Some(Fault::PanicReplay) if self.happens(history) => panic!("replay"),
			Some(Fault::Midway) if self.happens(history) => cx.require(false, "Midway"),
			_ => {}
		}
		match self.fault(history) {
			_ if history.len() > 3 => Err(Disabled),
			Some(Fault::FlickerReplay) if before % 2 == 1 => Err(Disabled),
			_ => Ok(Played {
				history: history.to_vec(),
				before,
			}),
		}
	}

	fn invariant(&self, played: &Played) -> Result<(), &'static str> {
		match self.fault(&played.history) {
			Some(Fault::Broken) if self.happens(&played.history) => Err("Bad"),
			Some(Fault::PanicInvariant) if self.happens(&played.history) => panic!("invariant"),
			Some(Fault::PanicAny) if self.happens(&played.history) => panic_any(played.history.clone()),
			Some(Fault::FlickerInvariant) if played.before % 2 == 1 => Err("Flicker"),
			_ => Ok(()),
		}
	}

	fn quiet(&self, played: &Played) -> Result<(), &'static str> {
		match self.fault(&played.history) {
			Some(Fault::Ends) => Ok(()),
			Some(Fault::Stuck) if self.happens(&played.history) => Err("Stuck"),
			Some(Fault::PanicQuiet) if self.happens(&played.history) => panic!("quiet"),
			Some(Fault::FlickerQuiet) if played.before % 2 == 1 => Err("Flicker"),
			_ => Ok(()),
		}
	}
}

/// How a check ended: what it returned, or the message or history it panicked with.
type Ended = Result<Result<Stats, Error<Vec<u8>>>, String>;

fn ended(check: impl FnOnce() -> Result<Stats, Error<Vec<u8>>>) -> Ended {
	catch_unwind(AssertUnwindSafe(check)).map_err(|payload: Box<dyn Any + Send>| {
		(payload.downcast_ref::<String>().cloned())
			.or_else(|| payload.downcast_ref::<Vec<u8>>().map(|history| format!("{history:?}")))
			.expect("a labelled message or a history")
	})
}

/// How a check of `script`, whose histories `max_depth` bounds, ends on `threads` threads, or without any where `None`, and how many
/// times it replayed each history.
fn play(
	script: Script<'_>,
	max_depth: usize,
	audit: bool,
	threads: Option<usize>,
) -> (Ended, BTreeMap<Vec<u8>, usize>) {
	/// Lends the script to the search, so its counts outlive it.
	struct Lent<'a>(&'a Script<'a>);
	impl History for Lent<'_> {
		type Event = u8;
		type Observation = Played;

		fn events(&self, history: &[u8], played: &Played, out: &mut Vec<u8>) {
			self.0.events(history, played, out);
		}

		fn replay(&self, history: &[u8], cx: &mut ReplayCx) -> Result<Played, Disabled> {
			self.0.replay(history, cx)
		}

		fn invariant(&self, played: &Played) -> Result<(), &'static str> {
			self.0.invariant(played)
		}

		fn quiet(&self, played: &Played) -> Result<(), &'static str> {
			self.0.quiet(played)
		}
	}
	let mut search = history(Lent(&script)).max_depth(max_depth);
	if audit {
		search = search.audit();
	}
	let ended = match threads {
		None => ended(|| search.check().map(|report| report.stats)),
		Some(threads) => ended(|| on(search, threads).check().map(|report| report.stats)),
	};
	(ended, script.replays.into_inner().unwrap())
}

/// Two faults of every kind at histories of one or two events, in either order: whichever one
/// thread reports, or panics at, so do several, whether auditing or not. A broken child yields to
/// a shorter history's quiet rule before or after it, but not to a panic one thread never reaches.
fn threads_match_the_serial_search_past_faults(shard: usize) {
	const AT: [&[u8]; 5] = [&[0], &[1], &[0, 1], &[1, 0], &[2, 1]];
	let mut seen = BTreeMap::<String, usize>::new();
	for (i, first) in AT.iter().enumerate() {
		for second in &AT[i + 1..] {
			for (a, b) in (0..FAULTS.len()).flat_map(|a| (0..FAULTS.len()).map(move |b| (a, b))) {
				// Every fault comes first and second in every shard.
				if (a + b) % SHARDS != shard {
					continue;
				}
				let (a, b) = (FAULTS[a], FAULTS[b]);
				let faults = [(*first, a), (*second, b)];
				for (max_depth, audit) in [(3, false), (3, true), (2, false)] {
					let flickers = |fault| FAULTS[9..].contains(&fault);
					// Without an audit, one thread cannot tell either.
					if !audit && (flickers(a) || flickers(b)) {
						continue;
					}
					let script = || Script {
						faults: &faults,
						..Script::default()
					};
					let (one, replays) = play(script(), max_depth, audit, None);
					let kind = match &one {
						Ok(Ok(_)) => "pass".to_string(),
						Ok(Err(error)) => error.rule().unwrap_or("exceeded").to_string(),
						Err(message) if message.starts_with("klaw: ") => message.split('`').nth(1).unwrap().to_string(),
						Err(message) => message.split(" after").next().unwrap().to_string(),
					};
					*seen.entry(kind).or_default() += 1;
					for threads in [2, 5] {
						let (many, again) = play(script(), max_depth, audit, Some(threads));
						assert_eq!(
							many, one,
							"{faults:?} max depth {max_depth} audit {audit} threads {threads}"
						);
						if matches!(many, Ok(Ok(_))) {
							assert_eq!(
								again, replays,
								"{faults:?} max depth {max_depth} audit {audit} threads {threads}"
							);
						}
					}
				}
			}
		}
	}
	for kind in [
		"pass",
		"exceeded",
		"Bad",
		"Midway",
		"Stuck",
		"replay",
		"invariant",
		"events",
		"quiet",
		"[0]",
		"[0, 1]",
	] {
		assert!(seen.contains_key(kind), "{kind}: {seen:?}");
	}
	for audit in ["replay", "replay/invariant", "events", "replay/quiet"] {
		let mismatch = |kind: &String| kind.contains(&format!("`: {audit}")) || kind.ends_with(audit);
		assert!(seen.keys().any(mismatch), "{audit}: {seen:?}");
	}
}

shards!(threads_match_the_serial_search_past_faults);

/// One thread extends `[0]` and `[2]` and the other `[1]`, finishing after both, so in whatever
/// order their work is joined it is out of order: the first history still wins.
#[test]
fn threads_finishing_out_of_order_match_the_serial_search() {
	let holds = [
		Hold {
			at: &[0, 0],
			until: &[1, 0],
		},
		Hold {
			at: &[1, 1],
			until: &[2, 0],
		},
	];
	for (first, second) in [
		(Fault::Broken, Fault::Broken),
		(Fault::Broken, Fault::PanicInvariant),
		(Fault::PanicInvariant, Fault::Broken),
		(Fault::PanicReplay, Fault::PanicReplay),
	] {
		// A stuck `[2]` is shorter than a broken `[1, 1]`, though not than a panic there.
		for faults in [
			[(&[1u8, 1][..], first), (&[2, 0], second)],
			[(&[1, 1], first), (&[2], Fault::Stuck)],
		] {
			let (one, _) = play(
				Script {
					faults: &faults,
					..Script::default()
				},
				3,
				false,
				None,
			);
			let (many, _) = play(
				Script {
					faults: &faults,
					holds: &holds,
					..Script::default()
				},
				3,
				false,
				Some(2),
			);
			assert_eq!(many, one, "{faults:?}");
		}
	}
}

/// A model breaking the determinism it promises, failing only the first time it is asked: a
/// failure any thread saw is reported, never replayed into a pass.
#[test]
fn a_failure_seen_once_never_passes() {
	// The last is past the depth, replayed only to show that the history it extends ends.
	for at in [&[1][..], &[3], &[0, 1], &[1, 0], &[3, 1], &[2, 1, 0, 1]] {
		for fault in [
			Fault::Broken,
			Fault::Midway,
			Fault::Stuck,
			Fault::PanicReplay,
			Fault::PanicInvariant,
			Fault::PanicEvents,
			Fault::PanicQuiet,
		] {
			// A refused replay reaches no other callback.
			if at.len() > 3 && !matches!(fault, Fault::PanicReplay | Fault::Midway) {
				continue;
			}
			let faults = [(at, fault)];
			for threads in [1, 2, 5] {
				let script = Script {
					faults: &faults,
					once: true,
					..Script::default()
				};
				let (ended, _) = play(script, 3, false, Some(threads));
				assert!(
					!matches!(ended, Ok(Ok(_))),
					"{faults:?} on {threads} threads: {ended:?}"
				);
			}
		}
	}
	// Past the depth, nor is a panic replayed into an exceeded search.
	let script = Script {
		faults: &[(&[2, 1, 0], Fault::PanicReplay)],
		once: true,
		..Script::default()
	};
	let (ended, _) = play(script, 2, false, Some(2));
	assert!(ended.is_err(), "{ended:?}");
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
					Ok(_) => oracle.expect_coverage(&log.lock().unwrap(), false),
					Err(_) => Ok(()),
				});
			merged += usize::from(caught.is_err());

			let (result, log) = graph_check(Tiny { seed }, depth, Variant::Twice);
			if result.is_ok() {
				passes += 1;
				let caught = oracle
					.expect_coverage(&log.lock().unwrap(), false)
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
		.expect_coverage(&log.lock().unwrap(), false)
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

	fn replay(&self, history: &[u8], _: &mut ReplayCx) -> Result<Forked, Disabled> {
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
	assert_eq!(result.unwrap_err().trace(), &[1, 2]);
	assert_eq!(find(Fork, 2, false).0, Some(vec![1, 2]));
	let (graph, _) = graph_check(Fork, 2, Variant::Exact);
	assert_eq!(graph.unwrap_err().trace(), &[1, 2]);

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

	fn replay(&self, history: &[u8], _: &mut ReplayCx) -> Result<(), Disabled> {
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
	let first = history(Offers).up_to(1).find(|_, ()| true).unwrap();
	assert_eq!(first, Some(vec![]));
	struct Deeper(Offers);
	impl History for Deeper {
		type Event = u8;
		type Observation = usize;

		fn events(&self, history: &[u8], _: &usize, out: &mut Vec<u8>) {
			self.0.events(history, &(), out);
		}

		fn replay(&self, history: &[u8], cx: &mut ReplayCx) -> Result<usize, Disabled> {
			self.0.replay(history, cx).map(|()| history.len())
		}
	}
	assert_eq!(
		history(Deeper(Offers)).up_to(1).find(|_, len| *len == 1),
		Ok(Some(vec![2]))
	);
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

	fn replay(&self, history: &[u8], _: &mut ReplayCx) -> Result<bool, Disabled> {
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
	let result = result.map_err(bare);
	assert_eq!(result, Err(broken("Deadlock", vec![2])));
	let replayed: Vec<_> = log.replays.keys().cloned().collect();
	// Neither `[0, 6]` nor `[1, 7]` is replayed.
	let want: [&[u8]; 8] = [&[], &[0], &[0, 5], &[1], &[1, 3], &[1, 4], &[2], &[2, 8]];
	assert_eq!(replayed, want);
	assert_eq!(graph_check(Level { deadlock: true }, 2, Variant::Exact).0, result);

	let (result, log) = check(Level { deadlock: false }, 2);
	let result = result.map_err(bare);
	assert_eq!(result, Err(broken("Bad", vec![0, 5])));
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
	assert_eq!(history(Offers).up_to(0).find(|_, ()| true), Ok(Some(vec![])));

	struct Broke;
	impl History for Broke {
		type Event = u8;
		type Observation = ();

		fn events(&self, _: &[u8], (): &(), _: &mut Vec<u8>) {
			unreachable!("nothing is extended at depth zero");
		}

		fn replay(&self, _: &[u8], _: &mut ReplayCx) -> Result<(), Disabled> {
			Ok(())
		}

		fn invariant(&self, (): &()) -> Result<(), &'static str> {
			Err("Never")
		}
	}
	assert_eq!(
		history(Broke).up_to(0).check().map_err(uncounted),
		Err(Error::Violation(Box::new(broken("Never", vec![]))))
	);
	assert_eq!(history(Broke).up_to(0).find(|_, ()| false), Ok(None));
}

#[test]
#[should_panic(expected = "the empty history is disabled")]
fn panics_where_the_empty_history_is_disabled() {
	struct Never;
	impl History for Never {
		type Event = u8;
		type Observation = ();

		fn events(&self, _: &[u8], (): &(), _: &mut Vec<u8>) {}

		fn replay(&self, _: &[u8], _: &mut ReplayCx) -> Result<(), Disabled> {
			Err(Disabled)
		}
	}
	let _ = history(Never).up_to(1).check();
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

	fn replay(&self, history: &[()], _: &mut ReplayCx) -> Result<usize, Disabled> {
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
	let broken = history(Counter { limit: 2 })
		.up_to(5)
		.find(|model, count| model.invariant(count) == Err("AtMostLimit"))
		.unwrap()
		.unwrap();
	assert_eq!(broken.len(), 3);
	assert_eq!(
		history(Counter { limit: 2 })
			.up_to(5)
			.find(|_, count| *count == 5)
			.unwrap()
			.unwrap()
			.len(),
		5
	);
	assert_eq!(
		history(Counter { limit: 2 }).up_to(5).find(|_, count| *count == 6),
		Ok(None)
	);

	let broken = history(Counter { limit: 2 }).up_to(5).check().unwrap_err();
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

	fn replay(&self, history: &[u8], _: &mut ReplayCx) -> Result<Vec<u8>, Disabled> {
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
			summary(&got).map_err(|broken| (broken.rule, broken.trace().clone())),
			want,
			"case {index}"
		);
		assert_eq!(
			summary(&graph_check(model, 2, Variant::Exact).0),
			summary(&got.clone().map_err(bare)),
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
	fn search(model: Ends, terminal: &[u8]) -> Histories<'_, Ends> {
		history(model).up_to(2).cover("end", move |_, path| path == terminal)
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
				assert_eq!(covered.unwrap().witness("end"), Some(&terminal[..]));
				let Err(Error::Uncovered(report)) = missing else {
					panic!("{missing:?}")
				};
				assert_eq!(report.missing, ["missing"]);
				assert_eq!((report.reached[0].name, report.reached[0].depth), ("end", 1));
			}
			Err(rule) => {
				let broken = Error::Violation(Box::new(broken(rule, terminal)));
				assert_eq!(uncounted(covered.unwrap_err()), broken);
				assert_eq!(uncounted(missing.unwrap_err()), broken);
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

		fn replay(&self, _: &[u8], _: &mut ReplayCx) -> Result<(), Disabled> {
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
	let broken = Err(broken("Empty", vec![]));
	assert_eq!(check(Root(Err("Empty")), 1).0.map_err(bare), broken);
	assert_eq!(graph_check(Root(Err("Empty")), 1, Variant::Exact).0, broken);

	let (got, log) = check(Root(Err("Empty")), 0);
	assert!(got.is_ok());
	assert_eq!((log.replays[&vec![]].0, log.quiets), (1, 0));
	assert!(graph_check(Root(Err("Empty")), 0, Variant::Exact).0.is_ok());
}

#[test]
#[should_panic(expected = "duplicate coverage goal")]
fn duplicate_goals_fail_at_registration() {
	let _ = history(Counter { limit: 2 })
		.up_to(1)
		.cover("same", |_, _| true)
		.cover_quiet("same", |_, _| false);
}

#[test]
fn error_accessors_distinguish_broken_rules_from_uncovered_goals() {
	// Broken rule: `violation`, `into_violation`, and `rule` return the broken rule and history.
	let err = history(Fork).up_to(2).check().unwrap_err();
	assert_eq!(err.rule(), Some("Bad"));
	assert_ne!(err.rule(), Some("Other"));
	assert_eq!(err.violation().unwrap().rule, "Bad");
	assert_eq!(err.violation().unwrap().trace(), &[1, 2]);
	let owned = err.into_violation().unwrap();
	assert_eq!(owned.rule, "Bad");
	assert_eq!(owned.trace(), &[1, 2]);

	// Passing check: negative control sees no broken rule.
	let ok = history(Fork).up_to(1).check();
	assert_eq!(ok.as_ref().err().and_then(Error::rule), None);

	// Uncovered goals: not a broken rule, so accessors return `None`.
	let uncovered = history(Fork).up_to(1).cover("never", |_, _| false).check().unwrap_err();
	assert!(matches!(uncovered, Error::Uncovered(_)));
	assert_eq!(uncovered.rule(), None);
	assert!(uncovered.violation().is_none());
	assert!(uncovered.into_violation().is_none());
}

/// Every error a history search has reads the same through `unwrap` as through `Display`.
#[test]
fn errors_debug_as_they_display() {
	let violation = history(Fork).up_to(2).check().unwrap_err();
	assert_eq!(violation.to_string(), "Bad broken after 2 events: [1, 2]");
	assert_eq!(format!("{violation:?}"), violation.to_string());
	assert_eq!(format!("{:?}", violation.violation().unwrap()), violation.to_string());

	let uncovered = history(Fork).up_to(1).cover("never", |_, _| false).check().unwrap_err();
	assert!(uncovered.to_string().starts_with("uncovered goals [\"never\"] after "));
	assert_eq!(format!("{uncovered:?}"), uncovered.to_string());
	let Error::Uncovered(report) = &uncovered else {
		panic!("{uncovered}");
	};
	let report: &Uncovered = report;
	assert_eq!(format!("{report:?}"), report.to_string());

	let bounded = || history(Counter { limit: 9 }).max_depth(1);
	let exceeded = bounded().check().unwrap_err();
	assert_eq!(
		exceeded.to_string(),
		"Depth(1) exceeded after 2 distinct histories, per depth [1, 1], reaching: [(), ()]"
	);
	assert_eq!(format!("{exceeded:?}"), exceeded.to_string());
	let found = bounded().find(|_, _| false).unwrap_err();
	assert_eq!(found.to_string(), exceeded.to_string());
	assert_eq!(format!("{found:?}"), found.to_string());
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

		fn replay(&self, history: &[u8], _: &mut ReplayCx) -> Result<Vec<u8>, Disabled> {
			Ok(history.to_vec())
		}

		fn invariant(&self, path: &Vec<u8>) -> Result<(), &'static str> {
			if path == &[1, 2] { Err("Crossed") } else { Ok(()) }
		}
	}

	let plain = history(Sorting).up_to(2).check().unwrap_err();
	let audited = history(Sorting).up_to(2).audit().check().unwrap_err();
	assert_eq!(plain, audited);
	assert_eq!(plain.rule(), Some("Crossed"));
	assert_eq!(plain.violation().unwrap().trace(), &[1, 2]);
}

/// A model that can always retransmit has no quiet history short of the depth, so its quiet
/// rule never runs: `Stats::quiet` says so, and a goal requiring quiet is never met by a
/// history the depth cuts off. Once retransmits are bounded, the terminal history is checked
/// and witnesses the goal.
#[test]
fn vacuous_quiet_rule_is_visible() {
	/// Sends once, then retransmits up to `limit` times, or forever without one.
	struct Retransmit {
		limit: Option<usize>,
	}
	impl History for Retransmit {
		type Event = u8;
		type Observation = usize;

		fn events(&self, _: &[u8], sent: &usize, out: &mut Vec<u8>) {
			if self.limit.is_none_or(|limit| *sent <= limit) {
				out.push(0);
			}
		}

		fn replay(&self, history: &[u8], _: &mut ReplayCx) -> Result<usize, Disabled> {
			Ok(history.len())
		}

		fn quiet(&self, _: &usize) -> Result<(), &'static str> {
			Ok(())
		}
	}

	let forever = || history(Retransmit { limit: None }).up_to(3);
	assert_eq!(forever().check().unwrap().stats.quiet, 0);
	let Err(Error::Uncovered(uncovered)) = forever().cover_quiet("done", |_, _| true).check() else {
		panic!("a history cut off at the depth is not quiet");
	};
	assert_eq!((uncovered.missing, uncovered.stats.quiet), (vec!["done"], 0));
	assert_eq!(forever().find_quiet(|_, _| true), Ok(None));
	// The history at the depth still witnesses the goal.
	assert_eq!(forever().find(|_, sent| *sent == 3), Ok(Some(vec![0; 3])));

	let bounded = || history(Retransmit { limit: Some(1) }).up_to(3);
	assert_eq!(bounded().check().unwrap().stats.quiet, 1);
	// Only the terminal history, after two sends, is ever called quiet.
	let covered = (bounded().audit())
		.cover_quiet("done", |_, sent| {
			assert_eq!(*sent, 2, "told {sent} sends are quiet");
			true
		})
		.check()
		.unwrap();
	assert_eq!(covered.witness("done"), Some(&[0; 2][..]));
	assert_eq!(bounded().find_quiet(|_, _| true), Ok(Some(vec![0; 2])));
}

/// Offers `0, 1, 2` after every history except `[2]`, which is terminal, and counts replays.
struct Counted {
	replays: Rc<std::cell::Cell<usize>>,
}

impl History for Counted {
	type Event = u8;
	type Observation = Vec<u8>;

	fn events(&self, history: &[u8], _: &Vec<u8>, out: &mut Vec<u8>) {
		if history != [2] {
			out.extend(0..3);
		}
	}

	fn replay(&self, history: &[u8], _: &mut ReplayCx) -> Result<Vec<u8>, Disabled> {
		self.replays.set(self.replays.get() + 1);
		Ok(history.to_vec())
	}
}

/// `find` returns as soon as its goal holds, replaying no terminal history again, and
/// `find_quiet` as soon as a terminal history is confirmed, before any longer one is extended.
#[test]
fn find_stops_at_its_witness() {
	let replays = |depth: usize, quiet: bool, goal: fn(&[u8]) -> bool| {
		let replays = Rc::default();
		let model = Counted {
			replays: Rc::clone(&replays),
		};
		let search = history(model).up_to(depth);
		let found = if quiet {
			search.find_quiet(|_, seen| goal(seen))
		} else {
			search.find(|_, seen| goal(seen))
		};
		(found.unwrap(), replays.get())
	};

	// Every history up to depth 3, once each.
	assert_eq!(replays(3, false, |_| false), (None, 1 + 3 + 6 + 18));
	assert_eq!(
		replays(3, false, |seen| seen == [0, 0, 0]),
		(Some(vec![0, 0, 0]), 1 + 3 + 6 + 1)
	);
	assert_eq!(replays(3, false, |seen| seen == [0]), (Some(vec![0]), 1 + 1));
	assert_eq!(replays(3, false, |seen| seen == [1, 0]), (Some(vec![1, 0]), 1 + 3 + 4));
	// The terminal history, before and after it is known to be terminal.
	assert_eq!(replays(3, false, |seen| seen == [2]), (Some(vec![2]), 1 + 3));
	assert_eq!(replays(3, true, |seen| seen == [2]), (Some(vec![2]), 1 + 3 + 6 + 1));
	assert_eq!(replays(3, true, |seen| seen != [2]), (None, 1 + 3 + 6 + 18 + 1));
}

/// Each predicate is asked once of each history it applies to, and may borrow a local that is
/// not `Sync`.
#[test]
fn goals_are_asked_once() {
	let calls = std::cell::RefCell::new(Vec::new());
	let model = Counted { replays: Rc::default() };
	let report = history(model)
		.up_to(2)
		.cover("deep", |_, seen| {
			calls.borrow_mut().push(("deep", seen.clone()));
			seen == &[1, 2]
		})
		.cover_quiet("end", |_, seen| {
			calls.borrow_mut().push(("end", seen.clone()));
			true
		});
	// The default quiet rule breaks at `[2]`, after both goals were asked.
	assert_eq!(report.check().unwrap_err().rule(), Some("Deadlock"));
	let calls = calls.into_inner();
	assert_eq!(calls.iter().filter(|(name, _)| *name == "end").count(), 1);
	assert!(calls.contains(&("end", vec![2])));
	let deep: BTreeSet<_> = calls.iter().filter(|(name, _)| *name == "deep").collect();
	assert_eq!(deep.len() + 1, calls.len(), "{calls:?}");
}

#[test]
#[should_panic(expected = "does not check registered `.cover*()` goals")]
fn threads_refuse_registered_goals() {
	let _ = history(Counter { limit: 2 })
		.up_to(1)
		.cover_quiet("one", |_, _| true)
		.parallel();
}

#[test]
#[should_panic(expected = "`.find*()` does not check registered `.cover*()` goals")]
fn find_refuses_registered_goals() {
	let _ = history(Counter { limit: 2 })
		.up_to(1)
		.cover("one", |_, _| true)
		.find(|_, _| true);
}

/// Every small drawn model under every `max_depth` up to two reports what enumerating one event
/// further says: the same shortest broken rule or witness within the bound, else that it was
/// exceeded exactly where a longer history exists, with terminal histories at the bound quiet.
#[test]
fn max_depth_matches_a_deeper_enumeration() {
	let mut seen = BTreeMap::<&str, usize>::new();
	for seed in 0..SEEDS {
		for bound in 0..=2 {
			let oracle = Oracle::new(&Tiny { seed }, bound + 1);
			let context = || format!("seed {seed} bound {bound}: {oracle:?}");
			let (want_check, want_find) = oracle.max_depth(bound);
			let unqueued = |stats: Stats| Stats { queue: 0, ..stats };
			let normalize = |mut exceeded: Box<Exceeded<Vec<u8>>>| {
				exceeded.stats = unqueued(exceeded.stats);
				exceeded
			};
			let normalize_error = |error| match error {
				Error::Exceeded(exceeded) => Error::Exceeded(normalize(exceeded)),
				error => uncounted(error),
			};

			let (model, log) = Recorded::new(Tiny { seed });
			let checked = (history(model).max_depth(bound).check())
				.map(|report| unqueued(report.stats))
				.map_err(normalize_error);
			assert_eq!(checked, want_check, "{}", context());
			let log = log.lock().unwrap();
			assert!(
				log.replays.iter().all(|(h, &(n, _))| n <= oracle.replays(h, true)),
				"replayed twice: {}",
				context()
			);
			if !matches!(checked, Err(Error::Violation(_))) {
				// Every terminal history ran its quiet rule, and none past the bound its invariant.
				let within = oracle.accepted.keys().filter(|h| h.len() <= bound).count();
				assert_eq!((log.quiets, log.invariants), (oracle.terminals.len(), within));
				if oracle.terminals.iter().any(|h| h.len() == bound) {
					*seen.entry("quiet at the bound").or_default() += 1;
				}
			}
			let audited = history(Tiny { seed }).max_depth(bound).audit().check();
			assert_eq!(
				audited.map(|report| unqueued(report.stats)).map_err(normalize_error),
				checked,
				"{}",
				context()
			);

			let search = || history(Tiny { seed }).max_depth(bound);
			let found = [search().find(Probe::goal), search().find_quiet(Probe::goal)];
			let normalized = found.clone().map(|found| found.map_err(normalize));
			assert_eq!(normalized, want_find, "{}", context());

			// Goals are judged only once the rules and the bound pass.
			for quiet in [false, true] {
				let covered = if quiet {
					search().cover_quiet("goal", Probe::goal)
				} else {
					search().cover("goal", Probe::goal)
				};
				let goal = oracle.witness(|history| oracle.goal(history, quiet));
				match (&checked, covered.check(), goal) {
					(Err(want), Err(got), _) => assert_eq!(&normalize_error(got), want),
					(Ok(_), Ok(report), Some(goal)) => assert_eq!(report.witness("goal"), Some(&goal[..])),
					(Ok(_), Err(Error::Uncovered(_)), None) => {}
					other => panic!("{other:?}: {}", context()),
				}
			}

			let longer = oracle.accepted.keys().any(|h| h.len() > bound);
			for (kind, saw) in [
				("pass", checked.is_ok()),
				("exceeded", matches!(checked, Err(Error::Exceeded(_)))),
				(
					"broken before exceeded",
					longer && matches!(checked, Err(Error::Violation(_))),
				),
				("found before exceeded", longer && matches!(found[0], Ok(Some(_)))),
				("quiet found before exceeded", longer && matches!(found[1], Ok(Some(_)))),
				("absent", found[0] == Ok(None)),
				("inconclusive", found[0].is_err()),
			] {
				*seen.entry(kind).or_default() += usize::from(saw);
			}
		}
	}
	assert_eq!(seen.len(), 8);
	assert!(seen.values().all(|&n| n >= 20), "{seen:?}");
}

/// A terminal history at the depth is quiet under `max_depth`, and never under `up_to`.
#[test]
fn only_max_depth_judges_quiet_at_the_depth() {
	/// Ends after two events, breaking its quiet rule.
	struct Two;
	impl History for Two {
		type Event = u8;
		type Observation = usize;

		fn events(&self, _: &[u8], len: &usize, out: &mut Vec<u8>) {
			if *len < 2 {
				out.push(0);
			}
		}

		fn replay(&self, history: &[u8], _: &mut ReplayCx) -> Result<usize, Disabled> {
			Ok(history.len())
		}
	}

	assert_eq!(history(Two).up_to(2).check().unwrap().stats.quiet, 0);
	assert_eq!(history(Two).max_depth(2).check().unwrap_err().rule(), Some("Deadlock"));
	assert_eq!(history(Two).up_to(2).find_quiet(|_, _| true), Ok(None));
	assert_eq!(history(Two).max_depth(2).find_quiet(|_, _| true), Ok(Some(vec![0, 0])));

	let err = history(Two).max_depth(1).check().unwrap_err();
	assert_eq!((err.rule(), err.violation()), (None, None));
	assert_eq!(
		err.to_string(),
		"Depth(1) exceeded after 2 distinct histories, per depth [1, 1], reaching: [0, 0]"
	);
	// The largest depth has no longer one to probe, and never overflows.
	assert_eq!(history(Two).max_depth(usize::MAX).find(|_, _| false), Ok(None));
}

/// Offers `0` and `1` for two events, breaking replay rules after `[1]`, then refuses a third.
struct Midway {
	impure: bool,
}

impl History for Midway {
	type Event = u8;
	type Observation = ();

	fn events(&self, _: &[u8], (): &(), out: &mut Vec<u8>) {
		out.extend([0, 1]);
	}

	fn replay(&self, history: &[u8], cx: &mut ReplayCx) -> Result<(), Disabled> {
		if history.len() > 2 {
			cx.require(!self.impure, "Impure");
			return Err(Disabled);
		}
		if history.contains(&1) && !self.impure {
			cx.rule(Ok(()));
			cx.rule(Err("First"));
			cx.require(false, "Second");
		}
		Ok(())
	}

	fn invariant(&self, (): &()) -> Result<(), &'static str> {
		Ok(())
	}

	fn quiet(&self, (): &()) -> Result<(), &'static str> {
		Ok(())
	}
}

/// A check reports the first rule a shortest history's replay breaks, and `find` goes past it.
#[test]
fn replay_rules_break_checks_and_not_finds() {
	assert_eq!(
		history(Midway { impure: false })
			.max_depth(2)
			.check()
			.map_err(uncounted),
		Err(Error::Violation(Box::new(broken("First", vec![1]))))
	);
	let past = |model: &Midway, (): &()| !model.impure;
	assert_eq!(
		history(Midway { impure: false }).max_depth(2).find_quiet(past),
		Ok(Some(vec![0, 0]))
	);
}

#[test]
#[should_panic(expected = "`replay` refused [0, 0, 0] but broke rule \"Impure\"")]
fn a_refused_replay_breaking_a_rule_panics() {
	let _ = history(Midway { impure: true }).max_depth(2).check();
}

/// What a check of `model` at `limit` and `histories` reports, less some counts, by listing every
/// accepted history breadth first, sharing nothing with the search.
fn listed(model: &Tiny, limit: Limit, histories: usize) -> (Result<(), Error<Vec<u8>>>, Stats) {
	let (depth, last) = match limit {
		Limit::MaxDepth(depth) => (depth, depth + 1),
		Limit::UpTo(depth) => (depth, depth),
	};
	let mut all: Vec<(Vec<u8>, Result<(), &'static str>)> = Vec::new();
	let mut terminals = Vec::new();
	let mut level = vec![vec![]];
	for length in 0..=last {
		let mut next = Vec::new();
		for history in &level {
			let (seen, rule) = judge(model, history).ok().unwrap();
			all.push((history.clone(), rule));
			if length == last {
				continue;
			}
			let mut offers = Vec::new();
			for event in seen.offers {
				if !offers.contains(&event) {
					offers.push(event);
				}
			}
			let children = offers.into_iter().map(|event| [&history[..], &[event]].concat());
			let children: Vec<_> = children.filter(|child| judge(model, child).is_ok()).collect();
			if children.is_empty() {
				terminals.push((history.clone(), seen.quiet));
			}
			next.extend(children);
		}
		level = next;
	}
	let within = all.iter().filter(|(history, _)| history.len() <= depth).count();
	let admitted = &all[..histories.min(within)];
	let settled = |(history, _): &&(Vec<u8>, _)| admitted.iter().any(|(kept, _)| kept == history);
	let terminals: Vec<_> = terminals.iter().filter(settled).collect();
	let broke = admitted.iter().find(|(_, rule)| rule.is_err());
	let quiet = terminals.iter().find(|(_, rule)| rule.is_err());
	let stats = Stats {
		distinct: admitted.len(),
		depth: admitted.last().unwrap().0.len(),
		quiet: terminals.len(),
		..Stats::START
	};
	let first = match (broke, quiet) {
		(Some(broke), quiet) if quiet.is_none_or(|(quiet, _)| broke.0.len() <= quiet.len()) => Some(broke),
		(_, quiet) => quiet.copied(),
	};
	let result = match (first, all.get(admitted.len())) {
		(Some((history, rule)), _) => Err(Error::Violation(Box::new(broken(rule.unwrap_err(), history.clone())))),
		(None, None) => Ok(()),
		(None, Some((past, _))) => Err(Error::Exceeded(Box::new(Exceeded {
			bound: if admitted.len() == histories {
				Bound::Histories(histories)
			} else {
				Bound::Depth(depth)
			},
			stats,
			levels: (0..=stats.depth)
				.map(|length| admitted.iter().filter(|(history, _)| history.len() == length).count())
				.collect(),
			trace: past.clone(),
		}))),
	};
	(result, stats)
}

/// Every small drawn model at every depth and bound on histories: a check reports what listing them
/// says, on one thread and on several, which agree on every count.
fn max_histories_match_a_listing(shard: usize) {
	let mut seen = BTreeMap::<&str, usize>::new();
	for seed in (0..600).skip(shard).step_by(SHARDS) {
		for limit in [Limit::UpTo(2), Limit::UpTo(3), Limit::MaxDepth(1), Limit::MaxDepth(3)] {
			for n in 1..=12 {
				let context = || format!("seed {seed} {limit:?} histories {n}");
				let search = || {
					let search = history(Tiny { seed }).max_histories(n);
					match limit {
						Limit::MaxDepth(depth) => search.max_depth(depth),
						Limit::UpTo(depth) => search.up_to(depth),
					}
				};
				let one = search().check();
				let (want, stats) = listed(&Tiny { seed }, limit, n);
				match (&one, &want) {
					(Ok(report), Ok(())) => {
						let got = report.stats;
						assert_eq!(
							(got.distinct, got.depth, got.quiet),
							(stats.distinct, stats.depth, stats.quiet)
						);
						*seen.entry("pass").or_default() += 1;
					}
					(Err(Error::Violation(_)), Err(Error::Violation(_))) => {
						assert_eq!(
							&uncounted(one.clone().unwrap_err()),
							want.as_ref().unwrap_err(),
							"{}",
							context()
						);
						*seen.entry("broken").or_default() += 1;
					}
					(Err(Error::Exceeded(got)), Err(Error::Exceeded(want))) => {
						let counts = |exceeded: &Exceeded<Vec<u8>>| {
							let Exceeded { stats, .. } = exceeded;
							(stats.distinct, stats.depth, stats.quiet)
						};
						assert_eq!(counts(got), counts(want), "{}", context());
						assert_eq!(
							(got.bound, &got.levels, &got.trace),
							(want.bound, &want.levels, &want.trace),
							"{}",
							context()
						);
						let kind = if got.bound == Bound::Histories(n) {
							"histories"
						} else {
							"depth"
						};
						*seen.entry(kind).or_default() += 1;
					}
					_ => panic!("{one:?} want {want:?}: {}", context()),
				}
				assert_eq!(search().audit().check(), one, "{}", context());
				for threads in [2, 5] {
					assert_eq!(on(search(), threads).check(), one, "{threads} threads {}", context());
				}
			}
		}
	}
	for kind in ["pass", "broken", "histories", "depth"] {
		assert!(seen.get(kind).is_some_and(|&n| n >= 20), "{kind}: {seen:?}");
	}
}

shards!(max_histories_match_a_listing);

#[test]
fn max_histories_of_zero_admits_nothing() {
	let Err(Error::Exceeded(exceeded)) = history(Broken0).max_histories(0).up_to(3).check() else {
		panic!("expected the empty history past the bound");
	};
	assert_eq!((exceeded.bound, exceeded.stats.distinct), (Bound::Histories(0), 0));
	assert_eq!((&exceeded.levels[..], exceeded.trace.len()), (&[0][..], 0));
	assert!(history(Broken0).max_histories(0).up_to(3).find(|_, ()| true).is_err());

	/// Whose empty history is never even replayed.
	struct Broken0;
	impl History for Broken0 {
		type Event = u8;
		type Observation = ();

		fn events(&self, _: &[u8], (): &(), _: &mut Vec<u8>) {
			unreachable!();
		}

		fn replay(&self, _: &[u8], _: &mut ReplayCx) -> Result<(), Disabled> {
			unreachable!();
		}
	}
}

/// Every small drawn model: a search told to go on reports what one without a callback does, and
/// one told to stop before any replay does so there, unless the level already broke a rule.
#[test]
fn a_callback_stops_a_history_search_where_told() {
	fn search<'a, H: History + 'a>(model: H, limit: Limit) -> Histories<'a, H> {
		match limit {
			Limit::MaxDepth(depth) => history(model).max_depth(depth),
			Limit::UpTo(depth) => history(model).up_to(depth),
		}
	}
	let mut seen = BTreeMap::<&str, usize>::new();
	for seed in 0..150 {
		for limit in [Limit::UpTo(3), Limit::MaxDepth(2)] {
			let expected = search(Tiny { seed }, limit).check();
			let mut calls = 0;
			let got = search(Tiny { seed }, limit).on_progress(|progress| {
				assert_eq!(progress.phase, crate::SearchPhase::Explore);
				assert_eq!(progress.levels.len(), progress.stats.depth + 1);
				calls += 1;
				ControlFlow::Continue(())
			});
			assert_eq!(got.check(), expected, "seed {seed} {limit:?}");
			for stop in 0..calls {
				let (model, log) = Recorded::new(Tiny { seed });
				let mut asked = 0;
				let mut pending = false;
				let got = search(model, limit)
					.on_progress(|progress| {
						asked += 1;
						assert!(asked <= stop + 1, "asked again once broken off");
						if asked <= stop {
							return ControlFlow::Continue(());
						}
						let length = progress.levels.len();
						let within = !matches!(limit, Limit::MaxDepth(depth) if length > depth);
						pending = within
							&& log.lock().unwrap().replays.keys().any(|path| {
								path.len() == length && matches!(judge(&Tiny { seed }, path), Ok((_, Err(_))))
							});
						ControlFlow::Break(())
					})
					.check();
				if pending {
					assert_eq!(got, expected, "seed {seed} {limit:?} stop {stop}");
					assert!(matches!(got, Err(Error::Violation(_))));
					*seen.entry("pending").or_default() += 1;
					continue;
				}
				let Err(Error::Exceeded(exceeded)) = got else {
					panic!("{got:?} seed {seed} {limit:?} stop {stop}");
				};
				assert_eq!(exceeded.bound, Bound::Stopped);
				assert_eq!(exceeded.trace.len(), exceeded.stats.depth);
				assert_eq!(exceeded.trace.len() + 1, exceeded.levels.len());
				assert!(judge(&Tiny { seed }, &exceeded.trace).is_ok());
				*seen.entry("stopped").or_default() += 1;
			}
		}
	}
	assert!(seen["pending"] >= 20 && seen["stopped"] >= 20, "{seen:?}");
}
