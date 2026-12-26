//! Check every search against a brute-force enumeration of the same tree, outside any timing,
//! and write what they agree on as listings: the expected results for another checker.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::{self, Write as _};
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use klaw::{Disabled, History, ReplayCx};
use klaw_history_baseline::{
	Case, Counters, Model, Replayed, SEARCHES, Search, Tree, Variant, Verdict, Visit, VisitHistory, cases,
	gaps_replayed, run, search, search_history, spans_replayed,
};
use moq_net::legacy::{Explore, Machine};

/// What one enumeration of a tree saw, keyed by each history's formatted calls.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Log {
	/// Each accepted history and what its rules said.
	histories: BTreeMap<String, Checked>,
	/// Each history and the call it refused.
	disabled: BTreeSet<(String, String)>,
	/// Histories `invariant` was asked about more than once, or a history search replayed more
	/// than once.
	rechecked: BTreeSet<String>,
	/// The model's counters each time a search checked the root, as each search starts.
	roots: Vec<Counters>,
	/// The model's counters once a history first broke a rule.
	broken: Option<Counters>,
	/// `invariant` calls a history search made.
	invariants: usize,
	/// Histories a history search extended by an accepted call.
	extended: BTreeSet<String>,
}

/// What the rules said of one history.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Checked {
	/// How many calls it holds.
	calls: usize,
	/// What `invariant` said.
	invariant: String,
	/// What `quiet` said, where no call is enabled.
	quiet: Option<String>,
}

impl Checked {
	/// The rules it breaks: `invariant`'s, and `quiet`'s where a check asks.
	fn broken(&self, quiet: bool) -> impl Iterator<Item = &str> {
		let quiet = self.quiet.as_deref().filter(|_| quiet);
		[Some(self.invariant.as_str()), quiet]
			.into_iter()
			.flatten()
			.filter(|rule| *rule != "ok")
	}
}

impl Log {
	/// The difference from `want`, or `None` if they agree.
	fn diff(&self, want: &Log) -> Option<String> {
		let mut out = String::new();
		let missing: Vec<_> = want
			.histories
			.keys()
			.filter(|h| !self.histories.contains_key(*h))
			.collect();
		let extra: Vec<_> = self
			.histories
			.keys()
			.filter(|h| !want.histories.contains_key(*h))
			.collect();
		let changed: Vec<_> = (self.histories.iter())
			.filter(|(h, v)| want.histories.get(*h).is_some_and(|w| w != *v))
			.collect();
		let unrefused: Vec<_> = want.disabled.difference(&self.disabled).collect();
		let refused: Vec<_> = self.disabled.difference(&want.disabled).collect();
		let rechecked: Vec<_> = self.rechecked.iter().collect();
		for (what, empty, list) in [
			("missing histories", missing.is_empty(), format!("{missing:?}")),
			("extra histories", extra.is_empty(), format!("{extra:?}")),
			("changed verdicts", changed.is_empty(), format!("{changed:?}")),
			("refusals not seen", unrefused.is_empty(), format!("{unrefused:?}")),
			("refusals not expected", refused.is_empty(), format!("{refused:?}")),
			(
				"histories checked twice",
				rechecked.is_empty(),
				format!("{rechecked:?}"),
			),
		] {
			if !empty {
				writeln!(out, "{what}: {list}").unwrap();
			}
		}
		(!out.is_empty()).then_some(out)
	}

	/// The listings another checker's run must reproduce.
	fn write(&self, dir: &Path, tree: Tree) {
		let mut histories = String::new();
		for (history, checked) in &self.histories {
			let quiet = checked.quiet.as_deref().unwrap_or("-");
			writeln!(histories, "{history}\t{}\t{quiet}", checked.invariant).unwrap();
		}
		std::fs::write(dir.join(format!("{}.histories.txt", tree.name())), histories).unwrap();
		let mut disabled = String::new();
		for (history, call) in &self.disabled {
			writeln!(disabled, "{history}\t{call}").unwrap();
		}
		std::fs::write(dir.join(format!("{}.disabled.txt", tree.name())), disabled).unwrap();
	}

	/// The length of the shortest history breaking each rule, counting `quiet`'s rules too
	/// where `quiet`, as `check` does and `find` does not.
	fn shortest(&self, quiet: bool) -> BTreeMap<&str, usize> {
		let mut shortest = BTreeMap::new();
		for checked in self.histories.values() {
			for rule in checked.broken(quiet) {
				let n = shortest.entry(rule).or_insert(checked.calls);
				*n = (*n).min(checked.calls);
			}
		}
		shortest
	}
}

fn verdict(result: Result<(), &'static str>) -> String {
	match result {
		Ok(()) => "ok".to_string(),
		Err(rule) => rule.to_string(),
	}
}

fn format<E: fmt::Debug>(history: &[E]) -> String {
	format!("{history:?}")
}

/// Every history reachable from `root`, by depth-first enumeration of the model's own calls
/// with no checker involved.
fn enumerate<M: Model>(root: M) -> Log {
	let mut log = Log::default();
	let mut stack = vec![root];
	let mut events = Vec::new();
	while let Some(state) = stack.pop() {
		let history = format(state.history());
		events.clear();
		state.events(&mut events);
		let mut quiet = true;
		for &event in &events {
			let mut next = state.clone();
			match next.step(event, &mut Vec::new()) {
				Ok(()) => {
					quiet = false;
					stack.push(next);
				}
				Err(Disabled) => {
					log.disabled.insert((history.clone(), format!("{event:?}")));
				}
			}
		}
		let checked = Checked {
			calls: state.history().len(),
			invariant: verdict(state.invariant()),
			quiet: quiet.then(|| verdict(state.quiet())),
		};
		let old = log.histories.insert(history.clone(), checked);
		assert!(old.is_none(), "{history} reached twice");
	}
	log
}

/// A local change to a model's calls, to show the comparison catches lost coverage.
#[derive(Debug)]
struct Mutation<E> {
	/// Where an enabled call is no longer offered, and that call.
	cut: (Vec<E>, E),
	/// Where a call no root offers is offered as well, and that call.
	add: Option<(Vec<E>, E)>,
}

/// `model`, recording what a checker asks of it.
#[derive(Clone, Debug)]
struct Recorded<M: Model> {
	model: M,
	log: Arc<Mutex<Log>>,
	mutation: Option<Arc<Mutation<M::Event>>>,
}

impl<M: Model> PartialEq for Recorded<M> {
	fn eq(&self, other: &Self) -> bool {
		self.model == other.model
	}
}

impl<M: Model> Eq for Recorded<M> {}

impl<M: Model> Hash for Recorded<M> {
	fn hash<H: Hasher>(&self, state: &mut H) {
		self.model.hash(state);
	}
}

impl<M: Model> Machine for Recorded<M> {
	type Event = M::Event;
	type Output = M::Output;

	fn step(&mut self, event: M::Event, out: &mut Vec<M::Output>) -> Result<(), Disabled> {
		let history = format(self.model.history());
		let result = self.model.step(event, out);
		if result.is_err() {
			self.log
				.lock()
				.unwrap()
				.disabled
				.insert((history, format!("{event:?}")));
		}
		result
	}

	fn invariant(&self) -> Result<(), &'static str> {
		if self.model.history().is_empty() {
			self.log.lock().unwrap().roots.push(M::counters());
		}
		let result = self.model.invariant();
		let history = format(self.model.history());
		let checked = Checked {
			calls: self.model.history().len(),
			invariant: verdict(result),
			quiet: None,
		};
		let mut log = self.log.lock().unwrap();
		if log.histories.insert(history.clone(), checked).is_some() {
			log.rechecked.insert(history);
		}
		if result.is_err() && log.broken.is_none() {
			log.broken = Some(M::counters());
		}
		result
	}
}

impl<M: Model> Explore for Recorded<M> {
	fn events(&self, out: &mut Vec<M::Event>) {
		self.model.events(out);
		let Some(mutation) = &self.mutation else {
			return;
		};
		let history = self.model.history();
		if history == mutation.cut.0 {
			out.retain(|event| *event != mutation.cut.1);
		}
		if let Some((at, event)) = &mutation.add
			&& history == at
		{
			out.push(*event);
		}
	}

	fn quiet(&self) -> Result<(), &'static str> {
		let result = self.model.quiet();
		let history = format(self.model.history());
		let mut log = self.log.lock().unwrap();
		log.histories
			.get_mut(&history)
			.expect("checked before it is expanded")
			.quiet = Some(verdict(result));
		result
	}
}

impl<M: Model> Model for Recorded<M> {
	fn history(&self) -> &[M::Event] {
		self.model.history()
	}

	fn counters() -> Counters {
		M::counters()
	}
}

/// Check `root` with klaw, recording it, and return what it saw beside the stats.
fn recorded<M: Model>(root: M, exact: bool, mutation: Option<Mutation<M::Event>>) -> (Verdict, Log) {
	let log = Arc::new(Mutex::new(Log::default()));
	let root = Recorded {
		model: root,
		log: log.clone(),
		mutation: mutation.map(Arc::new),
	};
	let verdict = search(root, Search::Check, exact);
	let log = log.lock().unwrap().clone();
	(verdict, log)
}

/// A history `model`, recording what klaw's history search asks of it. It checks each accepted
/// history's rules as it replays, outside the search, so the log holds them even where the
/// search stops before asking.
#[derive(Debug)]
struct RecordedHistory<H: Replayed> {
	model: H,
	log: Arc<Mutex<Log>>,
}

impl<H: Replayed> History for RecordedHistory<H> {
	type Event = H::Event;
	type Observation = H::Observation;

	fn events(&self, history: &[H::Event], observation: &H::Observation, out: &mut Vec<H::Event>) {
		self.model.events(history, observation, out);
	}

	fn replay(&self, history: &[H::Event], cx: &mut ReplayCx) -> Result<H::Observation, Disabled> {
		let result = self.model.replay(history, cx);
		let mut log = self.log.lock().unwrap();
		match &result {
			Ok(observation) => {
				let invariant = self.model.invariant(observation);
				let checked = Checked {
					calls: history.len(),
					invariant: verdict(invariant),
					quiet: None,
				};
				let key = format(history);
				if log.histories.insert(key.clone(), checked).is_some() {
					log.rechecked.insert(key);
				}
				if invariant.is_err() && log.broken.is_none() {
					log.broken = Some(H::counters());
				}
				if let Some((_, before)) = history.split_last() {
					log.extended.insert(format(before));
				}
			}
			Err(Disabled) => {
				let (last, before) = history.split_last().expect("the empty history replays");
				if !log.disabled.insert((format(before), format!("{last:?}"))) {
					log.rechecked.insert(format(history));
				}
			}
		}
		result
	}

	fn invariant(&self, observation: &H::Observation) -> Result<(), &'static str> {
		self.log.lock().unwrap().invariants += 1;
		self.model.invariant(observation)
	}
}

impl<H: Replayed> Replayed for RecordedHistory<H> {
	fn counters() -> Counters {
		H::counters()
	}
}

/// Search `root` with klaw's history search, recording it, and return what it saw beside the
/// verdict.
fn recorded_history<H: Replayed>(root: H, depth: usize, search: Search) -> (Verdict, Log) {
	let log = Arc::new(Mutex::new(Log::default()));
	let root = RecordedHistory {
		model: root,
		log: log.clone(),
	};
	let verdict = search_history(root, depth, search);
	let log = log.lock().unwrap().clone();
	(verdict, log)
}

/// A passing history check of a tree, recorded and compared with `want`.
struct CompareHistory<'a> {
	want: &'a Log,
}

impl VisitHistory for CompareHistory<'_> {
	type Output = ();

	fn visit<H: Replayed>(self, root: H, depth: usize) {
		let (verdict, mut log) = recorded_history(root, depth, Search::Check);
		let Verdict::Pass(stats) = verdict else {
			panic!("expected a pass, got {verdict:?}");
		};
		assert_eq!(stats.distinct, self.want.histories.len(), "{stats:?}");
		assert_eq!(
			log.invariants,
			self.want.histories.len(),
			"each history's rules checked once"
		);
		// A complete search offered every call, so a history no accepted call extends is quiet:
		// accepted at the depth, a deadlock short of it.
		for (history, checked) in &mut log.histories {
			if !log.extended.contains(history) {
				checked.quiet = Some(if checked.calls == depth { "ok" } else { "Deadlock" }.to_string());
			}
		}
		if let Some(diff) = log.diff(self.want) {
			panic!("klaw's history check differs from the enumeration:\n{diff}");
		}
	}
}

/// The brute-force enumeration of a tree in the variant MoQ wrote.
struct Enumerate;

impl Visit for Enumerate {
	type Output = Log;

	fn visit<M: Model>(self, root: M) -> Log {
		enumerate(root)
	}
}

/// A passing check of a tree, recorded and compared with `want`.
struct Compare<'a> {
	want: &'a Log,
	exact: bool,
}

impl Visit for Compare<'_> {
	type Output = ();

	fn visit<M: Model>(self, root: M) {
		let (verdict, log) = recorded(root, self.exact, None);
		let Verdict::Pass(stats) = verdict else {
			panic!("expected a pass, got {verdict:?}");
		};
		assert_eq!(stats.distinct, self.want.histories.len(), "{stats:?}");
		assert_eq!(
			stats.generated,
			self.want.histories.len() - 1,
			"a tree has one way into each history"
		);
		if let Some(diff) = log.diff(self.want) {
			panic!("klaw's check differs from the enumeration:\n{diff}");
		}
	}
}

/// Replay formatted calls from a fresh root, and return what the rules say where they lead.
struct Replay<'a>(&'a [String]);

impl Visit for Replay<'_> {
	type Output = Checked;

	fn visit<M: Model>(self, root: M) -> Checked {
		let mut state = root;
		let mut events = Vec::new();
		for call in self.0 {
			events.clear();
			state.events(&mut events);
			let event = *events
				.iter()
				.find(|event| format!("{event:?}") == *call)
				.expect("offered");
			state.step(event, &mut Vec::new()).expect("accepted");
		}
		events.clear();
		state.events(&mut events);
		let quiet = events
			.iter()
			.all(|&event| state.clone().step(event, &mut Vec::new()).is_err());
		Checked {
			calls: self.0.len(),
			invariant: verdict(state.invariant()),
			quiet: quiet.then(|| verdict(state.quiet())),
		}
	}
}

/// Split a check that stops into its first search, before and after a history first broke a
/// rule, the second search that recovers the trace, and the trace's replay.
struct Phases;

impl Visit for Phases {
	type Output = String;

	fn visit<M: Model>(self, root: M) -> String {
		let (verdict, log) = recorded(root, false, None);
		let end = M::counters();
		let Verdict::Broken(_, calls) = verdict else {
			panic!("{verdict:?}");
		};
		let (&[first, second], Some(broken)) = (&log.roots[..], log.broken) else {
			panic!("expected two searches and a broken rule, saw {:?}", log.roots);
		};
		let row = |phase: &str, c: Counters| format!("{phase}\t{}\t{}\t{}\n", c.attempts, c.accepted, c.replays);
		// The replay steps each of the trace's calls once, offering no other.
		let calls = calls.len() as u64;
		let trace = Counters {
			attempts: calls,
			accepted: calls,
			replays: calls,
		};
		[
			row("first, to the broken rule", broken - first),
			row("first, after it", second - broken),
			row("second", end - second - trace),
			row("trace", trace),
		]
		.concat()
	}
}

/// Split a history check that stops into its search before and after a history first broke a
/// rule. It returns the calls it replayed, so it neither searches again nor replays a trace.
struct HistoryPhases;

impl VisitHistory for HistoryPhases {
	type Output = String;

	fn visit<H: Replayed>(self, root: H, depth: usize) -> String {
		let start = H::counters();
		let (verdict, log) = recorded_history(root, depth, Search::Check);
		let end = H::counters();
		let (Verdict::Broken(..), Some(broken)) = (&verdict, log.broken) else {
			panic!("expected a broken rule, got {verdict:?}");
		};
		let row = |phase: &str, c: Counters| format!("{phase}\t{}\t{}\t{}\n", c.attempts, c.accepted, c.replays);
		[
			row("search, to the broken rule", broken - start),
			row("search, after it", end - broken),
		]
		.concat()
	}
}

/// Lose coverage on purpose and show the comparison notices.
fn mutated(want: &Log) {
	use moq_net::spans_model::{Op, Retained, Spans};

	let history = vec![Op::Append(1), Op::Append(2), Op::Append(3)];
	let cut = (history.clone(), Op::Frame(2, 3));
	assert!(
		want.histories.contains_key(&format(&[&history[..], &[cut.1]].concat())),
		"cut call is enabled"
	);
	let root = || Retained::new(Spans::new(4, false));
	// Removing one enabled call at a depth-three history loses one history.
	let (verdict, log) = recorded(
		root(),
		false,
		Some(Mutation {
			cut: cut.clone(),
			add: None,
		}),
	);
	let Verdict::Pass(stats) = verdict else {
		panic!("{verdict:?}");
	};
	assert_eq!(stats.distinct, want.histories.len() - 1);
	let diff = log.diff(want).expect("a removed call is caught");
	println!("Removed {:?} after {history:?}:\n{diff}", cut.1);

	// Offering a call no history offers elsewhere keeps every count, and only the sets differ.
	let add = (vec![Op::Append(1), Op::Append(2), Op::Finish(0, 3)], Op::Append(4));
	let (verdict, log) = recorded(
		root(),
		false,
		Some(Mutation {
			cut,
			add: Some(add.clone()),
		}),
	);
	let Verdict::Pass(swapped) = verdict else {
		panic!("{verdict:?}");
	};
	assert_eq!(
		(swapped.distinct, swapped.generated),
		(want.histories.len(), want.histories.len() - 1)
	);
	assert_eq!(log.disabled.len(), want.disabled.len(), "the same number of refusals");
	let diff = log.diff(want).expect("a substituted call is caught");
	println!("Substituted {:?} after {:?}, with equal counts:\n{diff}", add.1, add.0);
}

fn main() {
	let dir = PathBuf::from(std::env::args_os().nth(1).expect("expected: <results dir>"));
	std::fs::create_dir_all(&dir).unwrap();
	let mut witnesses = String::new();
	let mut logs = BTreeMap::new();
	for tree in Tree::ALL {
		let want = tree.visit(Variant::Original, Enumerate);
		want.write(&dir, tree);
		// Retaining the verdict must change nothing the rules or calls decide.
		assert!(
			tree.visit(Variant::Retained, Enumerate) == want,
			"{}: retained enumeration differs",
			tree.name()
		);
		logs.insert(tree.name(), want);
	}

	for (tree, search) in SEARCHES {
		let want = &logs[tree.name()];
		let mut found: Option<Verdict> = None;
		for case in cases()
			.into_iter()
			.filter(|case| case.tree == tree && case.search == search)
		{
			let Case { variant, exact, .. } = case;
			if search == Search::Check && tree != Tree::Overlap {
				match variant {
					Variant::History => tree.history(CompareHistory { want }),
					Variant::Original | Variant::Retained => tree.visit(variant, Compare { want, exact }),
				}
				println!("{case}: matches the enumeration");
				continue;
			}
			let verdict = run(case).verdict;
			let (rule, calls) = match (&verdict, search) {
				(Verdict::Found(calls), Search::Find(rule)) => (rule, calls),
				(Verdict::Broken(rule, calls), Search::Check) => (rule.as_ref(), calls),
				_ => panic!("{case}: unexpected {verdict:?}"),
			};
			// A fresh replay breaks the rule, at the shortest length the enumeration found any
			// rule `find` looks for (its own) or `check` stops at (any, quiet ones included).
			let quiet = search == Search::Check;
			let replayed = tree.visit(Variant::Original, Replay(calls));
			assert!(
				replayed.broken(quiet).any(|broken| broken == rule),
				"{case}: {replayed:?}"
			);
			let shortest = want.shortest(quiet);
			let want_len = match search {
				Search::Find(_) => shortest[rule],
				Search::Check => *shortest.values().min().unwrap(),
			};
			assert_eq!(calls.len(), want_len, "{case}: not a shortest trace");
			match &found {
				None => {
					let search = match search {
						Search::Check => "check".to_string(),
						Search::Find(rule) => format!("find {rule}"),
					};
					writeln!(witnesses, "{}\t{search}\t{rule}\t[{}]", tree.name(), calls.join(", ")).unwrap();
					found = Some(verdict.clone());
				}
				Some(first) => assert_eq!(*first, verdict, "{case}: every variant and matching agrees"),
			}
			println!("{case}: {rule} in {} calls", calls.len());
		}
	}
	std::fs::write(dir.join("witnesses.txt"), witnesses).unwrap();

	mutated(&logs["spans"]);

	let mut phases = String::from("variant\tphase\tattempts\taccepted\treplays\n");
	for variant in Variant::GRAPH {
		for line in Tree::Overlap.visit(variant, Phases).lines() {
			writeln!(phases, "{variant:?}\t{line}").unwrap();
		}
	}
	for line in Tree::Overlap.history(HistoryPhases).lines() {
		writeln!(phases, "{:?}\t{line}", Variant::History).unwrap();
	}
	print!("{phases}");
	std::fs::write(dir.join("phases.txt"), phases).unwrap();

	// What each search did, counted outside any timing: the same in every run.
	let mut counts = String::from("case\tverdict\tattempts\taccepted\treplays\n");
	for case in cases() {
		let outcome = run(case);
		let verdict = match &outcome.verdict {
			Verdict::Pass(stats) => format!("pass {} histories", stats.distinct),
			Verdict::Found(calls) => format!("found in {}", calls.len()),
			Verdict::Broken(rule, calls) => format!("{rule} in {}", calls.len()),
		};
		let c = outcome.counters;
		writeln!(
			counts,
			"{case}\t{verdict}\t{}\t{}\t{}",
			c.attempts, c.accepted, c.replays
		)
		.unwrap();
	}
	// The history search replays exactly what a retained check does: each call it offers once,
	// and the root.
	for tree in [Tree::Spans, Tree::Gaps] {
		let [retained, history] = [Variant::Retained, Variant::History].map(|variant| {
			let case = Case {
				tree,
				search: Search::Check,
				variant,
				exact: false,
			};
			run(case).counters
		});
		assert_eq!(retained, history, "{}", tree.name());
	}
	// The replay-only benchmarks replay exactly what a retained check does.
	for (tree, replayed) in [
		(Tree::Spans, spans_replayed().len()),
		(Tree::Gaps, gaps_replayed().len()),
	] {
		let case = Case {
			tree,
			search: Search::Check,
			variant: Variant::Retained,
			exact: false,
		};
		assert_eq!(replayed as u64, run(case).counters.replays, "{case}");
	}
	print!("{counts}");
	std::fs::write(dir.join("counts.txt"), counts).unwrap();
}
