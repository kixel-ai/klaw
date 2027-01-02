use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, ThreadId};
use std::time::Duration;

mod cut;
mod differential;

use super::crew::Bell;
use super::{Observe, Spread, active, lock};
use crate::coverage::Offer;
use crate::matching::Canonical;
use crate::search::{At, Names, Search};
use crate::{
	Bounds, Check, Checker, Fair, Fairness, Identity, Machine, Parallel, Property, Run, Stats, Step, Symmetry, checker,
};

/// A random graph of `nodes` nodes, each stepping to `degree` others, with some steps refused.
/// The state is on the heap, so a state reused wrongly shows.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Web {
	at: Vec<u32>,
	nodes: u32,
	degree: u32,
	/// Breaks the invariant, if a node.
	broken: u32,
}

impl Web {
	fn new(nodes: u32, degree: u32) -> Self {
		Self {
			at: vec![0],
			nodes,
			degree,
			broken: u32::MAX,
		}
	}
}

impl Machine for Web {
	type Event = u32;

	fn step(&self, event: &u32, cx: Step<'_, Self>) -> crate::Transition {
		let mixed = (u64::from(self.at[0]) << 32 | u64::from(*event)).wrapping_mul(0x9e37_79b9_7f4a_7c15);
		if mixed >> 61 == 0 {
			return cx.refuse();
		}
		cx.update(|next| next.at[0] = (mixed >> 29) as u32 % self.nodes)
	}

	fn invariant(&self) -> Result<(), &'static str> {
		if self.at[0] == self.broken {
			Err("Broken")
		} else {
			Ok(())
		}
	}

	fn events(&self, out: &mut Vec<u32>) {
		out.extend(0..self.degree);
	}

	fn quiet(&self) -> Result<(), &'static str> {
		Ok(())
	}
}

fn workers(threads: usize) -> Parallel {
	Parallel { threads, spread: 1 }
}

fn run(init: &Web, bounds: Bounds, canonical: &(impl Canonical<Web> + Sync), threads: usize) -> Result<Stats, usize> {
	let run = Run {
		init,
		bounds,
		canonical,
		mode: Check,
	};
	let mut nodes = Vec::new();
	match run.parallel(
		workers(threads),
		&mut |_: &Offer<'_, Web>| false,
		Names::NONE,
		&mut nodes,
		&mut crate::Hook::default(),
	) {
		Search::Done(stats) => Ok(stats),
		Search::Hit(_, stats, _) => Err(stats.depth),
		Search::Exceeded(_, _, _, end) => Err(crate::search::trace(init, &nodes, end).events.len() - 1),
	}
}

/// Levels wide enough to fill bins for every thread, dealt to a changing number of them, by
/// state and by canonical key: the counts are the one-thread search's, and a bound or a broken rule stops the pass at the level that reaches it.
#[test]
fn counts_match_one_thread_with_full_bins() {
	let webs: &[_] = if cfg!(miri) {
		&[(30, 2), (100, 3)]
	} else {
		&[(30, 2), (3_000, 3), (20_000, 12)]
	};
	for &(nodes, degree) in webs {
		let web = Web::new(nodes, degree);
		let one = checker(web.clone()).check().unwrap().stats;
		let key = Symmetry(|web: &Web| web.at.clone());
		for threads in [1, 2, 7, 8] {
			let all = |bounds, web: &Web| {
				let result = run(web, bounds, &Identity, threads);
				let keyed = run(web, bounds, &key, threads);
				assert_eq!(keyed, result, "{nodes} nodes on {threads} threads, {bounds:?}");
				result
			};
			let bounds = |states, depth| Bounds {
				states,
				depth,
				replay: None,
			};
			let many = all(bounds(None, None), &web).unwrap();
			assert_eq!(
				Stats {
					queue: one.queue,
					..many
				},
				one
			);
			assert_eq!(all(bounds(Some(one.distinct), Some(one.depth)), &web), Ok(many));
			assert_eq!(all(bounds(Some(one.distinct - 1), None), &web), Err(one.depth - 1));
			assert_eq!(all(bounds(None, Some(one.depth - 1)), &web), Err(one.depth - 1));
			let broken = Web {
				broken: 0,
				..web.clone()
			};
			assert_eq!(all(bounds(None, None), &broken), Err(0));
		}
	}
}

/// Bounds and progress still leave a passing check without any parent storage.
#[test]
fn only_coverage_needs_links_on_a_pass() {
	let web = Web::new(if cfg!(miri) { 100 } else { 3_000 }, 3);
	let expected = checker(web.clone()).check().unwrap().stats;
	macro_rules! run {
		($search:expr) => {{
			let mut search = $search;
			let mut progress = std::mem::take(&mut search.progress);
			let mut seen = crate::coverage::Seen::new(&search.goals);
			let mut nodes = Vec::new();
			let result = search
				.run(Check)
				.parallel(workers(4), &mut seen, Names::NONE, &mut nodes, &mut progress);
			let Search::Done(stats) = result else {
				panic!("the whole graph fits")
			};
			(stats, nodes.len(), nodes.capacity())
		}};
	}
	for covered in [false, true] {
		let (stats, node_len, node_capacity) = if covered {
			run!(
				checker(web.clone())
					.max_states(expected.distinct)
					.max_depth(expected.depth)
					.cover("root", |state| state.at[0] == 0)
					.on_progress(|p| {
						assert_eq!(p.stats.depth + 1, p.levels.len());
						std::ops::ControlFlow::Continue(())
					})
			)
		} else {
			run!(
				checker(web.clone())
					.max_states(expected.distinct)
					.max_depth(expected.depth)
					.on_progress(|p| {
						assert_eq!(p.stats.depth + 1, p.levels.len());
						std::ops::ControlFlow::Continue(())
					})
			)
		};
		assert_eq!(stats.distinct, expected.distinct);
		if covered {
			assert_eq!(node_len, stats.distinct);
			assert_eq!(size_of::<super::Node>(), 8);
		} else {
			assert_eq!(node_capacity, 0);
		}
	}
}

/// Record each source and enabled edge, including those into an already visited key.
/// Even after stealing or delaying a bin, each step belongs to its original parent.
#[test]
fn threads_stay_for_the_whole_pass() {
	#[derive(Default)]
	struct Record {
		workers: Mutex<HashSet<ThreadId>>,
		states: Mutex<HashMap<u32, (usize, u32)>>,
		edges: Mutex<Vec<(u32, usize, u32, u32)>>,
	}
	impl super::Observe<Web> for Record {
		type Local = Option<ThreadId>;

		fn steps(&self) -> bool {
			true
		}

		fn offer(
			&self,
			local: &mut Self::Local,
			offer: &Offer<'_, Web>,
			depth: usize,
			index: u32,
			_: Option<&crate::search::At>,
		) -> bool {
			let id = thread::current().id();
			assert_eq!(
				*local.get_or_insert_with(|| {
					assert!(self.workers.lock().unwrap().insert(id));
					id
				}),
				id
			);
			match offer {
				Offer::State { state, .. } => {
					assert!(
						self.states
							.lock()
							.unwrap()
							.insert(index, (depth, state.at[0]))
							.is_none()
					);
				}
				Offer::Step { before, event, .. } => {
					self.edges
						.lock()
						.unwrap()
						.push((index, depth - 1, before.at[0], **event));
				}
			}
			false
		}
	}
	let web = Web::new(if cfg!(miri) { 100 } else { 3_000 }, 3);
	let mut record = Record::default();
	let mut nodes = Vec::new();
	let run = Run {
		init: &web,
		bounds: Bounds::default(),
		canonical: &Identity,
		mode: Check,
	};
	let pass = run.parallel(
		workers(4),
		&mut record,
		Names::NONE,
		&mut nodes,
		&mut crate::Hook::default(),
	);
	let Search::Done(stats) = pass else {
		panic!("incomplete search")
	};
	assert!(stats.depth > 4);
	assert!(record.workers.into_inner().unwrap().len() <= 4);
	let states = record.states.into_inner().unwrap();
	assert_eq!(states.len(), stats.distinct);
	for (&index, &(depth, at)) in &states {
		let (events, state) = crate::search::path(&web, &nodes, index);
		assert_eq!((events.len(), state.at[0]), (depth, at));
	}
	let edges = record.edges.into_inner().unwrap();
	assert_eq!(edges.len(), stats.generated);
	let mut seen = HashSet::new();
	for (index, depth, at, event) in edges {
		assert_eq!(states[&index], (depth, at));
		assert!(seen.insert((index, event)));
	}
}

#[test]
fn threads_grow_with_the_level() {
	// One for each `spread` states up to 16, then with the root of the level.
	for (len, expected) in [
		(1, 1),
		(255, 1),
		(256, 2),
		(2_048, 16),
		(8_192, 32),
		(32_768, 64),
		(1 << 30, 64),
	] {
		assert_eq!(active(len, 128, 64), expected, "{len}");
	}
	assert_eq!(active(1 << 30, 128, 3), 3);
	assert_eq!(active(usize::MAX, 1, 1024), 1024);
}

/// How far `spread` spreads a level after ones of `len` states taking `each`, on one thread.
fn learned(spread: &mut Spread, levels: usize, len: usize, each: Duration) -> usize {
	for _ in 0..levels {
		spread.learn(len, 1, each * len as u32);
	}
	spread.get()
}

#[test]
fn expensive_steps_spread_narrow_levels() {
	for (each, expected) in [
		(Duration::ZERO, 128),
		(Duration::from_nanos(100), 128),
		(Duration::from_micros(1), 128),
		(Duration::from_micros(10), 20),
		(Duration::from_micros(100), 2),
		(Duration::from_millis(1), 1),
		(Duration::MAX / 1_000, 1),
	] {
		let mut spread = Spread::new(128);
		assert_eq!(spread.get(), 128);
		// From the first level on.
		for _ in 0..3 {
			assert_eq!(learned(&mut spread, 1, 1, each), expected, "{each:?}");
		}
		// Threads sharing a level each take part of it.
		let mut shared = Spread::new(128);
		shared.learn(40, 4, each * 10);
		assert_eq!(shared.get(), expected, "{each:?}");
	}
	let mut slow = Spread::new(128);
	learned(&mut slow, 1, 1, Duration::from_millis(1));
	assert_eq!(slow.active(4, 4), 4);
}

/// A level the host held up spreads none after it, or a few if it is the first, and one of cheap
/// states leaves the rest spread.
#[test]
fn one_odd_level_is_forgotten() {
	let (fast, slow) = (Duration::from_micros(1), Duration::from_millis(1));
	let mut spread = Spread::new(128);
	assert_eq!(learned(&mut spread, 1, 1, 10 * slow), 1);
	assert_eq!(learned(&mut spread, 16, 100, fast), 128);
	assert_eq!(learned(&mut spread, 1, 1, 10 * slow), 128);
	assert_eq!(learned(&mut spread, 1, 100, fast), 128);
	// Slow from here on.
	learned(&mut spread, 1, 4, slow);
	assert_eq!(learned(&mut spread, 1, 4, slow), 1);
	let mut spread = Spread::new(128);
	learned(&mut spread, 1, 1, slow);
	assert_eq!(learned(&mut spread, 1, 4, Duration::ZERO), 1);
	assert_eq!(learned(&mut spread, 1, 4, slow), 1);
}

/// Only levels too narrow for every thread are timed, and none where nothing could be learned.
#[test]
fn few_levels_are_timed() {
	let spread = Spread::new(128);
	assert!(spread.learns(1, 4) && spread.learns(511, 4));
	assert!(!spread.learns(512, 4));
	assert!(!spread.learns(1, 1));
	let mut every = Spread::new(1);
	assert!(!every.learns(1, 4));
	assert_eq!(learned(&mut every, 3, 1, Duration::ZERO), 1);
}

/// Sixteen lanes of states, each a millisecond to step, counting the steps each thread takes.
#[derive(Clone, Debug)]
struct Slow {
	at: (u8, u8),
	steps: Arc<Mutex<HashMap<ThreadId, usize>>>,
}

impl PartialEq for Slow {
	fn eq(&self, other: &Self) -> bool {
		self.at == other.at
	}
}

impl Eq for Slow {}

impl Hash for Slow {
	fn hash<H: Hasher>(&self, state: &mut H) {
		self.at.hash(state);
	}
}

impl Machine for Slow {
	type Event = u8;

	fn step(&self, lane: &u8, cx: Step<'_, Self>) -> crate::Transition {
		*self.steps.lock().unwrap().entry(thread::current().id()).or_default() += 1;
		// Asleep, so threads gain on one whatever cores are free.
		thread::sleep(Duration::from_millis(1));
		cx.update(|next| next.at = (self.at.0 + 1, *lane))
	}

	fn events(&self, out: &mut Vec<u8>) {
		match self.at {
			(0, _) => out.extend(0..16),
			(8, _) => {}
			(_, lane) => out.push(lane),
		}
	}

	fn quiet(&self) -> Result<(), &'static str> {
		Ok(())
	}
}

impl Fair for Slow {
	type Class = ();

	fn fairness(&self, _: &u8, _: &Self, out: &mut Vec<Fairness>) {
		out.push(Fairness::Weak(()));
	}
}

/// Every thread steps states of levels far narrower than `SPREAD`, sharing them well, whether a
/// search keeps no way into a state, does, or records a graph.
#[test]
fn slow_steps_use_every_thread() {
	type Search = fn(Checker<'_, Slow, Parallel>);
	let searches: [(&str, Search); 3] = [
		("check", |many| assert_eq!(many.check().unwrap().stats.distinct, 129)),
		("find", |many| assert!(many.find(|_| false).unwrap().is_none())),
		("live", |many| {
			let ends = Property::eventually("Ends", |slow: &Slow| slow.at.0 == 8);
			many.property(ends).live().unwrap();
		}),
	];
	for (name, search) in searches {
		let slow = Slow {
			at: (0, 0),
			steps: Arc::default(),
		};
		search(checker(slow.clone()).threads(4));
		let steps = slow.steps.lock().unwrap();
		assert_eq!(steps.len(), 4, "{name}: {steps:?}");
		// The time a sleeping search takes is its busiest thread's.
		let (busiest, all) = (steps.values().max().unwrap(), steps.values().sum::<usize>());
		assert!(busiest * 2 < all, "{name}: {steps:?}");
	}
}

/// Two threads take turns, each ringing the other once, so a ring lost to a thread about to
/// park would leave both waiting.
#[test]
fn a_ring_is_never_lost() {
	const TURNS: usize = if cfg!(miri) { 20 } else { 20_000 };
	let turn = AtomicUsize::new(0);
	let bells = [Bell::default(), Bell::default()];
	thread::scope(|scope| {
		for me in 0..2 {
			let (turn, bells) = (&turn, &bells);
			scope.spawn(move || {
				for i in (me..TURNS).step_by(2) {
					bells[me].wait(|| turn.load(Ordering::Acquire) == i);
					turn.store(i + 1, Ordering::Release);
					bells[1 - me].ring();
				}
			});
		}
	});
	assert_eq!(turn.into_inner(), TURNS);
}

/// An observer's own limit is reported in its own words, asked about each level's last state
/// before the observer records that level.
#[test]
fn an_observer_s_limit_ends_the_level_that_passes_it() {
	struct Full {
		most: usize,
		asked: Mutex<Vec<usize>>,
	}

	impl Observe<Web> for Full {
		type Local = ();

		fn steps(&self) -> bool {
			false
		}

		fn offer(&self, (): &mut (), _: &Offer<'_, Web>, _: usize, _: u32, _: Option<&At>) -> bool {
			false
		}

		fn admit(&self, index: usize) {
			lock(&self.asked).push(index);
			assert!(index < self.most, "full");
		}
	}

	let web = Web::new(100, 3);
	let Stats { distinct, depth, .. } = checker(web.clone()).check().unwrap().stats;
	let pass = |most, threads| {
		let full = Full {
			most,
			asked: Mutex::default(),
		};
		let run = Run {
			init: &web,
			bounds: Bounds {
				states: None,
				depth: None,
				replay: None,
			},
			canonical: &Identity,
			mode: Check,
		};
		let passed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
			let (nodes, progress) = (&mut Vec::new(), &mut crate::Hook::default());
			let done = run.pass::<(), _>(workers(threads), &full, Names::NONE, nodes, progress);
			assert!(matches!(done, Ok((Search::Done(_), _))));
		}));
		let said = passed.err().map(|payload| *payload.downcast::<&str>().unwrap());
		(said, full.asked.into_inner().unwrap())
	};
	for threads in [1, 4] {
		let (said, asked) = pass(distinct, threads);
		assert_eq!(said, None);
		// Once a level, and the last reaches nothing new.
		assert_eq!((asked.len(), asked.last()), (depth + 1, Some(&(distinct - 1))));
		let (said, stopped) = pass(distinct - 1, threads);
		assert_eq!((said, &stopped[..]), (Some("full"), &asked[..depth]));
	}

	// Numbered passes (`Visited<Number>`) check `Observe::fits` before constructing
	// `Number::new`, returning `Restart::Overflow` directly without worker panics.
	struct NumberedFull {
		most: usize,
	}

	impl Observe<Web> for NumberedFull {
		type Local = ();

		fn steps(&self) -> bool {
			false
		}

		fn offer(&self, (): &mut (), _: &Offer<'_, Web>, _: usize, _: u32, _: Option<&At>) -> bool {
			false
		}

		fn fits(&self, index: usize) -> bool {
			index < self.most
		}

		fn overflow(&self) -> &'static str {
			"numbered full"
		}

		fn admit(&self, index: usize) {
			assert!(index < self.most, "numbered full");
		}
	}

	let numbered_pass = |most, states_bound, threads| {
		let full = NumberedFull { most };
		let run = Run {
			init: &web,
			bounds: Bounds {
				states: states_bound,
				depth: None,
				replay: None,
			},
			canonical: &Identity,
			mode: Check,
		};
		let (nodes, progress) = (&mut Vec::new(), &mut crate::Hook::default());
		run.pass::<crate::matching::Number, _>(workers(threads), &full, Names::NONE, nodes, progress)
	};

	for threads in [1, 4] {
		// Exact capacity finishes cleanly.
		assert!(matches!(
			numbered_pass(distinct, None, threads),
			Ok((Search::Done(stats), _)) if stats.distinct == distinct
		));
		// Passing the limit mid-level (both inside the prefix and after sharding) returns
		// `Restart::Overflow` directly rather than panicking inside a worker.
		for most in [5, distinct / 2, distinct - 1] {
			let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| numbered_pass(most, None, threads)));
			match result {
				Ok(Err(super::Restart::Overflow(msg))) => assert_eq!(msg, "numbered full"),
				// On 4 workers, each worker's local `next` may stay below `most` while their
				// combined level crosses `most`, which `goal.admit` catches at the level barrier.
				Err(payload) if threads > 1 && most > 5 => {
					assert_eq!(*payload.downcast::<&str>().unwrap(), "numbered full");
				}
				Err(payload) => std::panic::resume_unwind(payload),
				Ok(other) => panic!(
					"expected overflow for most={most} on {threads} threads, got {}",
					match other {
						Ok(_) => "Ok",
						Err(super::Restart::Panic { .. }) => "Restart::Panic",
						Err(super::Restart::Boundary) => "Restart::Boundary",
						Err(super::Restart::Trace(..)) => "Restart::Trace",
						Err(super::Restart::Stopped(..)) => "Restart::Stopped",
						Err(super::Restart::Overflow(..)) => unreachable!(),
					}
				),
			}
		}
		// When `max_states` matches the limit, the bound takes precedence over overflow.
		let bounded = numbered_pass(distinct / 2, Some(distinct / 2), threads);
		assert!(
			matches!(
				bounded,
				Err(super::Restart::Boundary) | Ok((Search::Exceeded(crate::Bound::States(_), ..), _))
			),
			"bound must win over overflow on {threads} threads"
		);
	}
}

/// Parallel liveness past `SPLIT` exercises `Visited<Number>`, `Bin::look_up` with `touch_bin`,
/// and parallel `Dense::resolve` across all workers (`spread: 1` forces multi-worker bins).
#[test]
fn parallel_live_past_split_matches_serial_with_spread_one() {
	#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
	struct Tree {
		at: u32,
		limit: u32,
	}
	impl Machine for Tree {
		type Event = u8;
		fn events(&self, out: &mut Vec<u8>) {
			if self.at * 2 + 1 < self.limit {
				out.extend([0, 1]);
			}
		}
		fn step(&self, event: &u8, cx: Step<'_, Self>) -> crate::Transition {
			let next = self.at * 2 + 1 + u32::from(*event);
			if next < self.limit {
				cx.update(|s| s.at = next)
			} else {
				cx.refuse()
			}
		}
		fn quiet(&self) -> Result<(), &'static str> {
			Ok(())
		}
	}
	impl Fair for Tree {
		type Class = ();
		fn fairness(&self, _: &u8, _: &Self, out: &mut Vec<Fairness>) {
			out.push(Fairness::Weak(()));
		}
	}

	let limit = if cfg!(miri) {
		crate::matching::SPLIT as u32 + 32
	} else {
		crate::matching::SPLIT as u32 + 4_096
	};
	let init = Tree { at: 0, limit };
	let prop = || Property::eventually("leaf", move |t: &Tree| t.at * 2 + 1 >= limit);
	let serial = checker(init).property(prop()).live().unwrap().stats;
	assert!(serial.distinct > crate::matching::SPLIT);

	// Full parallel liveness (`Recording` + `Visited<Number>` + `touch_bin` + `Dense::resolve`).
	// Outside Miri, level widths reach 8,192 (>= 2 * SPREAD = 256) and > 4,096 states (`flood::BLOCK`).
	let par = checker(init).threads(4).property(prop()).live().unwrap().stats;
	assert_eq!(par.distinct, serial.distinct);
	assert_eq!(par.generated, serial.generated);

	// Also exercise `Parallel { threads: 4, spread: 1 }` explicitly (including under Miri).
	let run = Run {
		init: &init,
		bounds: Bounds::default(),
		canonical: &Identity,
		mode: Check,
	};
	let goals = crate::coverage::Goals::<crate::coverage::Goal<'_, Tree>>::default();
	let mut seen = crate::coverage::Seen::new(&goals);
	let mut nodes = Vec::new();
	let mut hook = crate::Hook::default();
	let Ok((Search::Done(spread_one), visited)) =
		run.pass::<crate::matching::Number, _>(workers(4), &mut seen, Names::NONE, &mut nodes, &mut hook)
	else {
		panic!("expected complete numbered pass");
	};
	assert_eq!(spread_one.distinct, serial.distinct);
	let chunks = visited.into_chunks();
	let total: usize = chunks.iter().map(Vec::len).sum();
	assert_eq!(total, serial.distinct);
}
