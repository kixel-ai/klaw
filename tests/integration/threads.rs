//! Several threads at the sizes that ship: a level spreads once it holds 256 states, and the
//! analysis of a graph once it holds 4,096. Smaller models of any kind run on the calling thread
//! alone, so these fans are wide enough for both, and prove that a second thread expanded them.

use std::collections::HashSet;
use std::hash::{Hash, Hasher};
use std::sync::{Condvar, Mutex};
use std::thread::{self, ThreadId};
use std::time::Duration;

use klaw::{Error, Fair, Fairness, Machine, Property, Report, Step, Trace, checker};

use crate::support::violation;

/// The states in each of two levels: two blocks of the analysis and part of a third.
const WIDE: u32 = 10_000;
/// Where every path ends.
const END: u32 = 2 * WIDE + 1;
/// The one branch a fault is on.
const ODD: u32 = 5_000;

/// Holds the first thread to expand a wide level until another joins it.
#[derive(Debug, Default)]
struct Meeting {
	seen: Mutex<HashSet<ThreadId>>,
	joined: Condvar,
}

impl Meeting {
	fn attend(&self) {
		let mut seen = self.seen.lock().unwrap();
		if seen.len() > 1 {
			return;
		}
		if seen.insert(thread::current().id()) {
			self.joined.notify_all();
		}
		// Only a failure waits this out: the level has states left that the other threads must take.
		let waited = self
			.joined
			.wait_timeout_while(seen, Duration::from_secs(20), |seen| seen.len() < 2);
		assert!(!waited.unwrap().1.timed_out(), "one thread expanded a wide level alone");
	}
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Fault {
	None,
	/// The branch's second state breaks the invariant.
	Invariant,
	/// It leads nowhere, which the quiet rule refuses.
	Deadlock,
	/// It leads nowhere, which the quiet rule accepts.
	Stuck,
	/// It may step back to the branch's first state rather than on to the end.
	Cycle,
	/// As `Cycle`, but the way on is strongly fair.
	FairCycle,
}

/// The initial state, then each branch's first and second, `n` and `WIDE + n`, then the end.
#[derive(Clone)]
struct Fan<'a> {
	at: u32,
	/// Each branch has this many copies, alike but for what they are.
	copy: u32,
	copies: u32,
	fault: Fault,
	/// Attended by each thread expanding a branch's first state, if several should.
	meeting: Option<&'a Meeting>,
}

impl std::fmt::Debug for Fan<'_> {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		write!(f, "{}", self.at)
	}
}

impl PartialEq for Fan<'_> {
	fn eq(&self, other: &Self) -> bool {
		(self.at, self.copy) == (other.at, other.copy)
	}
}

impl Eq for Fan<'_> {}

impl Hash for Fan<'_> {
	fn hash<H: Hasher>(&self, hasher: &mut H) {
		(self.at, self.copy).hash(hasher);
	}
}

impl Machine for Fan<'_> {
	/// The state it leads to, and its copy.
	type Event = (u32, u32);

	fn events(&self, out: &mut Vec<(u32, u32)>) {
		match self.at {
			0 => out.extend((0..self.copies).flat_map(|copy| (1..=WIDE).map(move |at| (at, copy)))),
			at if at <= WIDE => {
				if let Some(meeting) = self.meeting {
					meeting.attend();
				}
				out.push((WIDE + at, self.copy));
			}
			END => {}
			at if at == WIDE + ODD && matches!(self.fault, Fault::Deadlock | Fault::Stuck) => {}
			at => {
				if at == WIDE + ODD && matches!(self.fault, Fault::Cycle | Fault::FairCycle) {
					out.push((ODD, self.copy));
				}
				out.push((END, 0));
			}
		}
	}

	fn step(&self, &(at, copy): &(u32, u32), cx: Step<'_, Self>) -> klaw::Transition {
		cx.update(|next| (next.at, next.copy) = (at, copy))
	}

	fn invariant(&self) -> Result<(), &'static str> {
		if self.fault == Fault::Invariant && self.at == WIDE + ODD {
			Err("invariant")
		} else {
			Ok(())
		}
	}

	fn quiet(&self) -> Result<(), &'static str> {
		if self.at == END || self.fault == Fault::Stuck {
			Ok(())
		} else {
			Err("quiet")
		}
	}
}

impl Fair for Fan<'_> {
	type Class = bool;

	fn fairness(&self, &(to, _): &(u32, u32), _: &Self, out: &mut Vec<Fairness<bool>>) {
		out.push(Fairness::Weak(false));
		if to == END && self.fault == Fault::FairCycle {
			out.push(Fairness::Strong(true));
		}
	}
}

/// A fan for the one search that `meeting` is next to prove two threads shared.
fn fan(fault: Fault, copies: u32, meeting: &Meeting) -> Fan<'_> {
	meeting.seen.lock().unwrap().clear();
	Fan {
		at: 0,
		copy: 0,
		copies,
		fault,
		meeting: Some(meeting),
	}
}

/// The states `violation` passes, then those its cycle does.
fn path<'a>(result: Result<Report<Trace<Fan<'a>>>, Error<Trace<Fan<'a>>>>) -> (String, Vec<u32>) {
	let violation = violation(result);
	let path = violation.replay().steps().iter().map(|step| step.state.at).collect();
	(violation.rule.to_string(), path)
}

/// The narrowest level that two threads share.
#[test]
fn a_level_of_256_states_spreads() {
	#[derive(Clone, Debug)]
	struct Narrow<'a>(u32, &'a Meeting);
	impl PartialEq for Narrow<'_> {
		fn eq(&self, other: &Self) -> bool {
			self.0 == other.0
		}
	}
	impl Eq for Narrow<'_> {}
	impl Hash for Narrow<'_> {
		fn hash<H: Hasher>(&self, hasher: &mut H) {
			self.0.hash(hasher);
		}
	}
	impl Machine for Narrow<'_> {
		type Event = u32;
		fn events(&self, out: &mut Vec<u32>) {
			match self.0 {
				0 => out.extend(1..=256),
				_ => self.1.attend(),
			}
		}
		fn step(&self, to: &u32, cx: Step<'_, Self>) -> klaw::Transition {
			cx.update(|next| next.0 = *to)
		}
		fn quiet(&self) -> Result<(), &'static str> {
			Ok(())
		}
	}
	let meeting = Meeting::default();
	let stats = checker(Narrow(0, &meeting)).threads(2).check().unwrap().stats;
	assert_eq!((stats.distinct, stats.quiet), (257, 256));
}

/// The counts, and the one shortest path to each broken rule, matched every way.
#[test]
fn wide_levels_keep_the_rules() {
	for threads in [2, 4] {
		for (fault, rule) in [
			(Fault::None, None),
			(Fault::Invariant, Some("invariant")),
			(Fault::Deadlock, Some("quiet")),
		] {
			let meetings: [_; 3] = std::array::from_fn(|_| Meeting::default());
			let results = [
				checker(fan(fault, 1, &meetings[0])).threads(threads).check(),
				checker(fan(fault, 1, &meetings[1]))
					.fingerprint()
					.assume_sound()
					.threads(threads)
					.check(),
				checker(fan(fault, 2, &meetings[2]))
					.canonical(|fan| fan.at)
					.assume_sound()
					.threads(threads)
					.check(),
			];
			for (way, result) in results.into_iter().enumerate() {
				let Some(rule) = rule else {
					let stats = result.unwrap().stats;
					// Only the initial state leads to each copy.
					let steps = (3 + usize::from(way == 2)) * WIDE as usize;
					assert_eq!((stats.distinct, stats.generated), (END as usize + 1, steps));
					assert_eq!((stats.depth, stats.queue, stats.quiet), (3, WIDE as usize, 1));
					continue;
				};
				assert_eq!(path(result), (rule.to_owned(), vec![ODD, WIDE + ODD]), "way {way}");
			}
		}
	}
}

/// Each of the nine graph properties over more than four blocks of states, kept and broken, by
/// state and by a canonical key.
#[test]
fn wide_graphs_keep_the_nine_properties() {
	type Nine<'a> = Property<'a, Fan<'a>, klaw::Graph>;
	let end = |fan: &Fan<'_>| fan.at == END;
	let first = |fan: &Fan<'_>| (1..=WIDE).contains(&fan.at);
	let odd = |fan: &Fan<'_>| fan.at == ODD;
	let even = |fan: &Fan<'_>| fan.at != ODD;
	let root = |fan: &Fan<'_>| fan.at == 0;
	let meeting = Meeting::default();
	let wedged = [ODD, WIDE + ODD];
	let through = [ODD, WIDE + ODD, END];
	// Each breaks by one path alone, but where only its length is given.
	let cases: Vec<(Fault, Nine<'_>, Option<&[u32]>)> = vec![
		(Fault::None, Property::recoverable("recovers", end), None),
		// The branch is lost from its first state on.
		(Fault::Stuck, Property::recoverable("recovers", end), Some(&wedged[..1])),
		(Fault::None, Property::can_reach("reaches", odd, end), None),
		(
			Fault::Stuck,
			Property::can_reach("reaches", odd, end),
			Some(&wedged[..1]),
		),
		(Fault::None, Property::recoverable_within("recovers soon", 3, end), None),
		(
			Fault::None,
			Property::recoverable_within("recovers soon", 2, end),
			Some(&[]),
		),
		(
			Fault::None,
			Property::can_reach_within("reaches soon", 2, odd, end),
			None,
		),
		(
			Fault::None,
			Property::can_reach_within("reaches soon", 1, odd, end),
			Some(&wedged[..1]),
		),
		(Fault::None, Property::eventually_within("ends", 3, end), None),
		(Fault::Stuck, Property::eventually_within("ends", 3, end), Some(&wedged)),
		(Fault::None, Property::leads_to_within("leads", 2, first, end), None),
		(
			Fault::Stuck,
			Property::leads_to_within("leads", 9, first, end),
			Some(&wedged),
		),
		(Fault::None, Property::once("once", end, first), None),
		(Fault::None, Property::once("once", odd, end), Some(&wedged[..1])),
		(Fault::None, Property::historically("always", first, root), Some(&[0])),
		(Fault::None, Property::historically("always", end, even), Some(&through)),
		(Fault::None, Property::historically("always", end, |_| true), None),
		(Fault::None, Property::since("since", end, |_| true, root), None),
		(Fault::None, Property::since("since", end, even, root), Some(&through)),
	];
	for (i, (fault, property, expected)) in cases.iter().enumerate() {
		for copies in [1, 2] {
			let plain = checker(fan(*fault, copies, &meeting));
			let result = match copies {
				1 => plain.threads(2).property(property).properties(),
				_ => {
					let keyed = plain.canonical(|fan| fan.at).assume_sound();
					keyed.threads(3).property(property).properties()
				}
			};
			match *expected {
				None => assert_eq!(result.unwrap().stats.distinct, END as usize + 1, "case {i}"),
				// Any branch's first state will do.
				Some(&[0]) => assert_eq!(path(result).1.len(), 1, "case {i}"),
				Some(expected) => assert_eq!(path(result).1, expected, "case {i}"),
			}
		}
	}
}

/// The one cycle among more than four blocks of states, found and told from a fair one by each kind
/// of liveness property.
#[test]
fn wide_graphs_keep_liveness() {
	let end = |fan: &Fan<'_>| fan.at == END;
	let meeting = Meeting::default();
	for (fault, broken) in [(Fault::None, false), (Fault::FairCycle, false), (Fault::Cycle, true)] {
		for property in [
			Property::eventually("live", end),
			Property::settles("live", end),
			Property::leads_to("live", |fan: &Fan<'_>| (1..=WIDE).contains(&fan.at), end),
			Property::steps_settle("live", |_: &Fan<'_>, next: &Fan<'_>| next.at != ODD),
		] {
			for result in [
				checker(fan(fault, 1, &meeting)).threads(2).property(&property).live(),
				checker(fan(fault, 1, &meeting))
					.fingerprint()
					.assume_sound()
					.threads(4)
					.property(&property)
					.live(),
				checker(fan(fault, 2, &meeting))
					.quotient(|fan| fan.at)
					.assume_sound()
					.threads(3)
					.property(&property)
					.live(),
			] {
				if broken {
					let violation = violation(result);
					// The one step into the cycle is the shortest stem.
					let at = |events: &[(u32, u32)]| events.iter().map(|&(at, _)| at).collect::<Vec<_>>();
					assert_eq!(at(&violation.trace().events), [ODD]);
					assert_eq!(at(violation.cycle().unwrap()), [WIDE + ODD, ODD]);
				} else {
					assert_eq!(result.unwrap().stats.distinct, END as usize + 1, "{fault:?}");
				}
			}
		}
	}
}
