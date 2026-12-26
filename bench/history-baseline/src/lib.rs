//! The workloads: MoQ's history models, as written and keeping `step`'s verdict, searched by klaw's
//! graph checker, and as history models searched by its history checker.

use std::borrow::Cow;
use std::fmt;
use std::hash::Hash;
use std::sync::atomic::{AtomicU64, Ordering};

use klaw::{History, Stats};
use moq_net::{
	gaps_model as gaps,
	legacy::{Explore, Legacy},
	spans_model as spans,
};

/// A history model: a state is the calls it accepted, replayed through MoQ's real producers.
pub trait Model: Explore<Event: Copy + Eq + Hash + Send + Sync> + fmt::Debug + Send + Sync {
	/// The accepted calls.
	fn history(&self) -> &[Self::Event];

	/// The module's step attempts, accepted steps, and replays so far.
	fn counters() -> Counters;
}

/// A history model: the root model, whose calls klaw's history search replays through MoQ's real
/// producers.
pub trait Replayed: History<Event: Copy + Eq + Hash + fmt::Debug> + fmt::Debug {
	/// The module's step attempts, accepted steps, and replays so far.
	fn counters() -> Counters;
}

/// Running totals one model module keeps.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Counters {
	/// `step` calls.
	pub attempts: u64,
	/// `step` calls accepted.
	pub accepted: u64,
	/// Histories replayed through the real producers.
	pub replays: u64,
}

impl std::ops::Sub for Counters {
	type Output = Self;

	fn sub(self, before: Self) -> Self {
		Self {
			attempts: self.attempts - before.attempts,
			accepted: self.accepted - before.accepted,
			replays: self.replays - before.replays,
		}
	}
}

fn read(attempts: &AtomicU64, accepted: &AtomicU64, replays: &AtomicU64) -> Counters {
	Counters {
		attempts: attempts.load(Ordering::Relaxed),
		accepted: accepted.load(Ordering::Relaxed),
		replays: replays.load(Ordering::Relaxed),
	}
}

macro_rules! model {
	($module:ident, $model:ty) => {
		impl Model for $model {
			fn history(&self) -> &[Self::Event] {
				<$model>::history(self)
			}

			fn counters() -> Counters {
				read(&$module::ATTEMPTS, &$module::ACCEPTED, &$module::REPLAYS)
			}
		}
	};
}

model!(spans, spans::Spans);
model!(spans, spans::Retained);
model!(gaps, gaps::Gaps);
model!(gaps, gaps::Retained);

impl Replayed for spans::Replayed {
	fn counters() -> Counters {
		spans::Spans::counters()
	}
}

impl Replayed for gaps::Replayed {
	fn counters() -> Counters {
		gaps::Gaps::counters()
	}
}

/// A model's root, at the depth and options its MoQ test checks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tree {
	/// Every span history of four calls, without the span rules today's producers break.
	Spans,
	/// Every span history of three calls, with the span rules.
	Overlap,
	/// Every gap history of three deliveries over two keys.
	Gaps,
}

impl Tree {
	pub const ALL: [Tree; 3] = [Tree::Spans, Tree::Overlap, Tree::Gaps];

	pub fn name(self) -> &'static str {
		match self {
			Tree::Spans => "spans",
			Tree::Overlap => "overlap",
			Tree::Gaps => "gaps",
		}
	}

	/// The most calls a history holds.
	pub fn depth(self) -> usize {
		match self {
			Tree::Spans => 4,
			Tree::Overlap | Tree::Gaps => 3,
		}
	}

	/// Call `visit` with the root of this tree in graph `variant`, built in the call so a
	/// retained root's replay counts.
	pub fn visit<V: Visit>(self, variant: Variant, visit: V) -> V::Output {
		let spans = |rules| spans::Spans::new(self.depth(), rules);
		let gaps = || gaps::Gaps::new(2, self.depth());
		match (self, variant) {
			(Tree::Spans, Variant::Original) => visit.visit(spans(false)),
			(Tree::Spans, Variant::Retained) => visit.visit(spans::Retained::new(spans(false))),
			(Tree::Overlap, Variant::Original) => visit.visit(spans(true)),
			(Tree::Overlap, Variant::Retained) => visit.visit(spans::Retained::new(spans(true))),
			(Tree::Gaps, Variant::Original) => visit.visit(gaps()),
			(Tree::Gaps, Variant::Retained) => visit.visit(gaps::Retained::new(gaps())),
			(_, Variant::History) => panic!("a history model is searched by `Tree::history`"),
		}
	}

	/// Call `visit` with the root of this tree as a history model, and its depth.
	pub fn history<V: VisitHistory>(self, visit: V) -> V::Output {
		let spans = |rules| spans::Replayed::new(spans::Spans::new(self.depth(), rules));
		match self {
			Tree::Spans => visit.visit(spans(false), self.depth()),
			Tree::Overlap => visit.visit(spans(true), self.depth()),
			Tree::Gaps => visit.visit(gaps::Replayed::new(gaps::Gaps::new(2, self.depth())), self.depth()),
		}
	}
}

/// Something to do with a tree's root, whichever model type it is.
pub trait Visit {
	type Output;

	fn visit<M: Model>(self, root: M) -> Self::Output;
}

/// Something to do with a tree's root as a history model, whichever model type it is.
pub trait VisitHistory {
	type Output;

	fn visit<H: Replayed>(self, root: H, depth: usize) -> Self::Output;
}

/// How a history is searched and checks its rules.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Variant {
	/// As MoQ wrote it: `step` replays to accept a call and `invariant` replays again.
	Original,
	/// `step`'s one replay also decides the rules, kept beside the history.
	Retained,
	/// klaw's history search: one replay a call both accepts it and decides the rules, and
	/// histories are kept as a tree rather than matched.
	History,
}

impl Variant {
	pub const ALL: [Variant; 3] = [Variant::Original, Variant::Retained, Variant::History];
	/// The variants klaw's graph checker searches.
	pub const GRAPH: [Variant; 2] = [Variant::Original, Variant::Retained];

	fn name(self) -> &'static str {
		match self {
			Variant::Original => "original",
			Variant::Retained => "retained",
			Variant::History => "history",
		}
	}
}

/// A search over a tree.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Search {
	/// `check`, to a pass or the first broken rule.
	Check,
	/// `find` a shortest history breaking this rule.
	Find(&'static str),
}

/// One search, as each process times it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Case {
	pub tree: Tree,
	pub search: Search,
	pub variant: Variant,
	/// Match states by their full value rather than a 128-bit fingerprint; a history search
	/// matches nothing, so runs only without.
	pub exact: bool,
}

/// The searches: each passing tree checked, then each overlap witness found, then the first
/// overlap a check stops at and searches again for.
pub const SEARCHES: [(Tree, Search); 5] = [
	(Tree::Spans, Search::Check),
	(Tree::Gaps, Search::Check),
	(Tree::Overlap, Search::Find("StartOutsideSpans")),
	(Tree::Overlap, Search::Find("FramesBeforeSuccessor")),
	(Tree::Overlap, Search::Check),
];

/// Every search in every variant, each graph search with both kinds of matching.
pub fn cases() -> Vec<Case> {
	let mut cases = Vec::new();
	for (tree, search) in SEARCHES {
		for variant in Variant::ALL {
			let matchings: &[bool] = match variant {
				Variant::History => &[false],
				Variant::Original | Variant::Retained => &[false, true],
			};
			for &exact in matchings {
				cases.push(Case {
					tree,
					search,
					variant,
					exact,
				});
			}
		}
	}
	cases
}

impl fmt::Display for Case {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		let search = match self.search {
			Search::Check => "check".to_string(),
			Search::Find(rule) => format!("find-{rule}"),
		};
		write!(f, "{}-{search}-{}", self.tree.name(), self.variant.name())?;
		match (self.variant, self.exact) {
			(Variant::History, _) => Ok(()),
			(_, true) => write!(f, "-exact"),
			(_, false) => write!(f, "-128"),
		}
	}
}

/// What a search returned.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Verdict {
	Pass(Stats),
	/// A shortest history `find` reached, its calls formatted.
	Found(Vec<String>),
	/// A rule `check` found broken, and the calls reaching it.
	Broken(Cow<'static, str>, Vec<String>),
}

/// A search's verdict and the work its model did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Outcome {
	pub verdict: Verdict,
	pub counters: Counters,
}

/// Search from `root`, as a case does.
pub fn search<M: Model>(root: M, search: Search, exact: bool) -> Verdict {
	let checker = if exact {
		klaw::checker(Legacy(root))
	} else {
		klaw::checker(Legacy(root)).fingerprint()
	};
	let calls = |events: &[M::Event]| events.iter().map(|event| format!("{event:?}")).collect();
	match search {
		Search::Check => match checker.check() {
			Ok(report) => Verdict::Pass(report.stats),
			Err(klaw::Error::Violation(violation)) if !violation.is_lasso() => {
				let events = calls(&violation.trace().events);
				Verdict::Broken(violation.rule, events)
			}
			Err(err) => panic!("unexpected verdict: {err:?}"),
		},
		Search::Find(rule) => match checker.find(|Legacy(state)| state.invariant() == Err(rule)) {
			Ok(Some(trace)) => Verdict::Found(calls(&trace.events)),
			Ok(None) => panic!("no history breaks {rule}"),
			Err(err) => panic!("unexpected bound: {err:?}"),
		},
	}
}

/// Search every history of `root` up to `depth` calls with klaw's history search, as a case does.
pub fn search_history<H: Replayed>(root: H, depth: usize, search: Search) -> Verdict {
	let calls = |events: &[H::Event]| events.iter().map(|event| format!("{event:?}")).collect();
	let histories = klaw::history(root).up_to(depth);
	match search {
		Search::Check => match histories.check() {
			Ok(report) => Verdict::Pass(report.stats),
			Err(klaw::Error::Violation(violation)) => {
				let events = calls(violation.trace());
				Verdict::Broken(violation.rule, events)
			}
			Err(error) => panic!("{error}"),
		},
		Search::Find(rule) => match histories.find(|model, observation| model.invariant(observation) == Err(rule)) {
			Ok(Some(events)) => Verdict::Found(calls(&events)),
			Ok(None) => panic!("no history breaks {rule}"),
			Err(exceeded) => panic!("unexpected bound: {exceeded}"),
		},
	}
}

/// Run `case`, counting what its model did.
pub fn run(case: Case) -> Outcome {
	struct Run(Search, bool);

	impl Visit for Run {
		type Output = Verdict;

		fn visit<M: Model>(self, root: M) -> Verdict {
			search(root, self.0, self.1)
		}
	}

	impl VisitHistory for Run {
		type Output = Verdict;

		fn visit<H: Replayed>(self, root: H, depth: usize) -> Verdict {
			search_history(root, depth, self.0)
		}
	}

	// Counted around building the root too, since a retained root replays its history.
	let counters = || match case.tree {
		Tree::Gaps => gaps::Gaps::counters(),
		Tree::Spans | Tree::Overlap => spans::Spans::counters(),
	};
	let before = counters();
	let run = Run(case.search, case.exact);
	let verdict = match case.variant {
		Variant::History => case.tree.history(run),
		Variant::Original | Variant::Retained => case.tree.visit(case.variant, run),
	};
	Outcome {
		verdict,
		counters: counters() - before,
	}
}

/// Every history a check from `root` replays, in the order it replays them: the root, then
/// each candidate `step` replays to accept or refuse a call, found by enumerating the tree
/// breadth first with no checker involved.
pub fn replayed<M: Model>(root: M) -> Vec<Vec<M::Event>> {
	let mut replayed = vec![root.history().to_vec()];
	let mut queue = std::collections::VecDeque::from([root]);
	let mut events = Vec::new();
	while let Some(state) = queue.pop_front() {
		events.clear();
		state.events(&mut events);
		for &event in &events {
			let before = M::counters();
			let mut next = state.clone();
			let accepted = next.step(event, &mut Vec::new()).is_ok();
			if M::counters().replays > before.replays {
				replayed.push([state.history(), &[event]].concat());
			}
			if accepted {
				queue.push_back(next);
			}
		}
	}
	replayed
}

/// The histories a check of the span tree replays, for timing those replays alone.
pub fn spans_replayed() -> Vec<Vec<spans::Op>> {
	replayed(spans::Spans::new(4, false))
}

/// The histories a check of the gap tree replays.
pub fn gaps_replayed() -> Vec<Vec<gaps::Op>> {
	replayed(gaps::Gaps::new(2, 3))
}
