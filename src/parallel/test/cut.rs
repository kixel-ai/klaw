//! Levels cut by a bound or a violation. Observations end as one thread's do,
//! without exploring again unless a callback panics.

use std::ops::ControlFlow;
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::sync::Condvar;

use super::*;
use crate::tests::spread;
use crate::{Bound, Error, Report, Trace};

/// A node of a graph, told apart by its number.
#[derive(Clone, Debug)]
struct Node {
	at: u32,
	graph: Arc<Graph>,
}

/// What happens where a callback is asked of the [watched](Graph::watched) node's step.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Ask {
	/// Nothing but noting the step, by its goal.
	Nothing,
	/// A panic in `fairness`, in a step predicate, or in the goal on a step.
	Fairness,
	Predicate,
	Goal,
	/// A class is promised the other strength, which the engine panics on.
	Strength,
}

#[derive(Debug)]
struct Graph {
	/// Where each node's events lead, or `None` if refused.
	edges: Vec<Vec<Option<u32>>>,
	/// Each node's distance from the first.
	depths: Vec<usize>,
	/// The level the bound cuts.
	last: usize,
	watched: u32,
	ask: Ask,
	/// A node that breaks the quiet rule.
	broken: u32,
	/// A node that breaks the invariant.
	invalid: u32,
	/// The nodes of the cut level expanded only once another worker passed the bound.
	late: Vec<u32>,
	/// Unset for a search on one thread, which has no worker to wait for.
	crewed: bool,
	crew: Mutex<Seen>,
	changed: Condvar,
}

#[derive(Debug, Default)]
struct Seen {
	/// The threads that expanded the cut level.
	workers: HashSet<ThreadId>,
	/// Whether the bound is passed.
	cut: bool,
	/// How often the watched step was asked about.
	asked: usize,
}

impl Graph {
	fn new(edges: Vec<Vec<Option<u32>>>, last: usize) -> Self {
		let mut depths = vec![usize::MAX; edges.len()];
		depths[0] = 0;
		let mut queue = std::collections::VecDeque::from([0]);
		while let Some(from) = queue.pop_front() {
			for &to in edges[from].iter().flatten() {
				if depths[to as usize] == usize::MAX {
					depths[to as usize] = depths[from] + 1;
					queue.push_back(to as usize);
				}
			}
		}
		Self {
			edges,
			depths,
			last,
			watched: u32::MAX,
			ask: Ask::Nothing,
			broken: u32::MAX,
			invalid: u32::MAX,
			late: Vec::new(),
			crewed: false,
			crew: Mutex::default(),
			changed: Condvar::new(),
		}
	}

	/// The same graph to search on one thread, or on several, which must share the cut level.
	fn node(&self, crewed: bool) -> Node {
		Node {
			at: 0,
			graph: Arc::new(Self {
				edges: self.edges.clone(),
				depths: self.depths.clone(),
				late: self.late.clone(),
				crewed,
				crew: Mutex::default(),
				changed: Condvar::new(),
				..*self
			}),
		}
	}

	fn width(&self, depth: usize) -> usize {
		self.depths.iter().filter(|&&d| d == depth).count()
	}
}

impl Node {
	/// A callback is asked of a step out of this node. Whether it is the one to act on it.
	fn asked(&self, ask: Ask) -> bool {
		let acts = self.at == self.graph.watched && self.graph.ask == ask;
		if acts {
			self.graph.crew.lock().unwrap().asked += 1;
		}
		acts
	}

	fn panics(&self, ask: Ask) {
		if self.asked(ask) {
			// Without the hook, whose message each would print.
			resume_unwind(Box::new(format!("{ask:?}")));
		}
	}
}

impl PartialEq for Node {
	fn eq(&self, other: &Self) -> bool {
		self.at == other.at
	}
}

impl Eq for Node {}

impl Hash for Node {
	fn hash<H: Hasher>(&self, state: &mut H) {
		self.at.hash(state);
	}
}

impl Machine for Node {
	type Event = usize;

	fn events(&self, out: &mut Vec<usize>) {
		let graph = &*self.graph;
		if graph.crewed && graph.depths[self.at as usize] == graph.last {
			// Two workers claim a state each before either goes on. A replay on one thread
			// finds both conditions met.
			let mut crew = graph.crew.lock().unwrap();
			crew.workers.insert(thread::current().id());
			graph.changed.notify_all();
			let late = graph.late.contains(&self.at);
			drop(
				graph
					.changed
					.wait_while(crew, |crew| crew.workers.len() < 2 || late && !crew.cut)
					.unwrap(),
			);
		}
		out.extend(0..graph.edges[self.at as usize].len());
	}

	fn step(&self, event: &usize, cx: Step<'_, Self>) -> crate::Transition {
		let graph = &*self.graph;
		let edges = &graph.edges[self.at as usize];
		let deep = |to: u32| graph.depths[to as usize] > graph.last;
		if edges[..*event].iter().flatten().any(|&to| deep(to)) {
			// This node's earlier step is past the bound by now.
			graph.crew.lock().unwrap().cut = true;
			graph.changed.notify_all();
		}
		let Some(to) = edges[*event] else {
			return cx.refuse();
		};
		cx.update(|next| next.at = to)
	}

	fn invariant(&self) -> Result<(), &'static str> {
		(self.at != self.graph.invalid).then_some(()).ok_or("invariant")
	}

	fn quiet(&self) -> Result<(), &'static str> {
		if self.at == self.graph.broken {
			Err("quiet")
		} else {
			Ok(())
		}
	}
}

impl Fair for Node {
	type Class = ();

	fn fairness(&self, _: &usize, _: &Self, out: &mut Vec<Fairness>) {
		self.panics(Ask::Fairness);
		out.push(if self.asked(Ask::Strength) {
			Fairness::Strong(())
		} else {
			Fairness::Weak(())
		});
	}
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Way {
	Check,
	Properties,
	Live,
}

/// How a search ended, and what it took to get there.
#[derive(Debug)]
struct Ran {
	/// The verdict or panic, with all that does not vary between ties.
	end: String,
	/// The events of its trace, if any.
	trace: Vec<usize>,
	/// How often it explored from the initial state, asking the callback.
	roots: usize,
	asked: usize,
	workers: usize,
}

/// Search `graph` up to `bound` on `threads`, or on one as [`Full`](crate::Full) does if zero.
/// `cancel` is what the callback answers once the cut level is under way.
fn search(graph: &Graph, way: Way, keyed: bool, bound: Bound, threads: usize, cancel: bool) -> Ran {
	let init = graph.node(threads > 1);
	let (mut roots, mut last) = (0, 0);
	let holds = |before: &Node, _: &Node| {
		before.panics(Ask::Predicate);
		true
	};
	let goal = |before: &Node, _: &usize, _: &Node| {
		before.panics(Ask::Goal);
		before.asked(Ask::Nothing);
		false
	};
	let progress = |p: &crate::Progress<'_>| {
		roots += usize::from(p.stats.depth == 0);
		last += usize::from(p.stats.depth == graph.last);
		if cancel && last == 2 {
			ControlFlow::Break(())
		} else {
			ControlFlow::Continue(())
		}
	};
	macro_rules! run {
		($checker:expr) => {{
			let checker = $checker.cover_step("step", goal);
			match way {
				Way::Check => checker.check(),
				Way::Properties => checker
					.property(Property::<_, crate::Graph>::recoverable("recovers", |_| true).allow_vacuous())
					.properties(),
				Way::Live => checker.property(Property::steps_settle("settles", holds)).live(),
			}
		}};
	}
	macro_rules! keyed {
		($checker:expr) => {{
			let checker = $checker.on_progress(progress);
			if keyed {
				run!(checker.quotient(|node: &Node| node.at).assume_sound())
			} else {
				run!(checker)
			}
		}};
	}
	let one = checker(init.clone());
	let one = match bound {
		Bound::Depth(n) => one.max_depth(n),
		Bound::States(n) => one.max_states(n),
		_ => unreachable!("no other bound cuts a checker"),
	};
	let result = catch_unwind(AssertUnwindSafe(|| {
		if threads == 0 {
			keyed!(one)
		} else {
			keyed!(spread(one, threads))
		}
	}));
	let (end, trace) = ended(result);
	let crew = init.graph.crew.lock().unwrap();
	Ran {
		end,
		trace,
		roots,
		asked: crew.asked,
		workers: crew.workers.len(),
	}
}

type Verdict = Result<Report<Trace<Node>>, Error<Trace<Node>>>;

fn ended(result: thread::Result<Verdict>) -> (String, Vec<usize>) {
	let counts = |stats| Stats { queue: 0, ..stats };
	match result {
		Err(panic) => (*panic.downcast::<String>().expect("a message"), Vec::new()),
		Ok(Err(Error::Exceeded(cut))) => {
			cut.trace.replay().finish();
			let end = format!("{:?} {:?} {:?}", cut.bound, counts(cut.stats), cut.levels);
			(end, cut.trace.events)
		}
		Ok(Err(Error::Violation(violation))) => {
			violation.replay().finish();
			(violation.rule.to_string(), violation.trace().events.clone())
		}
		Ok(Err(Error::Uncovered(uncovered))) => (format!("pass {:?}", counts(uncovered.stats)), Vec::new()),
		Ok(other) => panic!("the goal never holds: {other:?}"),
	}
}

const WAYS: [(Way, &[Ask]); 3] = [
	(Way::Check, &[Ask::Nothing, Ask::Goal]),
	(Way::Properties, &[Ask::Nothing, Ask::Goal]),
	(
		Way::Live,
		&[Ask::Nothing, Ask::Fairness, Ask::Predicate, Ask::Goal, Ask::Strength],
	),
];

/// With progress each worker claims one state per turn, from the back. Workers take 3 and
/// 2 together, so 3's bin publishes the failed invariant before 1 even steps. Serial order
/// asks about 1 → 0 first. The second edge into 4 must still be withheld. A parallel pass
/// with one worker admits inline in reverse order.
#[test]
fn an_earlier_step_can_panic_before_a_broken_invariant() {
	let edges = vec![
		vec![Some(1), Some(2), Some(3)],
		vec![Some(0), Some(4)],
		vec![],
		vec![Some(4)],
		vec![],
	];
	let mut graph = Graph {
		watched: 1,
		invalid: 4,
		..Graph::new(edges, 1)
	};
	for (way, asks) in WAYS {
		for &ask in asks.iter().rev() {
			graph.ask = ask;
			let run = |threads| search(&graph, way, false, Bound::Depth(2), threads, false);
			let one = run(0);
			let panics = ask != Ask::Nothing;
			assert_eq!(one.end.starts_with("klaw: "), panics, "{way:?} {ask:?}: {one:?}");
			for threads in [2, 1] {
				let many = run(threads);
				let context = format!("{way:?} {ask:?}, {threads} threads");
				assert_eq!(many.end, one.end, "{context}");
				// Either edge into 4 is a shortest counterexample.
				assert_eq!(many.trace.len(), one.trace.len(), "{context}");
				assert_eq!(many.asked, 1 + usize::from(panics), "{context}");
				assert_eq!(many.roots, 1 + usize::from(ask == Ask::Goal), "{context}");
				if threads > 1 {
					assert!(many.workers >= 2, "{context}");
				}
			}
		}
	}
}

/// One worker passes the bound before another is asked about a step from a second state, which
/// comes before the cut in serial order or after it. The step is asked about either way, without
/// exploring again unless that panics, and then only a panic before the cut is reported.
fn observes_past_a_cut(after: bool) {
	// The cut is out of 1 or 2, and the last event tells that it was taken.
	let (cut, back) = (vec![Some(3), None], vec![Some(0)]);
	let (first, second) = if after { (cut, back) } else { (back, cut) };
	let watched = if after { 2 } else { 1 };
	for (way, asks) in WAYS {
		for &ask in asks {
			for bound in [Bound::Depth(1), Bound::States(3)] {
				for keyed in [false, true] {
					let edges = vec![vec![Some(1), Some(2)], first.clone(), second.clone(), vec![]];
					let graph = Graph {
						watched,
						ask,
						late: vec![watched],
						..Graph::new(edges, 1)
					};
					let context = format!("{way:?} {ask:?} {bound:?}, keyed {keyed}, after {after}");
					let one = search(&graph, way, keyed, bound, 0, false);
					let many = search(&graph, way, keyed, bound, 2, false);
					assert_eq!((&many.end, &many.trace), (&one.end, &one.trace), "{context}");
					let panics = ask != Ask::Nothing;
					assert_eq!(
						one.end.starts_with("klaw: "),
						panics && !after,
						"{context}: {}",
						one.end
					);
					// Only the replay of a panic asks again, in serial order.
					assert_eq!(one.asked, usize::from(!after), "{context}");
					assert_eq!(many.asked, 1 + usize::from(panics && !after), "{context}");
					// The callback hears of a second search only if the goal may have held already.
					assert_eq!(
						(one.roots, many.roots),
						(1, 1 + usize::from(ask == Ask::Goal)),
						"{context}"
					);
					assert!(many.workers >= 2, "{context}");
				}
			}
		}
	}
}

#[test]
fn a_step_after_the_cut_in_serial_order_changes_nothing() {
	observes_past_a_cut(true);
}

#[test]
fn a_step_before_the_cut_in_serial_order_still_panics() {
	observes_past_a_cut(false);
}

/// One worker passes the bound, then another finds a broken quiet rule, both before a third state
/// is expanded. The violation survives the cut and a callback that says to stop, unless asking
/// about the third state's step panics, which comes first in serial order.
#[test]
fn a_violation_outlives_a_cut_and_a_cancellation() {
	for (way, asks) in WAYS {
		for &ask in asks {
			for broken in [true, false] {
				for cancel in [false, true] {
					// The last states of a level are claimed first: 3 and 2, then 1 in another turn.
					let edges = vec![
						vec![Some(1), Some(2), Some(3)],
						vec![Some(0)],
						vec![],
						vec![Some(4), None],
						vec![],
					];
					let graph = Graph {
						watched: 1,
						ask,
						broken: if broken { 2 } else { u32::MAX },
						late: vec![2],
						..Graph::new(edges, 1)
					};
					let context = format!("{way:?} {ask:?}, broken {broken}, cancel {cancel}");
					let one = search(&graph, way, false, Bound::Depth(1), 0, false);
					let many = search(&graph, way, false, Bound::Depth(1), 2, cancel);
					assert!(many.workers >= 2, "{context}");
					if cancel && !broken {
						// Stopped before the third state, so nothing asked about its step.
						assert!(many.end.starts_with("Stopped"), "{context}: {}", many.end);
						assert_eq!((many.roots, many.asked), (1, 0), "{context}");
						continue;
					}
					assert_eq!((&many.end, &many.trace), (&one.end, &one.trace), "{context}");
					let panics = ask != Ask::Nothing;
					assert_eq!(one.end.starts_with("klaw: "), panics, "{context}: {}", one.end);
					assert_eq!(one.end == "quiet", broken && !panics, "{context}: {}", one.end);
					assert_eq!(many.asked, 1 + usize::from(panics), "{context}");
					// Once it said to stop, the callback hears no more.
					let again = ask == Ask::Goal && !cancel;
					assert_eq!(many.roots, 1 + usize::from(again), "{context}");
				}
			}
		}
	}
}

/// Random graphs cut at every depth, and not at all: each ends as on one thread, exploring once.
#[test]
fn a_cut_explores_once() {
	let mut seed = 0x9e37_79b9_7f4a_7c15_u64;
	let mut next = move |bound: u32| {
		seed ^= seed << 13;
		seed ^= seed >> 7;
		seed ^= seed << 17;
		(seed >> 11) as u32 % bound
	};
	let (mut cuts, mut passes) = (0, 0);
	for round in 0..if cfg!(miri) { 2 } else { 100 } {
		let nodes = 2 + next(60);
		let edges: Vec<Vec<_>> = (0..nodes)
			.map(|_| (0..next(5)).map(|_| (next(6) > 0).then(|| next(nodes))).collect())
			.collect();
		let whole = Graph::new(edges.clone(), 0);
		let deepest = whole.depths.iter().copied().filter(|&d| d != usize::MAX).max().unwrap();
		for last in 0..=deepest {
			let graph = Graph::new(edges.clone(), last);
			if graph.width(last) < 2 {
				continue;
			}
			let threads = 2 + round % 7;
			let admitted = (0..=last).map(|depth| graph.width(depth)).sum();
			for (way, _) in WAYS {
				for bound in [Bound::Depth(last), Bound::States(admitted)] {
					let context = format!("{way:?} {bound:?}, {threads} threads, {edges:?}");
					let one = search(&graph, way, false, bound, 0, false);
					let many = search(&graph, way, false, bound, threads, false);
					assert_eq!((&many.end, many.trace.len()), (&one.end, one.trace.len()), "{context}");
					assert_eq!(many.roots, 1, "{context}");
					assert!(many.workers >= 2, "{context}");
					*if last < deepest { &mut cuts } else { &mut passes } += 1;
				}
			}
		}
	}
	assert!(cfg!(miri) || cuts > 300 && passes > 100, "{cuts} {passes}");
}

/// An invariant panic inside `Partition::validate` leaves `Partition::unchecked == true`
/// across mutex poison recovery. Contending workers that recover the same partition
/// must withhold step observations into it, while steps targeting a different partition
/// are unaffected.
#[test]
fn partition_unchecked_survives_poison_and_stays_local_to_partition() {
	use crate::hash::Engine;
	use crate::matching::part;

	let engine = Engine::detect();
	let pick_in_part = |want: usize, skip: &[u32]| {
		(10u32..)
			.find(|id| !skip.contains(id) && part(engine.digest(id), 2) == want)
			.unwrap()
	};
	// Root 0 expands to two level-1 nodes: 1 (worker A) and 2 (worker B).
	// Worker A steps 1 -> panic_target (partition 0), which panics inside invariant().
	// Worker B steps 2 -> other_part (partition 1, unaffected; also checked directly
	// on `Partition` below) and 2 -> same_part (partition 0, withheld once poisoned).
	let panic_target = pick_in_part(0, &[]);
	let same_part = pick_in_part(0, &[panic_target]);
	let other_part = pick_in_part(1, &[]);

	#[derive(Debug, Default)]
	struct SyncState {
		in_invariant: bool,
		worker_b_ready: bool,
		observed_targets: Vec<u32>,
	}

	#[derive(Clone, Debug)]
	struct PoisonMachine {
		at: u32,
		panic_target: u32,
		same_part: u32,
		other_part: u32,
		sync: Arc<(Mutex<SyncState>, Condvar)>,
	}

	impl PartialEq for PoisonMachine {
		fn eq(&self, other: &Self) -> bool {
			self.at == other.at
		}
	}
	impl Eq for PoisonMachine {}
	impl Hash for PoisonMachine {
		fn hash<H: Hasher>(&self, h: &mut H) {
			self.at.hash(h);
		}
	}

	impl Machine for PoisonMachine {
		type Event = u32;

		fn events(&self, out: &mut Vec<u32>) {
			match self.at {
				0 => out.extend([1, 2]),
				1 => out.push(self.panic_target),
				2 => {
					// Wait until worker A is holding partition 0 inside `invariant()`, then
					// signal it to panic so worker B contends on the poisoned partition 0
					// before worker A finishes unwinding and halts the crew.
					let (lock, cv) = &*self.sync;
					let mut st = lock.lock().unwrap();
					st = cv.wait_while(st, |s| !s.in_invariant).unwrap();
					st.worker_b_ready = true;
					cv.notify_all();
					drop(st);
					out.extend([self.other_part, self.same_part]);
				}
				_ => {}
			}
		}

		fn step(&self, event: &u32, cx: Step<'_, Self>) -> crate::Transition {
			cx.update(|next| next.at = *event)
		}

		fn invariant(&self) -> Result<(), &'static str> {
			if self.at == self.panic_target {
				let (lock, cv) = &*self.sync;
				let mut st = lock.lock().unwrap();
				st.in_invariant = true;
				cv.notify_all();
				st = cv.wait_while(st, |s| !s.worker_b_ready).unwrap();
				drop(st);
				// Unwind while holding partition 0's lock so `unchecked` stays `true`.
				panic!("invariant poison boom");
			}
			Ok(())
		}

		fn quiet(&self) -> Result<(), &'static str> {
			Ok(())
		}
	}

	struct Observer {
		sync: Arc<(Mutex<SyncState>, Condvar)>,
		same_part: u32,
	}

	impl Observe<PoisonMachine> for Observer {
		type Local = ();

		fn steps(&self) -> bool {
			true
		}

		fn offer(&self, (): &mut (), offer: &Offer<'_, PoisonMachine>, _: usize, _: u32, _: Option<&At>) -> bool {
			if let Offer::Step { after, .. } = offer {
				let (lock, cv) = &*self.sync;
				let mut st = lock.lock().unwrap();
				st.observed_targets.push(after.at);
				if after.at == self.same_part {
					cv.notify_all();
				}
			}
			false
		}
	}

	// Verify both same-partition rejection and cross-partition non-rejection directly
	// through `Run::pass` (where no serial replay hides the parallel observation behavior).
	// Also test when the panic happens BEFORE worker B finishes its bins: worker B locks
	// partition 1 first (unpoisoned -> observes `other_part`), then locks poisoned
	// partition 0 (`unchecked == true` -> withholds `same_part`).
	let sync = Arc::new((Mutex::new(SyncState::default()), Condvar::new()));
	let init = PoisonMachine {
		at: 0,
		panic_target,
		same_part,
		other_part,
		sync: sync.clone(),
	};
	let observer = Observer {
		sync: sync.clone(),
		same_part,
	};
	let run = Run {
		init: &init,
		bounds: Bounds::default(),
		canonical: &Identity,
		mode: Check,
	};
	let mut nodes = Vec::new();
	let result = run.pass::<(), _>(
		workers(2),
		&observer,
		Names::NONE,
		&mut nodes,
		&mut crate::Hook::default(),
	);
	assert!(
		matches!(result, Err(crate::parallel::Restart::Panic { .. })),
		"expected worker panic"
	);
	let observed = sync.0.lock().unwrap().observed_targets.clone();
	assert!(
		!observed.contains(&same_part),
		"poisoned partition must withhold observations on same partition: {observed:?}"
	);
	assert!(
		!observed.contains(&panic_target),
		"panicking target must never be observed: {observed:?}"
	);

	// Direct deterministic contention test on `Partition`: worker 1 poisons partition 0
	// inside `validate` while worker 2 is blocked on its mutex; worker 2 recovers the
	// poisoned lock and sees `rejects` return `true` for every fingerprint in partition 0,
	// while a separate partition 1 still returns `false`.
	let p0 = Arc::new(Mutex::new(crate::parallel::Partition::<()>::default()));
	let p1 = Arc::new(Mutex::new(crate::parallel::Partition::<()>::default()));
	let barrier = Arc::new((Mutex::new((false, false)), Condvar::new()));
	let print_a = engine.digest(&panic_target);
	let print_b = engine.digest(&same_part);
	let print_c = engine.digest(&other_part);

	thread::scope(|s| {
		let (p0_a, b_a) = (p0.clone(), barrier.clone());
		let h1 = s.spawn(move || {
			let mut guard = p0_a.lock().unwrap();
			let _ = guard.validate(print_a, || {
				let (m, cv) = &*b_a;
				let mut st = m.lock().unwrap();
				st.0 = true;
				cv.notify_all();
				st = cv.wait_while(st, |s| !s.1).unwrap();
				drop(st);
				panic!("validate poison");
			});
		});
		let (p0_b, p1_b, b_b) = (p0.clone(), p1.clone(), barrier.clone());
		let h2 = s.spawn(move || {
			{
				let (m, cv) = &*b_b;
				let mut st = m.lock().unwrap();
				st = cv.wait_while(st, |s| !s.0).unwrap();
				st.1 = true;
				cv.notify_all();
			}
			// Contends on p0's poisoned mutex and recovers it via `lock`.
			let guard0 = lock(&p0_b);
			assert!(guard0.rejects(print_a), "panicking entry must be rejected");
			assert!(
				guard0.rejects(print_b),
				"unrelated entry in the poisoned partition must be rejected"
			);
			drop(guard0);
			let guard1 = lock(&p1_b);
			assert!(!guard1.rejects(print_c), "cross-partition entry must not be rejected");
		});
		assert!(h1.join().is_err());
		h2.join().unwrap();
	});
}
