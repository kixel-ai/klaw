//! The history search checked two independent ways: against a brute-force enumeration of
//! every event sequence over a small alphabet, and against the graph checker on a machine
//! whose state is the full history. Graph machines that merge equal observations or check a
//! history twice show the comparisons catch both.

// Keep independent oracle verdicts and coverage checks from being silently discarded.
#![deny(clippy::let_underscore_must_use)]

use crate::history_common as common;

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::hash::{Hash, Hasher};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use crate::history_common::{ReplayHistory, ReplayRules, ReplayState, native_history};
use common::{
	ALPHABET, Broken, Log, Probe, Recorded, SEEDS, Tiny, assert_asked, bare, broken, check, draw, judge, kind, replays,
	unwrap_log,
};

use klaw::builder::{Full, WithGoals};
use klaw::history::DepthPolicy;
use klaw::{Bound, Disabled, Error, Exceeded, Histories, Machine, Stats, Step, Uncovered, checker};

/// The rule a check without a bound broke, less its counts.
fn broke(error: Error<Vec<u8>>) -> Broken {
	bare(error.into_violation().expect("a broken rule"))
}

/// What a fresh replay says of an accepted history.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Judged {
	/// The replay rule or invariant broken.
	invariant: Result<(), &'static str>,
	quiet: Result<(), &'static str>,
	goal: bool,
}

/// A search's counts but its widest level, which [`Oracle`] does not say.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Counts {
	distinct: usize,
	generated: usize,
	depth: usize,
	refused: usize,
	quiet: usize,
}

impl From<Stats> for Counts {
	fn from(stats: Stats) -> Self {
		Self {
			distinct: stats.distinct,
			generated: stats.generated,
			depth: stats.depth,
			refused: stats.refused,
			quiet: stats.quiet,
		}
	}
}

/// An [`Exceeded`] the tests can build.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Past {
	bound: Bound,
	counts: Counts,
	levels: Vec<usize>,
	trace: Vec<u8>,
}

impl From<Box<Exceeded<Vec<u8>>>> for Past {
	fn from(exceeded: Box<Exceeded<Vec<u8>>>) -> Self {
		Self {
			bound: exceeded.bound,
			counts: exceeded.stats.into(),
			levels: exceeded.levels,
			trace: exceeded.trace,
		}
	}
}

/// Why a check without goals gave no pass.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Unpassed {
	Broken(Broken),
	Exceeded(Past),
}

impl From<Error<Vec<u8>>> for Unpassed {
	fn from(error: Error<Vec<u8>>) -> Self {
		match error {
			Error::Exceeded(exceeded) => Self::Exceeded(exceeded.into()),
			error => Self::Broken(broke(error)),
		}
	}
}

/// What a check returns, then `find` and `find_quiet`.
type Bounded = (Result<Counts, Unpassed>, [Result<Option<Vec<u8>>, Past>; 2]);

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
	#[must_use = "check the independent history oracle verdict"]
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
		if broken.events.len() != want.0 {
			return Err(format!("not a shortest history: {broken:?}, want {want:?}"));
		}
		let breaks = match (judge(model, &broken.events), want.1) {
			(Ok((observation, _)), true) => {
				model.quiet(&observation) == Err(broken.rule.as_ref()) && self.terminals.contains(&broken.events)
			}
			(Ok((_, invariant)), false) => invariant == Err(broken.rule.as_ref()),
			(Err(Disabled), _) => false,
		};
		if !breaks || !self.accepted.contains_key(&broken.events) {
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
		let counts = Counts {
			distinct,
			generated: distinct - 1 + parents.len(),
			depth: self.deepest().min(bound),
			refused,
			quiet: self.terminals.len(),
		};
		let past = self.witness(|history| !within(history)).map(|events| Past {
			bound: Bound::Depth(bound),
			counts,
			levels: (0..=bound)
				.map(|length| self.accepted.keys().filter(|history| history.len() == length).count())
				.collect(),
			trace: events.clone(),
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
			(Some((events, rule)), _) => Err(Unpassed::Broken(broken(rule.unwrap_err(), events.clone()))),
			(None, Some(past)) => Err(Unpassed::Exceeded(past.clone())),
			(None, None) => Ok(counts),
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

	/// Each distinct offer and the root are evaluated once. Rebuilding a state invokes
	/// every prefix again, including the root. Compute that cost from the enumerated
	/// tree, independently of traversal order. Graph machines already own their inputs.
	fn expected_replays(&self, search: Coverage) -> BTreeMap<Vec<u8>, (usize, bool)> {
		let mut counts: BTreeMap<_, _> = self
			.accepted
			.keys()
			.map(|h| (h.clone(), (1, true)))
			.chain(self.refused.iter().map(|h| (h.clone(), (1, false))))
			.collect();
		let Coverage::History { quiet } = search else {
			return counts;
		};
		let fanout: BTreeMap<_, _> = self
			.offers
			.iter()
			.map(|(h, events)| (h.as_slice(), events.iter().collect::<BTreeSet<_>>().len()))
			.collect();
		// Histories evaluated as their parent's first offer while the parent's state was live.
		let mut peeked = BTreeSet::new();
		// In this order, each history follows its parent.
		for (&path, &offers) in &fanout {
			let ahead = peeked.contains(path);
			let carried = !ahead
				&& path.split_last().is_none_or(|(_, parent)| {
					fanout[parent] == 1 && self.accepted.keys().filter(|h| h.len() == parent.len()).count() == 1
				});
			let peeks = !ahead && !carried && offers > 0;
			if peeks {
				peeked.insert([path, &self.offers[path][..1]].concat());
			}
			// One evaluated ahead is not settled while its own state is live.
			let uses = offers + usize::from(quiet && self.terminals.contains(path) && (offers > 0 || ahead));
			// A carried state can serve one offer, or the quiet check if there are none. Any other
			// serves only the first offer.
			let rebuilds = uses.saturating_sub(usize::from(carried || peeks));
			for end in 0..=path.len() {
				counts.get_mut(&path[..end]).unwrap().0 += rebuilds;
			}
		}
		counts
	}

	#[must_use = "check the independent history replay coverage"]
	fn expect_coverage(&self, log: &Log, search: Coverage) -> Result<(), String> {
		let expected = self.expected_replays(search);
		if expected == log.replays {
			Ok(())
		} else {
			Err(format!("expected {expected:?}, got {:?}", log.replays))
		}
	}

	/// A serial search that stopped early can only omit evaluations.
	fn expect_partial(&self, log: &Log, quiet: bool) {
		let expected = self.expected_replays(Coverage::History { quiet });
		for (path, &(count, accepted)) in &log.replays {
			let (max, want) = expected[path];
			assert_eq!(accepted, want, "acceptance of {path:?}");
			assert!(count <= max, "{path:?} replayed {count} times, expected at most {max}");
		}
	}
}

enum Coverage {
	Graph,
	History { quiet: bool },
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

impl<P> fmt::Debug for Graphed<P> {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.debug_struct("Graphed")
			.field("history", &self.history)
			.field("variant", &self.variant)
			.finish()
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

	fn step(&self, event: &u8, cx: Step<'_, Self>) -> klaw::Transition {
		let mut next = self.clone();
		next.history.push(*event);
		let Ok((observation, invariant)) = judge(&*self.model, &next.history) else {
			return cx.refuse();
		};
		next.observe(&observation, invariant);
		cx.replace(next).done()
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
		Err(error) => {
			let violation = error.violation().expect("unbounded without goals");
			Err(broken(violation.rule.clone(), violation.trace().events.clone()))
		}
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

fn find<P: Probe>(model: P, depth: usize, quiet: bool) -> (Option<Vec<u8>>, Log) {
	let (model, log) = Recorded::new(model);
	let search = native_history(model).up_to(depth);
	let result = if quiet {
		search.find_quiet(Probe::state_goal)
	} else {
		search.find(Probe::state_goal)
	};
	(result.expect("cut off at the depth"), unwrap_log(log))
}

/// What `check` returned, of which the graph checker counts the same: a pass's histories and
/// depth, or the broken rule and its history.
fn summary(result: &Result<Stats, Broken>) -> Result<(usize, usize), &Broken> {
	result.as_ref().map(|stats| (stats.distinct, stats.depth))
}

/// Every small drawn model at every depth up to three: `check` and `find` report what the
/// enumeration of its sequences says, rebuild only the necessary prefixes, evaluate
/// exactly the accepted and refused histories on complete searches, and agree
/// exactly with the graph checker on a machine keyed by the full history.
#[test]
fn verdicts_match_every_small_native_history() {
	let mut seen = BTreeMap::<String, usize>::new();
	for seed in 0..SEEDS {
		for depth in 0..=3 {
			let oracle = Oracle::new(&Tiny { seed }, depth);
			let context = || format!("seed {seed} depth {depth}: {oracle:?}");
			let tally = |seen: &mut BTreeMap<_, _>, kind: String| *seen.entry(kind).or_insert(0) += 1;
			if oracle.accepted.keys().any(|history| {
				let mut out = Vec::new();
				let obs = judge(&Tiny { seed }, history).unwrap().0;
				ReplayHistory::events(&Tiny { seed }, history, &obs, &mut out);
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
			let verdict = oracle
				.expect_check(&Tiny { seed }, &checked.clone().map_err(bare))
				.and_then(|()| {
					if complete {
						oracle.expect_coverage(&log, Coverage::History { quiet: true })?;
						if log.invariants != oracle.accepted.len() {
							return Err(format!("{} invariant checks", log.invariants));
						}
						if log.quiets != oracle.terminals.len() {
							return Err(format!("{} quiet checks", log.quiets));
						}
					} else {
						oracle.expect_partial(&log, true);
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
			let covered = native_history(recorded)
				.up_to(depth)
				.cover("goal", Probe::state_goal)
				.cover("empty", |_, _| true)
				.cover_quiet("quiet", |_, _| true)
				.cover_quiet("quiet goal", Probe::state_goal)
				.check();
			match (&checked, covered) {
				(Err(want), Err(Error::Violation(got))) => assert_eq!(*want, *got),
				(Ok(stats), result) => {
					oracle
						.expect_coverage(&calls.lock().unwrap(), Coverage::History { quiet: true })
						.unwrap();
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
							let got = report.witnesses().iter().map(|w| (w.name.as_ref(), Some(&w.path)));
							assert!(got.eq(want), "{:?} {}", report.witnesses(), context());
						}
						Err(Error::Uncovered(e)) => {
							tally(&mut seen, "uncovered".to_string());
							assert_eq!(&e.stats, stats, "{}", context());
							let reached = e.reached.iter().map(|goal| (goal.name.as_ref(), goal.depth));
							let want_reached = want
								.iter()
								.filter_map(|(name, path)| Some((*name, path.as_ref()?.len())));
							assert!(reached.eq(want_reached), "{e:?} {}", context());
							let missing = want.iter().filter(|(_, path)| path.is_none()).map(|(name, _)| *name);
							assert!(e.missing.iter().map(AsRef::as_ref).eq(missing), "{e:?} {}", context());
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
					None => oracle.expect_coverage(&log, Coverage::History { quiet }),
					Some(_) if log.goals > *asked => Err("asked twice".to_string()),
					Some(_) => {
						oracle.expect_partial(&log, quiet);
						Ok(())
					}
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

/// Eight events, few of them refused and fewer still breaking a rule, so a level holds hundreds
/// of histories and each thread claims several at once.
struct Wide {
	seed: u64,
}

impl ReplayHistory for Wide {
	type Event = u8;
	type Observation = Vec<u8>;

	fn events(&self, _: &[u8], _: &Vec<u8>, out: &mut Vec<u8>) {
		out.extend(0..8);
	}

	fn replay(&self, history: &[u8], _: &mut ReplayRules) -> Result<Vec<u8>, Disabled> {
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
		let offers = |path: &[u8]| {
			let (seen, _) = judge(&Wide { seed }, path).ok()?;
			let mut offers = Vec::new();
			Wide { seed }.events(path, &seen, &mut offers);
			Some(offers)
		};
		for threads in [1, 2, 5] {
			let (model, log) = Recorded::new(Wide { seed });
			let many = native_history(model)
				.up_to(4)
				.threads(threads)
				.check()
				.map(|report| report.stats);
			assert_eq!(
				many,
				one.clone().map_err(|broken| Error::Violation(Box::new(broken))),
				"seed {seed}"
			);
			if many.is_ok() {
				// One thread for each four histories, as the search spreads them.
				let expected = replays(offers, (4, 4), threads, 4);
				assert_asked(unwrap_log(log), &one_log, &expected, || {
					format!("seed {seed} threads {threads}")
				});
			}
		}
	}
	assert!(passed >= 5 && broke >= 5, "{passed} passed, {broke} broke");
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
					Ok(_) => oracle.expect_coverage(&log.lock().unwrap(), Coverage::Graph),
					Err(_) => Ok(()),
				});
			merged += usize::from(caught.is_err());

			let (result, log) = graph_check(Tiny { seed }, depth, Variant::Twice);
			if result.is_ok() {
				passes += 1;
				let log = log.lock().unwrap();
				oracle
					.expect_coverage(&log, Coverage::Graph)
					.expect_err("a second replay must be caught");
				assert!(log.replays[&vec![]].0 >= 2);
			}
		}
	}
	assert!(merged >= 100, "merging went unnoticed: {merged}");
	assert!(passes >= 100, "{passes}");

	// The exact graph search replays an offer repeated under one history once each time.
	let (result, log) = graph_check(Offers, 1, Variant::Exact);
	assert!(result.is_ok());
	let log = log.lock().unwrap();
	Oracle::new(&Offers, 1)
		.expect_coverage(&log, Coverage::Graph)
		.expect_err("repeated offers must be caught");
	let repeated: Vec<_> = log
		.replays
		.iter()
		.filter(|(_, (n, _))| *n > 1)
		.map(|(h, _)| h.as_slice())
		.collect();
	assert_eq!(repeated, [[0], [2]]);
}

/// Two histories observing the same, `[0]` and `[1]`, of which only the second leads to a
/// broken rule, at `[1, 2]`.
struct Fork;

/// The history's length, and whether it is `[1, 2]`.
struct Forked {
	len: usize,
	bad: bool,
}

impl ReplayHistory for Fork {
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

	fn replay(&self, history: &[u8], _: &mut ReplayRules) -> Result<Forked, Disabled> {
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
	assert_eq!(graph.unwrap_err().events, [1, 2]);

	// Merging `[1]` into `[0]` never extends it, so the rule goes unchecked.
	let (merged, _) = graph_check(Fork, 2, Variant::Merge);
	assert!(merged.is_ok());
	assert!(Oracle::new(&Fork, 2).expect_check(&Fork, &merged).is_err());
}

/// One level of offers, repeated and refused: `[2, 0, 2, 1, 0]`, refusing `0`.
struct Offers;

impl ReplayHistory for Offers {
	type Event = u8;
	type Observation = ();

	fn events(&self, _: &[u8], (): &(), out: &mut Vec<u8>) {
		out.extend([2, 0, 2, 1, 0]);
	}

	fn replay(&self, history: &[u8], _: &mut ReplayRules) -> Result<(), Disabled> {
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
			(vec![], (3, true)),
			(vec![0], (1, false)),
			(vec![1], (1, true)),
			(vec![2], (1, true))
		]
	);
	// The first history the goal holds of beyond the empty one is the first offered.
	let first = native_history(Offers).up_to(1).find(|_, _| true).unwrap();
	assert_eq!(first, Some(vec![]));
	struct Deeper(Offers);
	impl ReplayHistory for Deeper {
		type Event = u8;
		type Observation = usize;

		fn events(&self, history: &[u8], _: &usize, out: &mut Vec<u8>) {
			ReplayHistory::events(&self.0, history, &(), out);
		}

		fn replay(&self, history: &[u8], cx: &mut ReplayRules) -> Result<usize, Disabled> {
			self.0.replay(history, cx).map(|()| history.len())
		}
	}
	assert_eq!(
		native_history(Deeper(Offers)).up_to(1).find(|_, len| *len == 1),
		Ok(Some(vec![2]))
	);
}

/// Three histories of one event: `[0]` leads to a broken rule, `[1]` refuses its first offer
/// and accepts its second, and `[2]` deadlocks where `deadlock` is set.
struct Level {
	deadlock: bool,
}

impl ReplayHistory for Level {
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

	fn replay(&self, history: &[u8], _: &mut ReplayRules) -> Result<bool, Disabled> {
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
	assert_eq!(native_history(Offers).up_to(0).find(|_, _| true), Ok(Some(vec![])));

	struct Broke;
	impl ReplayHistory for Broke {
		type Event = u8;
		type Observation = ();

		fn events(&self, _: &[u8], (): &(), _: &mut Vec<u8>) {
			unreachable!("nothing is extended at depth zero");
		}

		fn replay(&self, _: &[u8], _: &mut ReplayRules) -> Result<(), Disabled> {
			Ok(())
		}

		fn invariant(&self, (): &()) -> Result<(), &'static str> {
			Err("Never")
		}
	}
	assert_eq!(
		native_history(Broke).up_to(0).check().map_err(broke),
		Err(broken("Never", vec![]))
	);
	assert_eq!(native_history(Broke).up_to(0).find(|_, _| false), Ok(None));
}

#[test]
#[should_panic(expected = "the empty history is disabled")]
fn panics_where_the_empty_history_is_disabled() {
	struct Never;
	impl ReplayHistory for Never {
		type Event = u8;
		type Observation = ();

		fn events(&self, _: &[u8], (): &(), _: &mut Vec<u8>) {}

		fn replay(&self, _: &[u8], _: &mut ReplayRules) -> Result<(), Disabled> {
			Err(Disabled)
		}
	}
	drop(native_history(Never).up_to(1).check());
}

/// A counter its model caps at `limit`, whose increments never check it.
struct Counter {
	limit: usize,
}

impl ReplayHistory for Counter {
	type Event = ();
	type Observation = usize;

	fn events(&self, _: &[()], _: &usize, out: &mut Vec<()>) {
		out.push(());
	}

	fn replay(&self, history: &[()], _: &mut ReplayRules) -> Result<usize, Disabled> {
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
	let broken = native_history(Counter { limit: 2 })
		.up_to(5)
		.find(|model, count| ReplayHistory::invariant(&model.0, &**count) == Err("AtMostLimit"))
		.unwrap()
		.unwrap();
	assert_eq!(broken.len(), 3);
	assert_eq!(
		native_history(Counter { limit: 2 })
			.up_to(5)
			.find(|_, count| *count == 5)
			.unwrap()
			.unwrap()
			.len(),
		5
	);
	assert_eq!(
		native_history(Counter { limit: 2 })
			.up_to(5)
			.find(|_, count| *count == 6),
		Ok(None)
	);

	let broken = native_history(Counter { limit: 2 }).up_to(5).check().unwrap_err();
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

impl ReplayHistory for Ends {
	type Event = u8;
	type Observation = Vec<u8>;

	fn events(&self, history: &[u8], _: &Vec<u8>, out: &mut Vec<u8>) {
		match history {
			[] => out.extend([0, 1, 2]),
			[1] => out.push(2),
			_ => {}
		}
	}

	fn replay(&self, history: &[u8], _: &mut ReplayRules) -> Result<Vec<u8>, Disabled> {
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

#[derive(Clone, Copy)]
struct BufferedQuietOrder {
	quiet_panic: bool,
	quiet_failure: bool,
	early_failure: bool,
}

impl ReplayHistory for BufferedQuietOrder {
	type Event = u8;
	type Observation = Vec<u8>;

	fn events(&self, history: &[u8], _: &Vec<u8>, out: &mut Vec<u8>) {
		match history {
			[] => out.extend([0, 1]),
			[0] if self.quiet_failure => {}
			[0] if self.quiet_panic => out.push(2),
			[1] if self.quiet_failure || self.early_failure => {}
			[1] if self.quiet_panic => {}
			[1] => out.push(2),
			_ => {}
		}
	}

	fn replay(&self, history: &[u8], _: &mut ReplayRules) -> Result<Vec<u8>, Disabled> {
		Ok(history.to_vec())
	}

	fn invariant(&self, history: &Vec<u8>) -> Result<(), &'static str> {
		if (self.early_failure && history.as_slice() == [0])
			|| (self.quiet_panic && history.as_slice() == [0, 2])
			|| (!self.early_failure && !self.quiet_panic && history.as_slice() == [1, 2])
		{
			Err("Bad")
		} else {
			Ok(())
		}
	}

	fn quiet(&self, history: &Vec<u8>) -> Result<(), &'static str> {
		if history.as_slice() == [0] && self.quiet_failure {
			Err("Deadlock")
		} else if history.as_slice() == [1] && self.quiet_panic {
			panic!("quiet panic")
		} else {
			Ok(())
		}
	}
}

#[test]
fn buffered_quiet_failure_keeps_shortest_precedence() {
	for threads in [None, Some(4)] {
		let search = native_history(BufferedQuietOrder {
			quiet_panic: false,
			quiet_failure: true,
			early_failure: false,
		})
		.up_to(2);
		let result = match threads {
			None => search.check(),
			Some(threads) => search.threads(threads).check(),
		}
		.map_err(broke);
		assert_eq!(result, Err(broken("Deadlock", vec![0])));
	}
}

#[test]
fn buffered_quiet_panic_keeps_shortest_precedence() {
	for threads in [None, Some(4)] {
		let result = catch_unwind(AssertUnwindSafe(|| {
			let search = native_history(BufferedQuietOrder {
				quiet_panic: true,
				quiet_failure: false,
				early_failure: false,
			})
			.up_to(2);
			match threads {
				None => search.check(),
				Some(threads) => search.threads(threads).check(),
			}
		}));
		assert!(result.is_err());
	}
}

#[test]
fn earlier_failure_hides_buffered_quiet_panic() {
	for threads in [None, Some(4)] {
		let search = native_history(BufferedQuietOrder {
			quiet_panic: true,
			quiet_failure: false,
			early_failure: true,
		})
		.up_to(2);
		let result = match threads {
			None => search.check(),
			Some(threads) => search.threads(threads).check(),
		}
		.map_err(broke);
		assert_eq!(result, Err(broken("Bad", vec![0])));
	}
}

struct KeyedOfferLeak;

impl ReplayHistory for KeyedOfferLeak {
	type Event = u8;
	type Observation = Vec<u8>;

	fn events(&self, history: &[u8], _: &Vec<u8>, out: &mut Vec<u8>) {
		match history {
			[] => out.extend([0, 1, 2]),
			[1] => out.push(9),
			_ => {}
		}
	}

	fn replay(&self, history: &[u8], _: &mut ReplayRules) -> Result<Vec<u8>, Disabled> {
		Ok(history.to_vec())
	}

	fn quiet(&self, history: &Vec<u8>) -> Result<(), &'static str> {
		if history.as_slice() == [2] {
			Err("Deadlock")
		} else {
			Ok(())
		}
	}
}

#[test]
fn keyed_serial_drops_offers_from_a_merged_sibling() {
	let result = native_history(KeyedOfferLeak)
		.up_to(2)
		.key(|history| history.first().map_or(255, |event| event / 2))
		.assume_sound()
		.check()
		.map_err(broke);
	assert_eq!(result, Err(broken("Deadlock", vec![2])));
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
		let got = got.map_err(bare);
		assert_eq!(oracle.expect_check(&model, &got), Ok(()), "case {index}");
		assert_eq!(
			summary(&got).map_err(|broken| (broken.rule.as_ref(), broken.events.clone())),
			want,
			"case {index}"
		);
		assert_eq!(
			summary(&graph_check(model, 2, Variant::Exact).0),
			summary(&got),
			"case {index}"
		);
		if got.is_ok() {
			assert_eq!(oracle.expect_coverage(&log, Coverage::History { quiet: true }), Ok(()));
			// Only the terminal histories shorter than the depth are replayed again.
			assert_eq!(log.replays[&vec![0]].0, 1);
			assert_eq!(log.replays[&vec![1, 2]].0, 1);
			assert_eq!(log.quiets, 2);
		}
	}
}

/// A terminal witness counts only if the rules pass, even with another goal missing.
#[test]
fn covered_terminal_histories() {
	fn search(model: Ends, terminal: &[u8]) -> Histories<'_, common::NativeModel<Ends>, DepthPolicy, Full, WithGoals> {
		native_history(model)
			.up_to(2)
			.cover("end", move |_, path| path == terminal)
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
				let Err(Error::Uncovered(report)) = missing else {
					panic!("{missing:?}")
				};
				assert_eq!(report.missing, ["missing"]);
				assert_eq!((report.reached[0].name.as_ref(), report.reached[0].depth), ("end", 1));
			}
			Err(rule) => {
				let broken = broken(rule, terminal);
				assert_eq!(broke(covered.unwrap_err()), broken);
				assert_eq!(broke(missing.unwrap_err()), broken);
			}
		}
	}
}

/// A root no event extends is terminal below any positive depth, and never at depth zero.
#[test]
fn quiet_root_native_history() {
	struct Root(Result<(), &'static str>);
	impl ReplayHistory for Root {
		type Event = u8;
		type Observation = ();

		fn events(&self, _: &[u8], (): &(), _: &mut Vec<u8>) {}

		fn replay(&self, _: &[u8], _: &mut ReplayRules) -> Result<(), Disabled> {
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
	assert_eq!((log.replays[&vec![]].0, log.quiets), (1, 1));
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
	drop(
		native_history(Counter { limit: 2 })
			.up_to(1)
			.cover("same", |_, _| true)
			.cover_quiet("same", |_, _| false),
	);
}

#[test]
fn error_accessors_distinguish_broken_rules_from_uncovered_goals() {
	// Broken rule: `violation`, `into_violation`, and `rule` return the broken rule and history.
	let err = native_history(Fork).up_to(2).check().unwrap_err();
	assert_eq!(err.rule(), Some("Bad"));
	assert_ne!(err.rule(), Some("Other"));
	assert_eq!(err.violation().unwrap().rule, "Bad");
	assert_eq!(err.violation().unwrap().trace(), &[1, 2]);
	let owned = err.into_violation().unwrap();
	assert_eq!(owned.rule, "Bad");
	assert_eq!(owned.trace(), &[1, 2]);

	// Passing check: negative control sees no broken rule.
	let ok = native_history(Fork).up_to(1).check();
	assert_eq!(ok.as_ref().err().and_then(Error::rule), None);

	// Uncovered goals: not a broken rule, so accessors return `None`.
	let uncovered = native_history(Fork)
		.up_to(1)
		.cover("never", |_, _| false)
		.check()
		.unwrap_err();
	assert!(matches!(uncovered, Error::Uncovered(_)));
	assert_eq!(uncovered.rule(), None);
	assert!(uncovered.violation().is_none());
	assert!(uncovered.into_violation().is_none());
}

#[test]
fn coverage_keeps_owned_goal_names() {
	let search = || {
		let mut search: Histories<'_, common::NativeModel<Ends>, DepthPolicy, Full, WithGoals> =
			native_history(Ends::default())
				.up_to(3)
				.audit()
				.cover("peer-0", |_, path| path == &[0]);
		for i in 1..=2 {
			search = search.cover(format!("peer-{i}"), move |_, path| path == &[i]);
		}
		search.cover_quiet(format!("done-{}", 2), |_, path| path == &[1, 2])
	};
	let report = search().check().unwrap();
	let names = report.witnesses().iter().map(|w| w.name.as_ref());
	assert!(names.eq(["peer-0", "peer-1", "peer-2", "done-2"]));
	assert_eq!(report.witness("done-2").unwrap(), &[1, 2]);

	let error = search()
		.cover_quiet(format!("peer-{}", 3), |_, _| false)
		.check()
		.unwrap_err();
	let uncovered = error.into_uncovered().unwrap();
	assert_eq!(uncovered.missing, ["peer-3"]);
	let reached = uncovered.reached.iter().map(|goal| (goal.name.as_ref(), goal.depth));
	let witnesses = report.witnesses().iter().map(|w| (w.name.as_ref(), w.path.len()));
	assert!(reached.eq(witnesses));
}

/// Every error a history search has reads the same through `unwrap` as through `Display`.
#[test]
fn errors_debug_as_they_display() {
	let violation = native_history(Fork).up_to(2).check().unwrap_err();
	assert_eq!(violation.to_string(), "Bad broken after 2 events: [1, 2]");
	assert_eq!(format!("{violation:?}"), violation.to_string());
	assert_eq!(format!("{:?}", violation.violation().unwrap()), violation.to_string());

	let uncovered = native_history(Fork)
		.up_to(1)
		.cover("never", |_, _| false)
		.check()
		.unwrap_err();
	assert!(uncovered.to_string().starts_with("uncovered goals [\"never\"] after "));
	assert_eq!(format!("{uncovered:?}"), uncovered.to_string());
	let Error::Uncovered(report) = &uncovered else {
		panic!("{uncovered}");
	};
	let report: &Uncovered = report;
	assert_eq!(format!("{report:?}"), report.to_string());

	let bounded = || native_history(Counter { limit: 9 }).max_depth(1);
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
	impl ReplayHistory for Sorting {
		type Event = u8;
		type Observation = Vec<u8>;

		fn events(&self, _: &[u8], _: &Vec<u8>, out: &mut Vec<u8>) {
			assert!(out.is_empty(), "events buffer must start empty");
			out.extend([2, 1]);
			out.sort_unstable();
		}

		fn replay(&self, history: &[u8], _: &mut ReplayRules) -> Result<Vec<u8>, Disabled> {
			Ok(history.to_vec())
		}

		fn invariant(&self, path: &Vec<u8>) -> Result<(), &'static str> {
			if path == &[1, 2] { Err("Crossed") } else { Ok(()) }
		}
	}

	let plain = native_history(Sorting).up_to(2).check().unwrap_err();
	let threaded = native_history(Sorting).up_to(2).threads(2).check().unwrap_err();
	let audited = native_history(Sorting).up_to(2).audit().check().unwrap_err();
	assert_eq!(plain, threaded);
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
	impl ReplayHistory for Retransmit {
		type Event = u8;
		type Observation = usize;

		fn events(&self, _: &[u8], sent: &usize, out: &mut Vec<u8>) {
			if self.limit.is_none_or(|limit| *sent <= limit) {
				out.push(0);
			}
		}

		fn replay(&self, history: &[u8], _: &mut ReplayRules) -> Result<usize, Disabled> {
			Ok(history.len())
		}

		fn quiet(&self, _: &usize) -> Result<(), &'static str> {
			Ok(())
		}
	}

	let forever = || native_history(Retransmit { limit: None }).up_to(3);
	assert_eq!(forever().check().unwrap().stats.quiet, 0);
	let Err(Error::Uncovered(uncovered)) = forever().cover_quiet("done", |_, _| true).check() else {
		panic!("a history cut off at the depth is not quiet");
	};
	assert_eq!(uncovered.missing, ["done"]);
	assert_eq!(uncovered.stats.quiet, 0);
	assert_eq!(forever().find_quiet(|_, _| true), Ok(None));
	// The history at the depth still witnesses the goal.
	assert_eq!(forever().find(|_, sent| *sent == 3), Ok(Some(vec![0; 3])));

	let bounded = || native_history(Retransmit { limit: Some(1) }).up_to(3);
	assert_eq!(bounded().check().unwrap().stats.quiet, 1);
	// Only the terminal history, after two sends, is ever called quiet.
	let covered = (bounded().audit())
		.cover_quiet("done", |_, sent| {
			assert_eq!(*sent, 2, "told {sent} sends are quiet");
			true
		})
		.check()
		.unwrap();
	assert_eq!(covered.witness("done").unwrap(), &[0; 2]);
	assert_eq!(bounded().find_quiet(|_, _| true), Ok(Some(vec![0; 2])));
}

/// Offers `0, 1, 2` after every history except `[2]`, which is terminal, and counts replays.
struct Counted {
	replays: Rc<std::cell::Cell<usize>>,
}

impl ReplayHistory for Counted {
	type Event = u8;
	type Observation = Vec<u8>;

	fn events(&self, history: &[u8], _: &Vec<u8>, out: &mut Vec<u8>) {
		if history != [2] {
			out.extend(0..3);
		}
	}

	fn replay(&self, history: &[u8], _: &mut ReplayRules) -> Result<Vec<u8>, Disabled> {
		self.replays.set(self.replays.get() + 1);
		Ok(history.to_vec())
	}
}

/// `find` returns as soon as its goal holds, replaying no terminal history again, and
/// `find_quiet` as soon as a terminal history is confirmed. Earlier histories of the witness's length
/// have already taken their own first offer by then, and it takes none itself.
#[test]
fn find_stops_at_its_witness() {
	let replays = |depth: usize, quiet: bool, goal: fn(&[u8]) -> bool| {
		let replays = Rc::default();
		let model = Counted {
			replays: Rc::clone(&replays),
		};
		let search = native_history(model).up_to(depth);
		let found = if quiet {
			search.find_quiet(|_, seen| goal(seen))
		} else {
			search.find(|_, seen| goal(seen))
		};
		(found.unwrap(), replays.get())
	};

	// The final root offer consumes the root. Each child evaluated on its own turn that offers
	// anything also takes its first step at once, which leaves `[0, 0]` and `[1, 0]` nothing to do
	// on theirs, nor the first child of each of the four others. The rest rebuild every prefix.
	let first = 1 + 2 * 2 + 1 + 2;
	let second = first + 4 * (3 + 1);
	let third = second + 14 * 4;
	assert_eq!(replays(3, false, |_| false), (None, third));
	assert_eq!(
		replays(3, false, |seen| seen == [0, 0, 0]),
		(Some(vec![0, 0, 0]), second + 4)
	);
	assert_eq!(replays(3, false, |seen| seen == [0]), (Some(vec![0]), 3));
	assert_eq!(
		replays(3, false, |seen| seen == [1, 0]),
		(Some(vec![1, 0]), first + 2 * (3 + 1))
	);
	// Settling the terminal history reuses the state of [2].
	assert_eq!(replays(3, false, |seen| seen == [2]), (Some(vec![2]), first));
	assert_eq!(replays(3, true, |seen| seen == [2]), (Some(vec![2]), second));
	assert_eq!(replays(3, true, |seen| seen != [2]), (None, third));
}

/// Each predicate is asked once of each history it applies to, and may borrow a local, though the
/// model is not `Sync`.
#[test]
fn goals_are_asked_once() {
	let calls = Mutex::new(Vec::new());
	let model = Counted { replays: Rc::default() };
	let report = native_history(model)
		.up_to(2)
		.cover("deep", |_, seen| {
			calls.lock().unwrap().push(("deep", (**seen).clone()));
			seen == &[1, 2]
		})
		.cover_quiet("end", |_, seen| {
			calls.lock().unwrap().push(("end", (**seen).clone()));
			true
		});
	// The default quiet rule breaks at `[2]`, after both goals were asked.
	assert_eq!(report.check().unwrap_err().rule(), Some("Deadlock"));
	let calls = calls.into_inner().unwrap();
	assert_eq!(calls.iter().filter(|(name, _)| *name == "end").count(), 1);
	assert!(calls.contains(&("end", vec![2])));
	let deep: BTreeSet<_> = calls.iter().filter(|(name, _)| *name == "deep").collect();
	assert_eq!(deep.len() + 1, calls.len(), "{calls:?}");
}

/// Offers `0, 1, 2` after every history, refusing any that repeats an event running, and counts
/// replays.
struct Turns<'a> {
	replays: &'a AtomicUsize,
	/// The longest history accepted.
	longest: usize,
}

impl ReplayHistory for Turns<'_> {
	type Event = u8;
	type Observation = Vec<u8>;

	fn events(&self, _: &[u8], _: &Vec<u8>, out: &mut Vec<u8>) {
		out.extend(0..3);
	}

	fn replay(&self, history: &[u8], _: &mut ReplayRules) -> Result<Vec<u8>, Disabled> {
		self.replays.fetch_add(1, Ordering::Relaxed);
		if history.len() > self.longest || history.windows(2).any(|pair| pair[0] == pair[1]) {
			return Err(Disabled);
		}
		Ok(history.to_vec())
	}

	fn invariant(&self, seen: &Vec<u8>) -> Result<(), &'static str> {
		if *seen == [2, 0, 1, 0, 1] { Err("Taken") } else { Ok(()) }
	}

	fn quiet(&self, _: &Vec<u8>) -> Result<(), &'static str> {
		Ok(())
	}
}

/// Threads, the audit, the bound on histories, and the depth end a check as one thread does in
/// whatever order they are set. None is dropped: an audit replays twice, and the bounds bind.
#[test]
fn threads_and_bounds_come_in_any_order() {
	let four = 4;
	let mut ended = BTreeSet::new();
	for (longest, depth, most) in [(4, 4, 1000), (4, 3, 1000), (4, 4, 30), (9, 5, 1000), (9, 5, 40)] {
		macro_rules! run {
			($($set:ident($($to:expr)?)).+) => {{
				let replays = AtomicUsize::new(0);
				let result = native_history(Turns { replays: &replays, longest }).$($set($($to)?)).+.check();
				(result, replays.into_inner())
			}};
		}
		// Each as `$depth` names it.
		macro_rules! orders {
			($depth:ident) => {{
				let plain = run!($depth(depth).max_histories(most));
				let one = run!($depth(depth).max_histories(most).audit());
				assert_eq!(one.0, plain.0);
				// Each root offer has its own fresh initialization under audit.
				assert_eq!(one.1, 2 * (plain.1 + 1), "audit replays every path twice");
				let label = match &one.0 {
					Ok(_) => "pass".to_string(),
					Err(Error::Exceeded(exceeded)) => format!("{:?}", exceeded.bound),
					Err(error) => error.rule().unwrap().to_string(),
				};
				let orders = [
					run!(threads(four).$depth(depth).max_histories(most).audit()),
					run!(threads(four).audit().max_histories(most).$depth(depth)),
					run!($depth(depth).threads(four).audit().max_histories(most)),
					run!($depth(depth).audit().max_histories(most).threads(four)),
					run!(audit().threads(four).$depth(depth).max_histories(most)),
					run!(max_histories(most).threads(four).audit().$depth(depth)),
					run!(audit().max_histories(most).threads(four).$depth(depth)),
					run!(parallel().audit().$depth(depth).threads(four).max_histories(most)),
				];
				for (order, many) in orders.iter().enumerate() {
					let context = format!("longest {longest} depth {depth} most {most} order {order}: {label}");
					assert_eq!(many.0, one.0, "{context}");
					// A failing check may replay more of its last level.
					match one.0 {
						Ok(_) => assert_eq!(many.1, one.1, "{context}"),
						Err(_) => assert!(many.1 >= one.1, "{context}"),
					}
				}
				ended.insert(label);
			}};
		}
		orders!(max_depth);
		orders!(up_to);
	}
	let expected = ["Depth(3)", "Histories(30)", "Histories(40)", "Taken", "pass"];
	assert_eq!(ended.iter().map(String::as_str).collect::<Vec<_>>(), expected);
}

#[test]
fn threads_allow_registered_goals_in_any_order() {
	let serial = native_history(WideGoals { depth: 1 })
		.max_depth(1)
		.cover_quiet("one", |_, _| true)
		.check();
	let before = native_history(WideGoals { depth: 1 })
		.max_depth(1)
		.cover_quiet("one", |_, _| true)
		.threads(4)
		.check();
	let after = native_history(WideGoals { depth: 1 })
		.max_depth(1)
		.threads(4)
		.cover_quiet("one", |_, _| true)
		.check();
	assert_eq!(before, serial);
	assert_eq!(after, serial);
}

/// A wide, finite history tree that makes the threaded worker path observable at depth two.
struct WideGoals {
	depth: usize,
}

impl ReplayHistory for WideGoals {
	type Event = u8;
	type Observation = Vec<u8>;

	fn events(&self, history: &[u8], _: &Vec<u8>, out: &mut Vec<u8>) {
		if history.len() < self.depth {
			out.extend(0..16);
		}
	}

	fn replay(&self, history: &[u8], _: &mut ReplayRules) -> Result<Vec<u8>, Disabled> {
		if history.last() == Some(&15) {
			return Err(Disabled);
		}
		Ok(history.to_vec())
	}

	fn quiet(&self, _: &Vec<u8>) -> Result<(), &'static str> {
		Ok(())
	}
}

/// A wide model whose replay changes one observation on its second call per history.
struct FlickerWide {
	calls: Mutex<BTreeMap<Vec<u8>, usize>>,
}

impl ReplayHistory for FlickerWide {
	type Event = u8;
	type Observation = Vec<u8>;

	fn events(&self, history: &[u8], _: &Vec<u8>, out: &mut Vec<u8>) {
		if history.len() < 2 {
			out.extend(0..16);
		}
	}

	fn replay(&self, history: &[u8], _: &mut ReplayRules) -> Result<Vec<u8>, Disabled> {
		let mut calls = self.calls.lock().unwrap();
		let count = calls.entry(history.to_vec()).or_default();
		let before = *count;
		*count += 1;
		let mut observation = history.to_vec();
		if history == [0, 0] && before == 1 {
			observation.push(255);
		}
		Ok(observation)
	}

	fn quiet(&self, _: &Vec<u8>) -> Result<(), &'static str> {
		Ok(())
	}
}

#[test]
fn threaded_cover_and_find_match_serial_results() {
	let serial = native_history(WideGoals { depth: 2 })
		.max_depth(2)
		.cover("deep", |_, seen| seen.len() == 2 && seen[1] == 7)
		.cover_quiet("quiet", |_, seen| seen == &[0, 0])
		.check();
	for threads in [1, 2, 4] {
		let parallel = native_history(WideGoals { depth: 2 })
			.max_depth(2)
			.cover("deep", |_, seen| seen.len() == 2 && seen[1] == 7)
			.cover_quiet("quiet", |_, seen| seen == &[0, 0])
			.audit()
			.threads(threads)
			.check();
		assert_eq!(parallel, serial, "threads {threads}");
	}

	let find = native_history(WideGoals { depth: 2 })
		.up_to(2)
		.find(|_, seen| seen == &[0, 7]);
	for threads in [1, 2, 4] {
		let threaded_find = native_history(WideGoals { depth: 2 })
			.up_to(2)
			.threads(threads)
			.find(|_, seen| seen == &[0, 7]);
		assert_eq!(threaded_find, find, "threads {threads}");
	}

	let quiet = native_history(WideGoals { depth: 2 })
		.max_depth(2)
		.find_quiet(|_, seen| seen == &[0, 0]);
	let threaded_quiet = native_history(WideGoals { depth: 2 })
		.max_depth(2)
		.audit()
		.threads(4)
		.find_quiet(|_, seen| seen == &[0, 0]);
	assert_eq!(threaded_quiet, quiet);
}

#[test]
fn threaded_find_respects_max_histories_before_goal() {
	let serial = native_history(WideGoals { depth: 2 })
		.up_to(2)
		.max_histories(16)
		.find(|_, seen| seen.len() == 2);
	let parallel = native_history(WideGoals { depth: 2 })
		.up_to(2)
		.max_histories(16)
		.threads(4)
		.find(|_, seen| seen.len() == 2);
	assert_eq!(
		parallel.as_ref().map_err(|error| Past::from(error.clone())),
		serial.as_ref().map_err(|error| Past::from(error.clone()))
	);
	assert!(matches!(parallel, Err(error) if error.bound == Bound::Histories(16)));

	let serial = native_history(WideGoals { depth: 3 })
		.max_depth(2)
		.find(|_, seen| seen.len() == 3);
	let parallel = native_history(WideGoals { depth: 3 })
		.max_depth(2)
		.threads(4)
		.find(|_, seen| seen.len() == 3);
	assert_eq!(
		parallel.as_ref().map_err(|error| Past::from(error.clone())),
		serial.as_ref().map_err(|error| Past::from(error.clone()))
	);
	assert!(matches!(parallel, Err(error) if error.bound == Bound::Depth(2)));
}

#[test]
fn threaded_uncovered_goals_match_serial_error() {
	let serial = native_history(WideGoals { depth: 2 })
		.up_to(2)
		.cover("missing", |_, seen| seen == &[99])
		.check();
	let parallel = native_history(WideGoals { depth: 2 })
		.up_to(2)
		.threads(4)
		.cover("missing", |_, seen| seen == &[99])
		.check();
	assert_eq!(parallel, serial);
}

#[test]
fn threaded_cover_ignores_a_goal_panic_after_an_earlier_hit() {
	let goal = |_: &common::NativeModel<WideGoals>, seen: &ReplayState<u8, Vec<u8>>| {
		if seen == &[0, 1] {
			panic!("deferred goal panic");
		}
		seen == &[0, 0]
	};
	let serial = native_history(WideGoals { depth: 2 })
		.up_to(2)
		.cover("goal", goal)
		.check();
	let parallel = native_history(WideGoals { depth: 2 })
		.up_to(2)
		.cover("goal", goal)
		.threads(4)
		.check();
	assert_eq!(parallel, serial);
	assert!(parallel.is_ok());
}

#[test]
fn threaded_cover_keeps_an_unreached_goal_panic() {
	let run = |threads| {
		catch_unwind(AssertUnwindSafe(|| {
			let search = native_history(WideGoals { depth: 2 })
				.up_to(2)
				.cover("goal", |_, seen| {
					if seen == &[0, 2] {
						panic!("unreached goal panic");
					}
					false
				});
			if let Some(threads) = threads {
				search.threads(threads).check()
			} else {
				search.check()
			}
		}))
	};
	assert!(run(None).is_err());
	assert!(run(Some(4)).is_err());
}

#[test]
fn threaded_audit_catches_goal_replay_nondeterminism() {
	let run = |threads| {
		catch_unwind(AssertUnwindSafe(|| {
			let search = native_history(FlickerWide {
				calls: Mutex::new(BTreeMap::new()),
			})
			.max_depth(2)
			.audit()
			.cover("goal", |_, seen| seen == &[0, 0]);
			if let Some(threads) = threads {
				search.threads(threads).check()
			} else {
				search.check()
			}
		}))
	};
	assert!(run(None).is_err());
	assert!(run(Some(4)).is_err());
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

			let (model, log) = Recorded::new(Tiny { seed });
			let checked = (native_history(model).max_depth(bound).check())
				.map(|report| Counts::from(report.stats))
				.map_err(Unpassed::from);
			assert_eq!(checked, want_check, "{}", context());
			let log = log.lock().unwrap();
			oracle.expect_partial(&log, true);
			if !matches!(checked, Err(Unpassed::Broken(_))) {
				// Every terminal history ran its quiet rule, and none past the bound its invariant.
				let within = oracle.accepted.keys().filter(|h| h.len() <= bound).count();
				assert_eq!((log.quiets, log.invariants), (oracle.terminals.len(), within));
				if oracle.terminals.iter().any(|h| h.len() == bound) {
					*seen.entry("quiet at the bound").or_default() += 1;
				}
			}
			let audited = native_history(Tiny { seed }).max_depth(bound).audit().check();
			assert_eq!(
				audited.map(|report| Counts::from(report.stats)).map_err(Unpassed::from),
				checked,
				"{}",
				context()
			);

			let search = || native_history(Tiny { seed }).max_depth(bound);
			let found = [search().find(Probe::state_goal), search().find_quiet(Probe::state_goal)];
			let normalized = found.clone().map(|found| found.map_err(Past::from));
			assert_eq!(normalized, want_find, "{}", context());

			// Goals are judged only once the rules and the bound pass.
			for quiet in [false, true] {
				let covered = if quiet {
					search().cover_quiet("goal", Probe::state_goal)
				} else {
					search().cover("goal", Probe::state_goal)
				};
				let goal = oracle.witness(|history| oracle.goal(history, quiet));
				match (&checked, covered.check(), goal) {
					(Err(want), Err(got), _) => assert_eq!(&Unpassed::from(got), want),
					(Ok(_), Ok(report), Some(goal)) => assert_eq!(report.witness("goal"), Some(goal)),
					(Ok(_), Err(Error::Uncovered(_)), None) => {}
					other => panic!("{other:?}: {}", context()),
				}
			}

			let longer = oracle.accepted.keys().any(|h| h.len() > bound);
			for (kind, saw) in [
				("pass", checked.is_ok()),
				("exceeded", matches!(checked, Err(Unpassed::Exceeded(_)))),
				(
					"broken before exceeded",
					longer && matches!(checked, Err(Unpassed::Broken(_))),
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
	impl ReplayHistory for Two {
		type Event = u8;
		type Observation = usize;

		fn events(&self, _: &[u8], len: &usize, out: &mut Vec<u8>) {
			if *len < 2 {
				out.push(0);
			}
		}

		fn replay(&self, history: &[u8], _: &mut ReplayRules) -> Result<usize, Disabled> {
			Ok(history.len())
		}
	}

	assert_eq!(native_history(Two).up_to(2).check().unwrap().stats.quiet, 0);
	assert_eq!(
		native_history(Two).max_depth(2).check().unwrap_err().rule(),
		Some("Deadlock")
	);
	assert_eq!(native_history(Two).up_to(2).find_quiet(|_, _| true), Ok(None));
	assert_eq!(
		native_history(Two).max_depth(2).find_quiet(|_, _| true),
		Ok(Some(vec![0, 0]))
	);

	let err = native_history(Two).max_depth(1).check().unwrap_err();
	assert_eq!((err.rule(), err.violation()), (None, None));
	assert_eq!(
		err.to_string(),
		"Depth(1) exceeded after 2 distinct histories, per depth [1, 1], reaching: [0, 0]"
	);
	// The largest depth has no longer one to probe, and never overflows.
	assert_eq!(native_history(Two).max_depth(usize::MAX).find(|_, _| false), Ok(None));
}

/// Offers `0` and `1` for two events, breaking replay rules after `[1]`, then refuses a third.
struct Midway {
	impure: bool,
}

impl ReplayHistory for Midway {
	type Event = u8;
	type Observation = ();

	fn events(&self, _: &[u8], (): &(), out: &mut Vec<u8>) {
		out.extend([0, 1]);
	}

	fn replay(&self, history: &[u8], cx: &mut ReplayRules) -> Result<(), Disabled> {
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
		native_history(Midway { impure: false })
			.max_depth(2)
			.check()
			.map_err(broke),
		Err(broken("First", vec![1]))
	);
	let past = |model: &common::NativeModel<Midway>, _: &_| !model.0.impure;
	assert_eq!(
		native_history(Midway { impure: false }).max_depth(2).find_quiet(past),
		Ok(Some(vec![0, 0]))
	);
}

#[test]
#[should_panic(expected = "`replay` refused [0, 0, 0] but broke rule \"Impure\"")]
fn a_refused_replay_breaking_a_rule_panics() {
	drop(native_history(Midway { impure: true }).max_depth(2).check());
}

#[test]
fn max_histories_of_zero_admits_nothing() {
	let Err(Error::Exceeded(exceeded)) = native_history(Broken0).max_histories(0).up_to(3).check() else {
		panic!("expected the empty history past the bound");
	};
	assert_eq!((exceeded.bound, exceeded.stats.distinct), (Bound::Histories(0), 0));
	assert_eq!((&exceeded.levels[..], exceeded.trace.len()), (&[0][..], 0));
	assert!(
		native_history(Broken0)
			.max_histories(0)
			.up_to(3)
			.find(|_, _| true)
			.is_err()
	);

	/// Whose empty history is never even replayed.
	struct Broken0;
	impl ReplayHistory for Broken0 {
		type Event = u8;
		type Observation = ();

		fn events(&self, _: &[u8], (): &(), _: &mut Vec<u8>) {
			unreachable!();
		}

		fn replay(&self, _: &[u8], _: &mut ReplayRules) -> Result<(), Disabled> {
			unreachable!();
		}
	}
}
