//! Safety verdicts, traces, bounds, witnesses, and canonical searches, through the public API.

use crate::relay;
use crate::support;

use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::hash::Hash;
use std::num::NonZeroUsize;
use std::rc::Rc;

use klaw::{
	Bound, Checker, Disabled, Error, Fair, Fairness, Full, Machine, Property, Report, Stats, Step, Symmetry, Trace,
	checker,
};
use relay::{Bug, Relay, Upstream, cancels};
use support::violation;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Rule {
	Invariant,
	/// A step into the node, by the step itself.
	Step,
	/// A step into the node.
	Transition,
	Quiet,
}

/// A walk along a fixed directed graph, each event the node it moves to, whose rules
/// break at chosen nodes.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Graph {
	at: u8,
	edges: &'static [(u8, u8)],
	/// Each rule that breaks, and the node it breaks at.
	broken: &'static [(Rule, u8)],
}

/// Two paths from 0 to 3, then on to 4.
const DIAMOND: &[(u8, u8)] = &[(0, 1), (0, 2), (1, 3), (2, 3), (3, 4)];

impl Graph {
	fn new(edges: &'static [(u8, u8)], broken: &'static [(Rule, u8)]) -> Self {
		Self { at: 0, edges, broken }
	}

	fn breaks(&self, rule: Rule) -> bool {
		self.broken.contains(&(rule, self.at))
	}
}

impl Machine for Graph {
	type Event = u8;

	fn step(&self, to: u8, cx: &mut Step<'_, Self>) -> Result<(), Disabled> {
		if !self.edges.contains(&(self.at, to)) {
			return Err(Disabled);
		}
		cx.mutate().at = to;
		cx.emit(|| to);
		cx.require(!self.broken.contains(&(Rule::Step, to)), "step");
		Ok(())
	}

	fn invariant(&self) -> Result<(), &'static str> {
		if self.breaks(Rule::Invariant) {
			Err("invariant")
		} else {
			Ok(())
		}
	}

	fn events(&self, out: &mut Vec<u8>) {
		// Every node, so the machine refuses most.
		out.extend(0..8);
	}

	fn transition(&self, _: &u8, next: &Self) -> Result<(), &'static str> {
		if next.breaks(Rule::Transition) {
			Err("transition")
		} else {
			Ok(())
		}
	}

	fn quiet(&self) -> Result<(), &'static str> {
		if self.breaks(Rule::Quiet) { Err("quiet") } else { Ok(()) }
	}
}

fn path(trace: &Trace<Graph>) -> Vec<u8> {
	trace.events.clone()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Open {
	Request,
	Retry,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Check {
	Wake,
	Retry,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Subscription {
	open: bool,
	check: Check,
}

#[derive(Debug, PartialEq, Eq)]
struct Wake(u8);

impl Machine for Subscription {
	type Event = Open;

	fn step(&self, event: Open, cx: &mut Step<'_, Self>) -> Result<(), Disabled> {
		if self.open {
			return Err(Disabled);
		}
		cx.mutate().open = true;
		let wake = match event {
			Open::Request => Wake(2),
			Open::Retry => Wake(3),
		};
		cx.require(self.check != Check::Wake || wake == Wake(2), "wrong subscription");
		cx.emit(|| Wake(1));
		cx.emit(|| wake);
		Ok(())
	}

	fn events(&self, out: &mut Vec<Open>) {
		out.extend([Open::Request, Open::Retry]);
	}

	fn transition(&self, event: &Open, _: &Self) -> Result<(), &'static str> {
		match self.check {
			Check::Retry if *event == Open::Retry => Err("unexpected retry"),
			_ => Ok(()),
		}
	}
}

#[test]
fn checks_a_step_into_a_visited_state() {
	// Request opens the subscription first. Retry reaches the same state with a different wake.
	let violation = violation(
		checker(Subscription {
			open: false,
			check: Check::Wake,
		})
		.check(),
	);
	assert_eq!(violation.rule, "wrong subscription");
	let steps = violation.trace().replay().steps();
	let [step] = steps.as_slice() else {
		panic!("expected a one-step trace: {violation:?}");
	};
	assert_eq!(step.event, Open::Retry);
	assert!(step.state.open);
	assert_eq!(step.outputs, ["Wake(1)", "Wake(3)"]);
	assert!(format!("{violation:?}").contains("   outputs: [Wake(1), Wake(3)]\n"));
}

#[test]
fn replays_a_trace_one_step_at_a_time() {
	let trace = checker(Graph::new(DIAMOND, &[]))
		.find_quiet(|g| g.at == 4)
		.unwrap()
		.unwrap();
	let mut replay = trace.replay();
	assert_eq!((replay.state().at, replay.outputs().len(), replay.taken()), (0, 0, 0));
	let mut seen = Vec::new();
	while let Some(&event) = replay.step() {
		seen.push((event, replay.state().at, replay.outputs().concat(), replay.taken()));
	}
	let expected = [(1, 1, "1", 1), (3, 3, "3", 2), (4, 4, "4", 3)];
	assert_eq!(
		seen,
		expected.map(|(event, at, out, taken)| (event, at, out.to_string(), taken))
	);
	assert!(replay.step().is_none());
	assert_eq!(replay.finish().at, 4);
}

#[test]
fn checks_the_triggering_event() {
	let violation = violation(
		checker(Subscription {
			open: false,
			check: Check::Retry,
		})
		.check(),
	);
	assert_eq!(violation.rule, "unexpected retry");
	assert_eq!(violation.trace().events[0], Open::Retry);
}

#[test]
fn visits_each_state_once() {
	let stats = checker(Graph::new(DIAMOND, &[])).check().unwrap().stats;
	// Each edge is one step, the second step into 3 included.
	assert_eq!(
		(stats.distinct, stats.generated, stats.depth, stats.queue),
		(5, 5, 3, 2)
	);
	// Each state is offered all 8 nodes and steps to its own edges' alone.
	assert_eq!(stats.refused, 5 * 8 - 5);
	// Only the deepest state, 4, has no edge out.
	assert_eq!(stats.quiet, 1);
}

#[test]
fn reports_a_shortest_trace() {
	for broken in [&[(Rule::Invariant, 4)], &[(Rule::Step, 4)], &[(Rule::Transition, 4)]] {
		let violation = violation(checker(Graph::new(DIAMOND, broken)).check());
		// Breadth first, so the first of the two shortest paths, in event order.
		assert_eq!(path(violation.trace()), [1, 3, 4], "{violation:?}");
	}
}

#[test]
fn breaks_an_initial_invariant_with_no_steps() {
	let violation = violation(checker(Graph::new(DIAMOND, &[(Rule::Invariant, 0)])).check());
	assert_eq!(violation.rule, "invariant");
	assert!(violation.trace().events.is_empty());
}

#[test]
fn checks_quiet_only_where_no_event_is_enabled() {
	checker(Graph::new(DIAMOND, &[(Rule::Quiet, 3)])).check().unwrap();
	let violation = violation(checker(Graph::new(DIAMOND, &[(Rule::Quiet, 4)])).check());
	assert_eq!(violation.rule, "quiet");
	assert_eq!(path(violation.trace()), [1, 3, 4]);
}

#[test]
fn reports_a_quiet_state_before_a_longer_step_trace() {
	// Node 1, expanded first, steps into 3, breaking a rule a step deeper than quiet 2.
	const FORK: &[(u8, u8)] = &[(0, 1), (0, 2), (1, 3)];
	for broken in [
		&[(Rule::Invariant, 3), (Rule::Quiet, 2)],
		&[(Rule::Step, 3), (Rule::Quiet, 2)],
		&[(Rule::Transition, 3), (Rule::Quiet, 2)],
	] {
		let violation = violation(checker(Graph::new(FORK, broken)).check());
		assert_eq!(violation.rule, "quiet", "{violation:?}");
		assert_eq!(path(violation.trace()), [2]);
	}
}

/// A countdown that stops at zero, with no quiet rule of its own.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Countdown {
	n: u8,
	/// Whether a refused tick still counts down, breaking `step`'s contract.
	leaky: bool,
}

impl Machine for Countdown {
	type Event = ();

	fn step(&self, (): (), cx: &mut Step<'_, Self>) -> Result<(), Disabled> {
		if self.n == 0 {
			return Err(Disabled);
		}
		cx.mutate().n -= 1;
		if self.leaky && self.n == 1 {
			return Err(Disabled);
		}
		Ok(())
	}

	fn events(&self, out: &mut Vec<()>) {
		out.push(());
	}
}

#[test]
fn reports_a_deadlock_by_default() {
	let violation = violation(checker(Countdown { n: 3, leaky: false }).check());
	assert_eq!(violation.rule, "Deadlock");
	assert_eq!(violation.trace().events.len(), 3);
}

#[test]
#[should_panic(expected = "`step` refused () but changed the machine")]
fn panics_where_a_refusal_changes_the_machine() {
	let _ = checker(Countdown { n: 2, leaky: true }).check();
}

#[test]
fn stops_at_the_first_state_past_a_bound() {
	let diamond = || checker(Graph::new(DIAMOND, &[]));
	diamond().max_states(5).max_depth(3).check().unwrap();
	for (checker, bound, distinct) in [
		(diamond().max_states(4), Bound::States(4), 4),
		(diamond().max_depth(2), Bound::Depth(2), 4),
	] {
		let Err(Error::Exceeded(exceeded)) = checker.check() else {
			panic!("expected {bound:?} exceeded");
		};
		assert_eq!(exceeded.bound, bound);
		assert_eq!(exceeded.stats.distinct, distinct);
		assert_eq!(exceeded.stats.refused, 4 * 8 - 5);
		assert_eq!(exceeded.levels, [1, 2, 1]);
		assert_eq!(path(&exceeded.trace), [1, 3, 4]);
		let text = exceeded.to_string();
		assert!(
			text.starts_with(&format!(
				"{bound:?} exceeded after 4 distinct states, per depth [1, 2, 1], 27 offered events refused, reaching:\n"
			)),
			"{text}"
		);
	}
	let Err(Error::Exceeded(exceeded)) = diamond().max_states(0).check() else {
		panic!("expected the initial state past the bound");
	};
	assert!(exceeded.trace.events.is_empty());
	let counts = |stats: Stats| {
		[
			stats.distinct,
			stats.generated,
			stats.depth,
			stats.queue,
			stats.refused,
			stats.quiet,
		]
	};
	assert_eq!((counts(exceeded.stats), &exceeded.levels[..]), ([0; 6], &[0][..]));
	assert!(
		exceeded
			.to_string()
			.starts_with("States(0) exceeded after 0 distinct states, per depth [0], reaching:")
	);
	let Err(exceeded) = diamond().max_states(0).find(|_| true) else {
		panic!("expected the initial state past the bound");
	};
	assert_eq!(counts(exceeded.stats), [0; 6]);
	// A search that stops short has not ruled the goal out.
	let Err(exceeded) = diamond().max_depth(1).find(|g| g.at == 7) else {
		panic!("expected the depth bound exceeded");
	};
	assert_eq!(exceeded.bound, Bound::Depth(1));
	assert!(diamond().max_depth(2).find(|g| g.at == 3).unwrap().is_some());
	// 3 is admitted as the fourth state before 4 reaches past the bound, so it is checked.
	const SPLIT: &[(u8, u8)] = &[(0, 1), (0, 2), (1, 3), (2, 4)];
	let split = || checker(Graph::new(SPLIT, &[(Rule::Quiet, 3)]));
	assert!(split().max_states(4).find(|g| g.at == 3).unwrap().is_some());
	assert_eq!(violation(split().max_states(4).check()).rule, "quiet");
	// 2 is left out at depth 1, so a step out of 1 breaking a rule may not be a shortest
	// violation: the search reports the bound instead.
	const FORK: &[(u8, u8)] = &[(0, 1), (0, 2), (1, 3)];
	let fork = checker(Graph::new(FORK, &[(Rule::Transition, 3)]));
	let Err(Error::Exceeded(exceeded)) = fork.max_states(2).check() else {
		panic!("expected the state bound exceeded");
	};
	assert_eq!(exceeded.bound, Bound::States(2));
	// Even a step between two admitted states goes unchecked out of a deeper level: 2 is
	// left out at depth 1 and could break a rule sooner, so the search cannot tell the step
	// from 1 back to 0 is a shortest violation, though the unbounded search reports it.
	const BACK: &[(u8, u8)] = &[(0, 1), (0, 2), (1, 0)];
	let back = || checker(Graph::new(BACK, &[(Rule::Transition, 0)]));
	assert_eq!(path(violation(back().check()).trace()), [1, 0]);
	let Err(Error::Exceeded(exceeded)) = back().max_states(2).check() else {
		panic!("expected the state bound exceeded");
	};
	assert_eq!((exceeded.bound, exceeded.stats.distinct), (Bound::States(2), 2));
	assert_eq!(path(&exceeded.trace), [2]);
	// Past the bound, the initial state's own rules go unchecked too.
	let broken_init = checker(Graph::new(DIAMOND, &[(Rule::Invariant, 0)]));
	let Err(Error::Exceeded(_)) = broken_init.max_states(0).check() else {
		panic!("expected the initial state past the bound");
	};
}

#[test]
fn finds_a_witness_or_none() {
	let end = |g: &Graph| g.at == 4;
	let trace = checker(Graph::new(DIAMOND, &[])).find_quiet(end).unwrap().unwrap();
	assert_eq!(path(&trace), [1, 3, 4]);
	assert_eq!(
		trace
			.replay()
			.steps()
			.iter()
			.map(|step| step.outputs.clone())
			.collect::<Vec<_>>(),
		[["1"], ["3"], ["4"]]
	);
	assert!(trace.to_string().contains("   outputs: [4]\n"));
	// Rules are ignored on the way.
	assert!(
		checker(Graph::new(DIAMOND, &[(Rule::Invariant, 3)]))
			.find_quiet(end)
			.unwrap()
			.is_some()
	);
	assert!(checker(Graph::new(DIAMOND, &[])).find(|g| g.at == 7).unwrap().is_none());
}

/// Four counters, each stepped up to `cap` or reset, the invariant broken where they sum to
/// `broken`.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Counters {
	n: [u8; 4],
	cap: u8,
	broken: u16,
}

impl Machine for Counters {
	type Event = (usize, bool);

	fn step(&self, (i, reset): (usize, bool), cx: &mut Step<'_, Self>) -> Result<(), Disabled> {
		match reset {
			true if self.n[i] == 0 => return Err(Disabled),
			true => cx.mutate().n[i] = 0,
			false if self.n[i] == self.cap => return Err(Disabled),
			false => cx.mutate().n[i] += 1,
		}
		Ok(())
	}

	fn invariant(&self) -> Result<(), &'static str> {
		if self.n.iter().map(|&n| u16::from(n)).sum::<u16>() == self.broken {
			Err("Sum")
		} else {
			Ok(())
		}
	}

	fn events(&self, out: &mut Vec<(usize, bool)>) {
		out.extend((0..4).flat_map(|i| [(i, false), (i, true)]));
	}
}

/// Tens of thousands of states, in levels wide enough for every thread, through the public
/// builder: each thread count visits the same states and reports a shortest trace.
#[test]
fn threads_agree_on_a_larger_machine() {
	let counters = |broken| Counters {
		n: [0; 4],
		cap: 11,
		broken,
	};
	let one = checker(counters(u16::MAX)).check().unwrap().stats;
	assert_eq!((one.distinct, one.depth), (12 * 12 * 12 * 12, 44));
	let trace = |result: Result<Report<Trace<Counters>>, Error<Trace<Counters>>>| -> Vec<(usize, bool)> {
		violation(result).trace().events.clone()
	};
	let expected = trace(checker(counters(40)).check());
	assert_eq!(expected.len(), 40);
	fn compare<A: klaw::AuditReady>(
		many: impl Fn(u16) -> Checker<'static, Counters, klaw::Parallel, klaw::Identity, A>,
		one: Stats,
		length: usize,
	) {
		let stats = many(u16::MAX).check().unwrap().stats;
		assert_eq!(
			(stats.distinct, stats.generated, stats.depth, stats.refused, stats.quiet),
			(one.distinct, one.generated, one.depth, one.refused, one.quiet)
		);
		let broken = violation(many(40).check());
		assert_eq!(broken.trace().events.len(), length);
		assert_eq!(broken.trace().replay().finish().invariant(), Err("Sum"));
		let found = many(u16::MAX).find(|c| c.n == [11, 10, 9, 8]).unwrap().unwrap();
		assert_eq!(found.events.len(), 38);
		assert_eq!(found.replay().finish().n, [11, 10, 9, 8]);
	}
	for threads in [1, 8] {
		let many = |broken| checker(counters(broken)).threads(NonZeroUsize::new(threads).unwrap());
		compare(many, one, expected.len());
		compare(|broken| many(broken).fingerprint().assume_sound(), one, expected.len());
	}
	// The bound falls inside a level, whose states the threads reach in any order, yet they
	// admit those one thread does.
	let bounded = checker(counters(u16::MAX)).max_states(5_000).check();
	let Err(Error::Exceeded(expected)) = bounded else {
		panic!("expected the state bound exceeded");
	};
	let Err(Error::Exceeded(many)) = checker(counters(u16::MAX))
		.max_states(5_000)
		.threads(NonZeroUsize::new(4).unwrap())
		.check()
	else {
		panic!("expected the state bound exceeded");
	};
	assert_eq!(many.stats, expected.stats);
	assert_eq!(many.levels, expected.levels);
	assert_eq!(many.trace.events.len(), expected.trace.events.len());
	assert_eq!(many.trace.replay().finish(), expected.trace.replay().finish());
}

/// The second wide level has already scrambled parent order when the third crosses
/// the state bound. Only the first successor fits. Its sibling must not affect the verdict.
#[test]
fn a_state_bound_selects_the_serial_prefix_after_parallel_levels() {
	#[derive(Clone, Debug, Eq, PartialEq, Hash)]
	struct Fan {
		depth: u8,
		lane: u16,
		broken: u16,
	}
	const WIDTH: u16 = 1024;
	impl Machine for Fan {
		type Event = u16;
		fn events(&self, out: &mut Vec<u16>) {
			match self.depth {
				0 => out.extend(0..WIDTH),
				1 | 2 => out.push(self.lane),
				_ => {}
			}
		}
		fn step(&self, lane: u16, cx: &mut Step<'_, Self>) -> Result<(), Disabled> {
			cx.mutate().lane = lane;
			cx.mutate().depth += 1;
			Ok(())
		}
		fn invariant(&self) -> Result<(), &'static str> {
			if self.depth == 3 && self.lane == self.broken {
				Err("bad lane")
			} else {
				Ok(())
			}
		}
		fn quiet(&self) -> Result<(), &'static str> {
			Ok(())
		}
	}

	let limit = 2 * usize::from(WIDTH) + 2;
	for broken in [0, 1, WIDTH - 1] {
		let one = || {
			checker(Fan {
				depth: 0,
				lane: 0,
				broken,
			})
			.max_states(limit)
		};
		let expected = one().check().unwrap_err();
		for n in [1, 2, 8] {
			let many = || one().threads(NonZeroUsize::new(n).unwrap());
			let hashed = || many().fingerprint().assume_sound();
			let goal = |s: &Fan| s.depth == 3 && s.lane == broken;
			for (checked, found) in [
				(many().check(), many().find(goal)),
				(hashed().check(), hashed().find(goal)),
			] {
				let got = checked.unwrap_err();
				assert_eq!(got.rule(), expected.rule());
				if broken == 0 {
					let trace = got.violation().unwrap().trace();
					assert_eq!(trace.events.len(), 3);
					assert_eq!(trace.replay().finish().invariant(), Err("bad lane"));
				} else {
					let exceeded = got.exceeded().unwrap();
					assert_eq!(exceeded.bound, Bound::States(limit));
					assert_eq!(exceeded.stats.distinct, limit);
					assert_eq!(exceeded.levels, [1, WIDTH as usize, WIDTH as usize, 1]);
				}
				if broken == 0 {
					let trace = found.unwrap().unwrap();
					assert_eq!(trace.events.len(), 3);
					assert_eq!(trace.replay().finish().lane, 0);
				} else {
					assert_eq!(found.unwrap_err().bound, Bound::States(limit));
				}
			}
		}
	}
}

/// A choice between 1 and 2, listed in the opposite order on each call, so a second
/// search or a replay goes another way. 2 breaks the invariant.
#[derive(Clone, Debug)]
struct Fickle {
	at: u8,
	calls: Rc<Cell<usize>>,
}

impl PartialEq for Fickle {
	fn eq(&self, other: &Self) -> bool {
		self.at == other.at
	}
}

impl Eq for Fickle {}

impl Hash for Fickle {
	fn hash<H: std::hash::Hasher>(&self, hasher: &mut H) {
		self.at.hash(hasher);
	}
}

impl Machine for Fickle {
	type Event = u8;

	fn step(&self, to: u8, cx: &mut Step<'_, Self>) -> Result<(), Disabled> {
		if self.at != 0 {
			return Err(Disabled);
		}
		cx.mutate().at = to;
		Ok(())
	}

	fn invariant(&self) -> Result<(), &'static str> {
		if self.at == 2 { Err("NoTwo") } else { Ok(()) }
	}

	fn events(&self, out: &mut Vec<u8>) {
		self.calls.set(self.calls.get() + 1);
		if self.calls.get() % 2 == 1 {
			out.extend([1, 2]);
		} else {
			out.extend([2, 1]);
		}
	}

	fn quiet(&self) -> Result<(), &'static str> {
		Ok(())
	}
}

fn fickle() -> Fickle {
	Fickle {
		at: 0,
		calls: Rc::default(),
	}
}

#[test]
#[should_panic(expected = "a second search reached a different verdict")]
fn check_panics_where_events_are_not_deterministic() {
	let _ = checker(fickle()).check();
}

#[test]
#[should_panic(expected = "a replayed path reached a different state")]
fn find_panics_where_events_are_not_deterministic() {
	let _ = checker(fickle()).find(|f| f.at == 2);
}

// A canonical search on one thread asks nothing of the machine's threads, so an `Rc`
// machine runs it.
type CheckRc = fn(
	Checker<'static, Fickle, Full, Symmetry<fn(&Fickle) -> u8>, klaw::Audited>,
) -> Result<Report<Trace<Fickle>>, Error<Trace<Fickle>>>;
const _: CheckRc = Checker::<_, Full, _, _>::check;

/// Every state reachable from `init`, by a search sharing nothing with the checker's.
fn reachable(init: &Relay) -> HashSet<Relay> {
	let mut seen = HashSet::from([init.clone()]);
	let mut todo = vec![init.clone()];
	while let Some(state) = todo.pop() {
		let mut events = Vec::new();
		state.events(&mut events);
		for event in events {
			if let Some(next) = state.next(&event)
				&& seen.insert(next.clone())
			{
				todo.push(next);
			}
		}
	}
	seen
}

/// Check that `trace` is a path the relay takes from its initial state, returning its last
/// state.
fn replays(trace: &Trace<Relay>) -> Relay {
	assert_eq!(trace.init, Relay::new(trace.init.bug));
	trace.replay().finish()
}

/// Every state reachable from a relay, as many as its keys, checked: matching by a key
/// visits one state of each, and steps out of each.
#[test]
fn canonical_visits_one_state_per_key() {
	let init = Relay::new(Bug::None);
	let states = reachable(&init);
	let mut classes = HashMap::new();
	for state in &states {
		classes.entry(state.canonical()).or_insert(state);
	}
	let full = checker(init.clone()).check().unwrap().stats;
	assert_eq!(full.distinct, states.len());
	for exact in [false, true] {
		let reduced = checker(init.clone()).canonical(Relay::canonical);
		let reduced = if exact { reduced } else { reduced.fingerprint() };
		let stats = reduced.assume_sound().check().unwrap().stats;
		assert_eq!(stats.distinct, classes.len());
		assert_eq!(stats.depth, full.depth);
		// Each class steps out of whichever state the search kept as many times as any other.
		assert_eq!(
			stats.generated,
			classes.values().map(|state| state.enabled()).sum::<usize>()
		);
	}
	assert!(
		classes.len() * 3 < states.len(),
		"{} of {}",
		classes.len(),
		states.len()
	);
}

/// The relay's rules, each broken: a canonical search reports the same rule after as many
/// steps as a full one, along a path the relay takes, and finds the same goals as near.
#[test]
fn canonical_reports_what_a_full_search_does() {
	for (bug, rule) in [
		(Bug::Invariant, "AtMostTwo"),
		(Bug::Transition, "NoChurn"),
		(Bug::Quiet, "Deadlock"),
	] {
		let full = violation(checker(Relay::new(bug)).check());
		for exact in [false, true] {
			let reduced = checker(Relay::new(bug)).canonical(Relay::canonical);
			let reduced = if exact { reduced } else { reduced.fingerprint() };
			let reduced = violation(reduced.assume_sound().check());
			assert_eq!((reduced.rule.as_ref(), full.rule.as_ref()), (rule, rule));
			assert_eq!(reduced.trace().events.len(), full.trace().events.len());
			let last = replays(reduced.trace());
			match bug {
				Bug::Invariant => assert_eq!(last.invariant(), Err(rule)),
				Bug::Transition => {
					let steps = reduced.trace().replay().steps();
					let [.., before, step] = steps.as_slice() else {
						panic!("expected two steps or more");
					};
					assert_eq!(before.state.transition(&step.event, &step.state), Err(rule));
					assert_eq!(step.outputs, ["Subscribe"]);
				}
				_ => assert_eq!(last.enabled(), 0),
			}
		}
	}
	let all_live = |relay: &Relay| relay.subs.iter().all(|sub| sub.live);
	let full = checker(Relay::new(Bug::None)).find(all_live).unwrap().unwrap();
	let reduced = checker(Relay::new(Bug::None))
		.canonical(Relay::canonical)
		.assume_sound()
		.find(all_live)
		.unwrap()
		.unwrap();
	assert_eq!(reduced.events.len(), full.events.len());
	assert!(all_live(&replays(&reduced)));
	let full = checker(Relay::new(Bug::None)).find_step(cancels).unwrap().unwrap();
	let reduced = checker(Relay::new(Bug::None))
		.canonical(Relay::canonical)
		.assume_sound()
		.find_step(cancels)
		.unwrap()
		.unwrap();
	assert_eq!(reduced.events.len(), full.events.len());
	assert_eq!(replays(&reduced).upstream, Upstream::Idle);
	let never = |relay: &Relay| relay.subs.iter().any(|sub| sub.tries > 2);
	assert!(
		checker(Relay::new(Bug::None))
			.canonical(Relay::canonical)
			.assume_sound()
			.find(never)
			.unwrap()
			.is_none()
	);
}

#[test]
fn error_accessors_distinguish_violations_from_other_failures() {
	// Safety violation: `violation`, `into_violation`, and `rule` return the broken rule.
	let err = checker(Relay::new(Bug::Invariant)).check().unwrap_err();
	assert_eq!(err.rule(), Some("AtMostTwo"));
	assert_ne!(err.rule(), Some("NoChurn"));
	let borrowed_len = err.violation().unwrap().trace().events.len();
	assert_eq!(err.violation().unwrap().rule, "AtMostTwo");
	let owned = err.into_violation().unwrap();
	assert_eq!(owned.rule, "AtMostTwo");
	assert_eq!(owned.trace().events.len(), borrowed_len);

	// Liveness violation: `rule` and `violation` expose the broken property and its lasso.
	#[derive(Clone, Debug, PartialEq, Eq, Hash)]
	struct Stuck(bool);
	impl Machine for Stuck {
		type Event = ();
		fn step(&self, (): (), _: &mut Step<'_, Self>) -> Result<(), Disabled> {
			if self.0 { Err(Disabled) } else { Ok(()) }
		}

		fn events(&self, out: &mut Vec<()>) {
			out.push(());
		}
		fn quiet(&self) -> Result<(), &'static str> {
			Ok(())
		}
	}
	impl Fair for Stuck {
		type Class = ();
		fn fairness(&self, (): &(), _: &Self, out: &mut Vec<Fairness>) {
			out.push(Fairness::Unfair);
		}
	}
	let reaches_done = Property::eventually("ReachesDone", |s: &Stuck| s.0);
	let live_err = checker(Stuck(false)).live(&[reaches_done]).unwrap_err();
	assert_eq!(live_err.rule(), Some("ReachesDone"));
	assert_ne!(live_err.rule(), Some("OtherProperty"));
	assert!(live_err.violation().unwrap().is_lasso());
	let live_owned = live_err.into_violation().unwrap();
	assert_eq!(live_owned.rule, "ReachesDone");
	assert!(live_owned.is_lasso());

	// Passing search: negative control fails because there is no error or rule.
	let ok = checker(Relay::new(Bug::None)).check();
	assert_eq!(ok.as_ref().err().and_then(Error::rule), None);

	// Exceeded bound: not a violation, so accessors return `None` on both `check` and `live`.
	let exceeded = checker(Relay::new(Bug::Invariant)).max_states(1).check().unwrap_err();
	assert!(matches!(exceeded, Error::Exceeded(_)));
	let exceeded_stats = exceeded.exceeded().unwrap().stats;
	assert_eq!(exceeded.stats(), Some(exceeded_stats));
	assert!(exceeded.uncovered().is_none());
	assert_eq!(exceeded.rule(), None);
	assert!(exceeded.violation().is_none());
	assert!(exceeded.clone().into_violation().is_none());
	assert_eq!(exceeded.into_exceeded().unwrap().stats, exceeded_stats);

	let live_exceeded = checker(Stuck(false))
		.max_states(0)
		.live(&[Property::eventually("ReachesDone", |s: &Stuck| s.0)])
		.unwrap_err();
	assert!(matches!(live_exceeded, Error::Exceeded(_)));
	assert_eq!(live_exceeded.rule(), None);
	assert!(live_exceeded.violation().is_none());
	assert!(live_exceeded.into_violation().is_none());

	// Uncovered goals: not a violation, so accessors return `None`.
	let uncovered = checker(Stuck(true)).cover("never", |_| false).check().unwrap_err();
	assert!(matches!(uncovered, Error::Uncovered(_)));
	let uncovered_stats = uncovered.uncovered().unwrap().stats;
	assert_eq!(uncovered.stats(), Some(uncovered_stats));
	assert!(uncovered.exceeded().is_none());
	assert_eq!(uncovered.rule(), None);
	assert!(uncovered.violation().is_none());
	assert!(uncovered.clone().into_violation().is_none());
	assert_eq!(uncovered.into_uncovered().unwrap().stats, uncovered_stats);
}
