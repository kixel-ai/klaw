//! History models drawn from a seed, logging what a search asks of them.
#![allow(dead_code, reason = "each suite that shares this uses its own part of it")]

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use klaw::history::{HistoryStep, Rules};
use klaw::{Disabled, Histories, Stats, Transition, Violation, ViolationKind, history};

/// A replay-shaped fixture model used only by the differential test oracle.
///
/// The production checker sees the native consuming [`klaw::History`] implementation below.
pub trait ReplayHistory {
	type Event: Clone + Eq + std::fmt::Debug;
	type Observation;
	fn events(&self, history: &[Self::Event], observation: &Self::Observation, out: &mut Vec<Self::Event>);
	fn replay(&self, history: &[Self::Event], cx: &mut ReplayRules) -> Result<Self::Observation, Disabled>;
	fn invariant(&self, _observation: &Self::Observation) -> Result<(), &'static str> {
		Ok(())
	}
	fn quiet(&self, _observation: &Self::Observation) -> Result<(), &'static str> {
		Err("Deadlock")
	}
}

#[derive(Debug, Default)]
pub struct ReplayRules {
	broken: Option<&'static str>,
}

impl ReplayRules {
	pub fn rule(&mut self, result: Result<(), &'static str>) {
		if let Err(rule) = result {
			self.broken.get_or_insert(rule);
		}
	}

	pub fn require(&mut self, holds: bool, rule: &'static str) {
		self.rule(if holds { Ok(()) } else { Err(rule) });
	}

	pub fn broken(&self) -> Option<&'static str> {
		self.broken
	}
}

pub struct ReplayState<E, O> {
	history: Vec<E>,
	observation: O,
}

/// A native history fixture. The wrapped fixture retains a fresh replay oracle for differential
/// expectations, while the checker itself uses the consuming `History` API below.
pub struct NativeModel<H>(pub H);

impl<H> std::ops::Deref for NativeModel<H> {
	type Target = H;

	fn deref(&self) -> &Self::Target {
		&self.0
	}
}

impl<H: ReplayHistory> ReplayHistory for NativeModel<H> {
	type Event = H::Event;
	type Observation = H::Observation;

	fn events(&self, history: &[Self::Event], observation: &Self::Observation, out: &mut Vec<Self::Event>) {
		self.0.events(history, observation, out)
	}

	fn replay(&self, history: &[Self::Event], cx: &mut ReplayRules) -> Result<Self::Observation, Disabled> {
		self.0.replay(history, cx)
	}

	fn invariant(&self, observation: &Self::Observation) -> Result<(), &'static str> {
		self.0.invariant(observation)
	}

	fn quiet(&self, observation: &Self::Observation) -> Result<(), &'static str> {
		self.0.quiet(observation)
	}
}

impl<E, O: std::fmt::Debug> std::fmt::Debug for ReplayState<E, O> {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		self.observation.fmt(f)
	}
}

impl<E, O: std::fmt::Display> std::fmt::Display for ReplayState<E, O> {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		self.observation.fmt(f)
	}
}

impl<E, O: PartialEq> PartialEq for ReplayState<E, O> {
	fn eq(&self, other: &Self) -> bool {
		self.observation == other.observation
	}
}
impl<E, O: Eq> Eq for ReplayState<E, O> {}
impl<E, O: PartialEq> PartialEq<O> for ReplayState<E, O> {
	fn eq(&self, other: &O) -> bool {
		self.observation == *other
	}
}
impl<E, T: PartialEq> PartialEq<[T]> for ReplayState<E, Vec<T>> {
	fn eq(&self, other: &[T]) -> bool {
		self.observation.as_slice() == other
	}
}
impl<E, T: PartialEq, const N: usize> PartialEq<[T; N]> for ReplayState<E, Vec<T>> {
	fn eq(&self, other: &[T; N]) -> bool {
		self.observation.as_slice() == other
	}
}
impl<E, O: PartialOrd> PartialOrd for ReplayState<E, O> {
	fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
		self.observation.partial_cmp(&other.observation)
	}
}
impl<E, O: Ord> Ord for ReplayState<E, O> {
	fn cmp(&self, other: &Self) -> std::cmp::Ordering {
		self.observation.cmp(&other.observation)
	}
}
impl<E, O> std::ops::Deref for ReplayState<E, O> {
	type Target = O;
	fn deref(&self) -> &Self::Target {
		&self.observation
	}
}
impl<E: Clone, O: Clone> Clone for ReplayState<E, O> {
	fn clone(&self) -> Self {
		Self {
			history: self.history.clone(),
			observation: self.observation.clone(),
		}
	}
}

impl<H: ReplayHistory> klaw::History for NativeModel<H> {
	type Event = H::Event;
	type State = ReplayState<H::Event, H::Observation>;

	fn init(&self, cx: &mut Rules) -> Self::State {
		let mut replay = ReplayRules::default();
		let observation = self
			.0
			.replay(&[], &mut replay)
			.unwrap_or_else(|_| panic!("the empty history is disabled (`replay` refused)"));
		if let Some(rule) = replay.broken() {
			cx.rule(Err(rule));
		}
		ReplayState {
			history: Vec::new(),
			observation,
		}
	}

	fn events(&self, history: &[Self::Event], state: &Self::State, out: &mut Vec<Self::Event>) {
		ReplayHistory::events(&self.0, history, &state.observation, out);
	}

	fn step(&self, mut state: Self::State, event: &Self::Event, cx: HistoryStep<'_, Self::State>) -> Transition {
		state.history.push(event.clone());
		let mut replay = ReplayRules::default();
		let observation = match ReplayHistory::replay(&self.0, &state.history, &mut replay) {
			Ok(observation) => observation,
			Err(_) => {
				if let Some(rule) = replay.broken() {
					panic!(
						"`replay` refused {path:?} but broke rule {rule:?}",
						path = state.history
					);
				}
				return cx.refuse();
			}
		};
		let (_, mut commit) = cx.commit(ReplayState {
			history: state.history,
			observation,
		});
		if let Some(rule) = replay.broken() {
			commit.rule(Err(rule));
		}
		commit.done()
	}

	fn invariant(&self, state: &Self::State) -> Result<(), &'static str> {
		ReplayHistory::invariant(&self.0, &state.observation)
	}
	fn quiet(&self, state: &Self::State) -> Result<(), &'static str> {
		ReplayHistory::quiet(&self.0, &state.observation)
	}
}

/// A broken rule and the history that breaks it: a [`Violation`] without counts, which the tests
/// can build.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Broken {
	pub rule: Cow<'static, str>,
	pub kind: ViolationKind,
	pub events: Vec<u8>,
}

/// A broken rule, whose kind the tests' rules name.
pub fn broken(rule: impl Into<Cow<'static, str>>, events: Vec<u8>) -> Broken {
	let rule = rule.into();
	let kind = match rule.as_ref() {
		"Mid" | "Later" | "First" => ViolationKind::StepRule,
		"Bad" | "Odd" | "Never" => ViolationKind::Invariant,
		"Deadlock" | "Stuck" | "Empty" | "Unfinished" => ViolationKind::Quiet,
		_ => unreachable!("{rule}"),
	};
	Broken { rule, kind, events }
}

/// `violation` less the counts a search must give it.
pub fn bare(violation: Violation<Vec<u8>>) -> Broken {
	assert!(violation.stats.is_some());
	assert!(!violation.is_lasso());
	Broken {
		kind: violation.kind,
		events: violation.trace().clone(),
		rule: violation.rule,
	}
}

/// A history model the tests can also ask for a goal, and for a key a broken checker would
/// merge equal observations by.
pub trait Probe: ReplayHistory<Event = u8> {
	/// Whether the goal holds of a history observing this.
	fn goal(&self, observation: &Self::Observation) -> bool;

	fn key(&self, observation: &Self::Observation) -> u64;

	fn state_goal(&self, observation: &ReplayState<u8, Self::Observation>) -> bool {
		self.goal(&**observation)
	}

	fn state_key(&self, observation: &ReplayState<u8, Self::Observation>) -> u64 {
		self.key(&**observation)
	}
}

impl<H: Probe + ReplayHistory> Probe for NativeModel<H> {
	fn goal(&self, observation: &Self::Observation) -> bool {
		self.0.goal(observation)
	}

	fn key(&self, observation: &Self::Observation) -> u64 {
		self.0.key(observation)
	}
}

pub fn native_history<H: ReplayHistory>(model: H) -> Histories<'static, NativeModel<H>, klaw::history::Unset> {
	history(NativeModel(model))
}

/// What a fresh replay of `history` observes, and the replay rule or invariant it breaks.
pub fn judge<P: Probe>(model: &P, history: &[u8]) -> Result<(P::Observation, Result<(), &'static str>), Disabled> {
	let mut cx = ReplayRules::default();
	let observation = model.replay(history, &mut cx)?;
	let rule = cx.broken().map_or_else(|| model.invariant(&observation), Err);
	Ok((observation, rule))
}

pub fn splitmix(mut z: u64) -> u64 {
	z = z.wrapping_add(0x9e37_79b9_7f4a_7c15);
	z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
	z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
	z ^ (z >> 31)
}

/// A number drawn from `seed`, `history`, and what it is for.
pub fn draw(seed: u64, history: &[u8], salt: u8) -> u64 {
	let mut x = splitmix(seed ^ u64::from(salt) << 56);
	for &event in history {
		x = splitmix(x ^ (u64::from(event) + 1));
	}
	splitmix(x ^ history.len() as u64)
}

pub const ALPHABET: u8 = 3;

/// A model drawn from a seed: which events each history offers, in which order and with which
/// repeated, which extensions it refuses, and what each observes, all follow from hashing it.
pub struct Tiny {
	pub seed: u64,
}

/// What a [`Tiny`] history observes, with no derives: the search may not clone, compare, or
/// hash it.
pub struct Seen {
	/// Few classes, so many histories observe the same.
	pub class: u64,
	/// Events offered from this observation so every differential test exercises reading it.
	pub offers: Vec<u8>,
	pub bad: bool,
	pub odd: bool,
	pub goal: bool,
	pub quiet: Result<(), &'static str>,
}

impl ReplayHistory for Tiny {
	type Event = u8;
	type Observation = Seen;

	fn events(&self, _: &[u8], seen: &Seen, out: &mut Vec<u8>) {
		out.extend_from_slice(&seen.offers);
	}

	fn replay(&self, history: &[u8], cx: &mut ReplayRules) -> Result<Seen, Disabled> {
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
pub struct Log {
	/// Each history replayed, how many times, and whether it was accepted.
	pub replays: BTreeMap<Vec<u8>, (usize, bool)>,
	/// `invariant` calls.
	pub invariants: usize,
	/// `quiet` calls.
	pub quiets: usize,
	/// `goal` calls.
	pub goals: usize,
}

/// `model`, logging every replay and invariant check into a log the test keeps.
pub struct Recorded<P> {
	pub model: P,
	pub log: Arc<Mutex<Log>>,
}

impl<P: Probe> Recorded<P> {
	pub fn new(model: P) -> (Self, Arc<Mutex<Log>>) {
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

impl<P: Probe + ReplayHistory> ReplayHistory for Recorded<P> {
	type Event = u8;
	type Observation = P::Observation;

	fn events(&self, history: &[u8], observation: &P::Observation, out: &mut Vec<u8>) {
		self.model.events(history, observation, out);
	}

	fn replay(&self, history: &[u8], cx: &mut ReplayRules) -> Result<P::Observation, Disabled> {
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

	fn state_goal(&self, observation: &ReplayState<u8, Self::Observation>) -> bool {
		self.log.lock().unwrap().goals += 1;
		self.model.goal(&**observation)
	}

	fn state_key(&self, observation: &ReplayState<u8, Self::Observation>) -> u64 {
		self.model.key(&**observation)
	}
}

pub fn unwrap_log(log: Arc<Mutex<Log>>) -> Log {
	let log = Arc::into_inner(log).expect("the search dropped the model");
	log.into_inner().unwrap()
}

/// How often a search without a verdict replays each history on `threads` threads, one for each
/// `spread` histories of a level, walking the tree without the search. `offers` gives an accepted
/// history's distinct offers in order. Histories have up to `last` events, those past `depth` only
/// probed.
pub fn replays(
	offers: impl Fn(&[u8]) -> Option<Vec<u8>>,
	(depth, last): (usize, usize),
	threads: usize,
	spread: usize,
) -> BTreeMap<Vec<u8>, usize> {
	let workers = |histories: usize| (histories / spread).clamp(1, threads);
	/// What is left of a history's evaluation when the search comes to extend it.
	#[derive(Clone, Copy, PartialEq)]
	enum Left {
		Nothing,
		/// Its state, for its last offer.
		State,
		/// Its first offer's verdict.
		First,
		/// It offers nothing, and its quiet rule is checked.
		Settled,
	}
	let mut counts = BTreeMap::new();
	let mut replay = |path: &[u8], from: usize| {
		for end in from..=path.len() {
			*counts.entry(path[..end].to_vec()).or_default() += 1;
		}
	};
	replay(&[], 0);
	let root = if offers(&[]).unwrap().is_empty() {
		Left::Settled
	} else {
		Left::State
	};
	let mut level = vec![(vec![], root)];
	for length in 1..=last {
		let mut next = Vec::new();
		let alone = workers(level.len()) == 1;
		for (path, left) in &level {
			let events = offers(path).unwrap();
			let mut enabled = false;
			for (k, &event) in events.iter().enumerate() {
				let child = [&path[..], &[event]].concat();
				let ahead = *left == Left::First && k == 0;
				if !ahead {
					let carried = *left == Left::State && k + 1 == events.len();
					replay(&child, if carried { length } else { 0 });
				}
				let Some(grandchildren) = offers(&child) else { continue };
				enabled = true;
				if length > depth {
					break;
				}
				if length == last {
					continue;
				}
				let left = if ahead {
					Left::Nothing
				} else if grandchildren.is_empty() {
					Left::Settled
				} else if level.len() == 1 && events.len() == 1 {
					Left::State
				} else if alone && workers(next.len() + 1) > length + 1 {
					// Its first offer is left to the threads sharing the next level.
					Left::Nothing
				} else {
					replay(&[&child[..], &grandchildren[..1]].concat(), length + 1);
					Left::First
				};
				next.push((child, left));
			}
			// A state is used up by a refused last offer.
			if !enabled && *left != Left::Settled {
				replay(path, 0);
			}
		}
		level = next;
	}
	counts
}

/// A log's replays, without what each found.
pub fn counted(log: &Log) -> BTreeMap<Vec<u8>, usize> {
	(log.replays.iter())
		.map(|(path, &(count, _))| (path.clone(), count))
		.collect()
}

/// That `many` asked as much as `one` of the same histories, replaying each `expected` times.
pub fn assert_asked(mut many: Log, one: &Log, expected: &BTreeMap<Vec<u8>, usize>, context: impl Fn() -> String) {
	assert_eq!(counted(&many), *expected, "{}", context());
	for (path, (count, _)) in &mut many.replays {
		*count = one.replays.get(path).expect("one thread replays it too").0;
	}
	assert_eq!(many, *one, "{}", context());
}

pub fn check<P: Probe>(model: P, depth: usize) -> (Result<Stats, Violation<Vec<u8>>>, Log) {
	let (model, log) = Recorded::new(model);
	let result = native_history(model).up_to(depth).check().map(|report| report.stats);
	let result = result.map_err(|error| error.into_violation().expect("cut off at the depth without goals"));
	(result, unwrap_log(log))
}

pub const SEEDS: u64 = 1500;

/// A label for the coverage tally.
pub fn kind(result: &Result<Stats, Violation<Vec<u8>>>) -> String {
	match result {
		Ok(_) => "pass".to_string(),
		Err(broken) if broken.trace().is_empty() => format!("{} at 0", broken.rule),
		Err(broken) => broken.rule.to_string(),
	}
}
