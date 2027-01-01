//! Histories matched by a key, over random tables whose states fall into classes that behave alike,
//! against a plain breadth-first walk of the classes, and keys that merge classes that do not.

use std::collections::{HashSet, VecDeque};
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, ThreadId};
use std::time::{Duration, Instant};

use klaw::history::{Histories, HistoryStep, Rules};
use klaw::{Bound, Error, Exceeded, History, Report, Transition, history};

use super::{Draw, fuzz, panics, seed_count};

/// What an event does to a class.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Does {
	/// Never offered.
	Nothing,
	/// Offered, but refused.
	Refuse,
	/// Leads to this class, breaking the step's rule if `false`.
	Lead(u8, bool),
}

const EVENTS: u8 = 3;

#[derive(Clone, Debug)]
struct Class {
	does: [Does; EVENTS as usize],
	invariant: bool,
	quiet: bool,
	goal: bool,
}

impl Class {
	/// Each event accepted, with where it leads and whether its step keeps its rule.
	fn leads(&self) -> impl Iterator<Item = (u8, u8, bool)> + '_ {
		(0..).zip(self.does).filter_map(|(event, does)| match does {
			Does::Lead(to, keeps) => Some((event, to, keeps)),
			_ => None,
		})
	}

	fn refused(&self) -> usize {
		self.does.iter().filter(|does| **does == Does::Refuse).count()
	}
}

/// Which event leads to which copy of a class also depends on the copy it leaves.
#[derive(Clone, Debug)]
struct Table {
	classes: Vec<Class>,
	turns: [u8; 6],
}

/// Neither `Clone`, `Eq`, nor `Hash`: a search may only ask for its key.
struct Live {
	class: u8,
	copy: u8,
}

impl Table {
	/// One event in `idle` is never offered, and one is refused.
	fn new(next: &mut Draw, classes: u64, idle: u64) -> Self {
		let one = |next: &mut Draw| {
			let does = std::array::from_fn(|_| match next(idle) {
				0 => Does::Nothing,
				1 => Does::Refuse,
				_ => Does::Lead(next(classes) as u8, next(16) != 0),
			});
			Class {
				does,
				invariant: next(14) != 0,
				quiet: next(3) != 0,
				goal: next(4) == 0,
			}
		};
		Self {
			classes: (0..classes).map(|_| one(next)).collect(),
			turns: std::array::from_fn(|_| next(2) as u8),
		}
	}

	/// Enough classes for a level that several threads share, and few enough flaws to reach it.
	fn wide(next: &mut Draw) -> Self {
		let classes = 12 + next(13);
		let mut table = Self::new(next, classes, 12).lawful();
		for _ in 0..next(3) {
			let class = &mut table.classes[next(classes) as usize];
			match next(3) {
				0 => class.invariant = false,
				1 => (class.quiet, class.does) = (false, [Does::Nothing; EVENTS as usize]),
				_ => {
					if let Does::Lead(_, keeps) = &mut class.does[next(EVENTS.into()) as usize] {
						*keeps = false;
					}
				}
			}
		}
		table
	}

	/// The same table with no rule broken.
	fn lawful(&self) -> Self {
		let mut lawful = self.clone();
		for class in &mut lawful.classes {
			(class.invariant, class.quiet) = (true, true);
			for does in &mut class.does {
				if let Does::Lead(_, keeps) = does {
					*keeps = true;
				}
			}
		}
		lawful
	}

	fn class(&self, class: u8) -> &Class {
		&self.classes[class as usize]
	}
}

impl History for &Table {
	type Event = u8;
	type State = Live;

	fn init(&self, _: &mut Rules) -> Live {
		Live { class: 0, copy: 0 }
	}

	fn events(&self, _: &[u8], state: &Live, out: &mut Vec<u8>) {
		let does = self.class(state.class).does;
		out.extend((0..EVENTS).filter(|&event| does[event as usize] != Does::Nothing));
	}

	fn step(&self, state: Live, &event: &u8, cx: HistoryStep<'_, Live>) -> Transition {
		let Does::Lead(class, keeps) = self.class(state.class).does[event as usize] else {
			return cx.refuse();
		};
		let copy = self.turns[usize::from(state.copy * EVENTS + event)];
		let (_, mut commit) = cx.commit(Live { class, copy });
		commit.require(keeps, "step");
		commit.done()
	}

	fn invariant(&self, state: &Live) -> Result<(), &'static str> {
		if self.class(state.class).invariant {
			Ok(())
		} else {
			Err("invariant")
		}
	}

	fn quiet(&self, state: &Live) -> Result<(), &'static str> {
		if self.class(state.class).quiet {
			Ok(())
		} else {
			Err("quiet")
		}
	}
}

/// How many histories of one length two threads share.
const SHARED: usize = 8;

/// A table whose first history longer than a shared level holds its thread up until another joins,
/// as a level this small is otherwise over before a second thread wakes.
struct Crew<'a> {
	table: &'a Table,
	/// How long the histories are that lead on from the first level wide enough to share.
	past: Option<usize>,
	seen: Mutex<HashSet<ThreadId>>,
	/// Whether to go on without another thread, as none came in time.
	alone: AtomicBool,
}

impl<'a> Crew<'a> {
	/// Long enough to wake a thread many times over. A search waits this out once at most.
	const PATIENCE: Duration = Duration::from_micros(200);

	fn new(table: &'a Table, depth: Depth) -> Self {
		let firsts = firsts(table, depth, true);
		let width = |length: usize| firsts.iter().filter(|(_, path)| path.len() == length).count();
		Self {
			table,
			past: (0..depth.most)
				.find(|&length| width(length) >= SHARED)
				.map(|length| length + 1),
			seen: Mutex::default(),
			alone: AtomicBool::new(false),
		}
	}

	/// Before each search.
	fn muster(&self) -> &Self {
		self.seen.lock().unwrap().clear();
		self.alone.store(false, Ordering::Relaxed);
		self
	}

	fn met(&self) -> bool {
		self.seen.lock().unwrap().len() > 1
	}

	fn attend(&self) {
		self.seen.lock().unwrap().insert(thread::current().id());
		let start = Instant::now();
		while !self.alone.load(Ordering::Relaxed) && !self.met() {
			if start.elapsed() > Self::PATIENCE {
				self.alone.store(true, Ordering::Relaxed);
			}
			thread::yield_now();
		}
	}
}

impl History for &Crew<'_> {
	type Event = u8;
	type State = Live;

	fn init(&self, rules: &mut Rules) -> Live {
		self.table.init(rules)
	}

	fn events(&self, history: &[u8], state: &Live, out: &mut Vec<u8>) {
		if Some(history.len()) == self.past {
			self.attend();
		}
		self.table.events(history, state, out);
	}

	fn step(&self, state: Live, event: &u8, cx: HistoryStep<'_, Live>) -> Transition {
		self.table.step(state, event, cx)
	}

	fn invariant(&self, state: &Live) -> Result<(), &'static str> {
		self.table.invariant(state)
	}

	fn quiet(&self, state: &Live) -> Result<(), &'static str> {
		self.table.quiet(state)
	}
}

/// How far a search goes.
#[derive(Clone, Copy, Debug)]
struct Depth {
	most: usize,
	/// Whether a longer history is an error, rather than left out.
	required: bool,
}

/// The first history reaching each class within `depth`, breadth first, or every one of them if not
/// `keyed`. A search that must not pass
/// its depth tells equal keys at two depths apart, or it would miss that a cycle goes on.
fn firsts(table: &Table, depth: Depth, keyed: bool) -> Vec<(u8, Vec<u8>)> {
	let mut queue = VecDeque::from([(0, Vec::new())]);
	let (mut seen, mut firsts) = (HashSet::new(), Vec::new());
	while let Some((class, path)) = queue.pop_front() {
		if keyed && !seen.insert((class, if depth.required { path.len() } else { 0 })) {
			continue;
		}
		if path.len() < depth.most {
			for (event, to, _) in table.class(class).leads() {
				queue.push_back((to, [&path[..], &[event]].concat()));
			}
		}
		firsts.push((class, path));
	}
	firsts
}

#[derive(Debug, PartialEq, Eq)]
enum Ended {
	/// How many histories were kept, refused, and quiet, and the longest.
	Pass([usize; 4]),
	Broken(String, Vec<u8>),
	/// The bound, and how long the history past it is.
	Exceeded(Bound, usize),
}

fn exceeded(exceeded: &Exceeded<Vec<u8>>) -> Ended {
	Ended::Exceeded(exceeded.bound, exceeded.trace.len())
}

fn ended(result: Result<Report<Vec<u8>>, Error<Vec<u8>>>) -> Ended {
	match result {
		Ok(report) => {
			let stats = report.stats;
			Ended::Pass([stats.distinct, stats.refused, stats.quiet, stats.depth])
		}
		Err(Error::Violation(violation)) => Ended::Broken(violation.rule.to_string(), violation.trace().clone()),
		Err(Error::Exceeded(past)) => exceeded(&past),
		Err(error) => panic!("no verdict: {error}"),
	}
}

/// Past a required depth if a history that long goes on, which also passes the count if `firsts` are
/// all it allows, and then reports that.
fn deeper(table: &Table, depth: Depth, firsts: &[(u8, Vec<u8>)], most: usize) -> Option<Ended> {
	let goes_on =
		|(class, path): &(u8, Vec<u8>)| path.len() == depth.most && table.class(*class).leads().next().is_some();
	let bound = if firsts.len() == most {
		Bound::Histories(most)
	} else {
		Bound::Depth(depth.most)
	};
	(depth.required && firsts.iter().any(goes_on)).then_some(Ended::Exceeded(bound, depth.most + 1))
}

/// What a check of at most `most` histories must end with, if those within `depth` are no more.
fn checked(table: &Table, depth: Depth, most: usize, keyed: bool) -> Ended {
	let firsts = firsts(table, depth, keyed);
	let mut broken = Vec::new();
	for (place, (class, path)) in firsts.iter().enumerate() {
		let class = table.class(*class);
		if !class.invariant {
			// After the step that led here, and before any step out of a later history.
			let parent = path
				.split_last()
				.and_then(|(_, parent)| firsts.iter().position(|(_, path)| path == parent));
			broken.push((
				(path.len(), false, parent, path.last().copied()),
				"invariant",
				path.clone(),
			));
		}
		if path.len() < depth.most {
			for (event, _, keeps) in class.leads() {
				if !keeps {
					let path = [&path[..], &[event]].concat();
					broken.push(((path.len(), false, Some(place), Some(event)), "step", path));
				}
			}
		}
		let checks_quiet = path.len() < depth.most || depth.required;
		if checks_quiet && class.leads().next().is_none() && !class.quiet {
			broken.push(((path.len(), true, Some(place), None), "quiet", path.clone()));
		}
	}
	if let Some((_, rule, path)) = broken.into_iter().min_by_key(|(key, ..)| *key) {
		return Ended::Broken(rule.into(), path);
	}
	let leads = |class: &u8| table.class(*class).leads().next().is_some();
	if let Some(deeper) = deeper(table, depth, &firsts, most) {
		return deeper;
	}
	// At a required depth each history must be tried, to see that it ends.
	let tried = || {
		firsts
			.iter()
			.filter(|(_, path)| path.len() < depth.most || depth.required)
	};
	Ended::Pass([
		firsts.len(),
		tried().map(|(class, _)| table.class(*class).refused()).sum(),
		tried().filter(|(class, _)| !leads(class)).count(),
		firsts
			.iter()
			.map(|(_, path)| path.len())
			.max()
			.expect("the empty history"),
	])
}

/// The first history a goal holds of, `quiet` if only where nothing leads on, or the bound passed.
fn found(table: &Table, depth: Depth, most: usize, quiet: bool) -> Result<Option<Vec<u8>>, Ended> {
	let firsts = firsts(table, depth, true);
	let ends = |(class, path): &&(u8, Vec<u8>)| {
		let class = table.class(*class);
		let terminal = (path.len() < depth.most || depth.required) && class.leads().next().is_none();
		class.goal && (!quiet || terminal)
	};
	if let Some((_, path)) = firsts.iter().take(most).find(ends) {
		return Ok(Some(path.clone()));
	}
	if let Some((_, path)) = firsts.get(most) {
		return Err(Ended::Exceeded(Bound::Histories(most), path.len()));
	}
	match deeper(table, depth, &firsts, most) {
		Some(deeper) => Err(deeper),
		None => Ok(None),
	}
}

fn search<'a, H: History<Event = u8, State = Live>>(model: H, depth: Depth) -> Histories<'a, H> {
	if depth.required {
		history(model).max_depth(depth.most)
	} else {
		history(model).up_to(depth.most)
	}
}

fn class(state: &Live) -> u8 {
	state.class
}

/// Each way to match by a key that is sound, and whether it walks every history rather than the first
/// to each key, as a full audit does to check the key.
macro_rules! ways {
	($search:expr) => {
		[
			(true, $search.key(class).assume_sound().check()),
			(true, $search.key(class).audit_merges().check()),
			(true, $search.threads(2).key(class).assume_sound().check()),
			(false, $search.key(class).audit().check()),
			(false, $search.threads(3).key(class).audit().check()),
			(false, $search.check()),
			(false, $search.threads(2).audit().check()),
		]
	};
}

#[test]
#[ignore = "run the configurable batch with just fuzz-smoke"]
fn history_key_fuzz_smoke() {
	let tally = fuzz(seed_count(), |next, tally| {
		let classes = 2 + next(4);
		let table = Table::new(next, classes, 5);
		let depth = Depth {
			most: next(6) as usize,
			required: next(3) == 0,
		};
		let most = 1 + next(6) as usize;
		let mut count = |what: &str| tally.count(what);
		let run = AssertUnwindSafe(|| {
			let [all, expected] = [false, true].map(|keyed| checked(&table, depth, usize::MAX, keyed));
			count(match &expected {
				Ended::Pass(_) => "pass",
				Ended::Broken(rule, _) => rule,
				Ended::Exceeded(..) => "depth",
			});
			match (&all, &expected) {
				(Ended::Pass([all, ..]), Ended::Pass([keys, ..])) if all > keys => count("merged"),
				_ => {}
			}
			for (way, (keyed, result)) in ways!(search(&table, depth)).into_iter().enumerate() {
				assert_eq!(&ended(result), if keyed { &expected } else { &all }, "way {way}");
			}

			// Which rule a history left out breaks is not checked, so count ones that break none.
			let lawful = table.lawful();
			let [all, expected] = [false, true].map(|keyed| match firsts(&lawful, depth, keyed).get(most) {
				Some((_, path)) => Ended::Exceeded(Bound::Histories(most), path.len()),
				None => checked(&lawful, depth, most, keyed),
			});
			if matches!(expected, Ended::Exceeded(Bound::Histories(_), _)) {
				count("histories");
			}
			for (way, (keyed, result)) in ways!(search(&lawful, depth).max_histories(most))
				.into_iter()
				.enumerate()
			{
				if let Err(Error::Exceeded(exceeded)) = &result
					&& exceeded.bound == Bound::Histories(most)
				{
					assert_eq!(exceeded.stats.distinct, most);
				}
				let expected = if keyed { &expected } else { &all };
				assert_eq!(&ended(result), expected, "at most {most}, way {way}");
			}

			// A goal ignores every rule.
			let goal = |table: &&Table, state: &Live| table.class(state.class).goal;
			for quiet in [false, true] {
				let expected = found(&table, depth, most, quiet);
				count(match &expected {
					Ok(Some(_)) => "found",
					Ok(None) => "missed",
					Err(_) => "bounded",
				});
				macro_rules! find {
					($search:expr) => {
						if quiet {
							$search.find_quiet(goal)
						} else {
							$search.find(goal)
						}
					};
				}
				let one = || search(&table, depth).max_histories(most);
				for (way, result) in [
					find!(one().key(class).assume_sound()),
					find!(one().key(class).audit_merges()),
					find!(one().threads(2).key(class).assume_sound()),
				]
				.into_iter()
				.enumerate()
				{
					let result = result.map_err(|past| exceeded(&past));
					assert_eq!(result, expected, "quiet {quiet}, at most {most}, way {way}");
				}
			}

			// A key that merges two classes offered different events is caught.
			let offers = |class: u8| table.class(class).does.map(|does| does != Does::Nothing);
			let extended: Vec<_> = firsts(&lawful, depth, true)
				.iter()
				.filter(|(_, path)| path.len() < depth.most)
				.map(|(class, _)| *class)
				.collect();
			let pair = extended
				.iter()
				.find_map(|&b| Some((*extended.iter().find(|&&a| offers(a) != offers(b))?, b)));
			if let Some((a, b)) = pair {
				count("unsound");
				let merges = |state: &Live| if state.class == b { a } else { state.class };
				let caught = panics(|| drop(search(&lawful, depth).key(merges).audit().check()));
				assert!(caught.is_some(), "an audit passed a key that merges {a} and {b}");
			}
		});
		if let Err(panic) = catch_unwind(run) {
			eprintln!("{depth:?} at most {most} of {table:?}");
			resume_unwind(panic);
		}
	});
	tally.covers(
		20,
		&[
			"pass",
			"step",
			"invariant",
			"quiet",
			"depth",
			"merged",
			"histories",
			"found",
			"missed",
			"bounded",
			"unsound",
		],
	);
}

/// Keys projected and matched while several threads extend a level, against the same walk.
#[test]
#[ignore = "run the configurable batch with just fuzz-smoke"]
fn history_key_threads_fuzz_smoke() {
	let tally = fuzz(seed_count(), |next, tally| {
		let table = Table::wide(next);
		let depth = Depth {
			most: 3 + next(3) as usize,
			required: next(3) == 0,
		};
		let most = 1 + next(40) as usize;
		let mut count = |what: &str| tally.count(what);
		let run = AssertUnwindSafe(|| {
			let crew = Crew::new(&table, depth);
			let mut met = false;
			macro_rules! ended {
				($search:expr) => {{
					let ended = ended($search.check());
					met |= crew.met();
					ended
				}};
			}
			let [all, keys] = [false, true].map(|keyed| checked(&table, depth, usize::MAX, keyed));
			count(match &keys {
				Ended::Pass(_) => "pass",
				Ended::Broken(rule, _) => rule,
				Ended::Exceeded(..) => "depth",
			});
			let threads = |threads| search(crew.muster(), depth).threads(threads);
			assert_eq!(ended!(threads(2).key(class).assume_sound()), keys, "keyed");
			assert_eq!(ended!(threads(3).key(class).audit_merges()), keys, "merges audited");
			assert_eq!(ended!(threads(2).key(class).audit()), all, "audited");

			let expected = found(&table, depth, most, false);
			count(match &expected {
				Ok(Some(_)) => "found",
				Ok(None) => "missed",
				Err(_) => "bounded",
			});
			let goal = |crew: &&Crew<'_>, state: &Live| crew.table.class(state.class).goal;
			let result = threads(2).max_histories(most).key(class).assume_sound().find(goal);
			met |= crew.met();
			assert_eq!(result.map_err(|past| exceeded(&past)), expected, "at most {most}");

			// Which rule a history left out breaks is not checked, so count ones that break none.
			let lawful = table.lawful();
			let expected = match firsts(&lawful, depth, true).get(most) {
				Some((_, path)) => Ended::Exceeded(Bound::Histories(most), path.len()),
				None => checked(&lawful, depth, most, true),
			};
			if matches!(expected, Ended::Exceeded(Bound::Histories(_), _)) {
				count("histories");
			}
			let crew = Crew::new(&lawful, depth);
			let keyed = search(crew.muster(), depth).max_histories(most).threads(2).key(class);
			assert_eq!(ended(keyed.assume_sound().check()), expected, "at most {most}");
			if met || crew.met() {
				count("shared");
			}
		});
		if let Err(panic) = catch_unwind(run) {
			eprintln!("{depth:?} at most {most} of {table:?}");
			resume_unwind(panic);
		}
	});
	tally.covers(
		20,
		&[
			"pass",
			"step",
			"invariant",
			"quiet",
			"depth",
			"found",
			"missed",
			"bounded",
			"histories",
			"shared",
		],
	);
}
