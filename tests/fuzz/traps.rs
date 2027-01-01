//! A panic in each callback a search runs, at a random state of a random graph: on one thread and on
//! two, it comes back with the shortest events that lead to it.

use std::collections::VecDeque;
use std::fmt;
use std::hash::{Hash, Hasher};
use std::sync::Arc;

use klaw::{Fair, Fairness, Machine, Property, Step, Transition, checker};

use super::{Draw, fuzz, panics, seed_count};

/// A callback, each asked about one state or the steps out of it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Site {
	Events,
	Step,
	Invariant,
	Transition,
	Quiet,
	Fairness,
	State,
	Steps,
	Cover,
	CoverQuiet,
	CoverStep,
	Key,
	Hash,
}

const SITES: [Site; 13] = [
	Site::Events,
	Site::Step,
	Site::Invariant,
	Site::Transition,
	Site::Quiet,
	Site::Fairness,
	Site::State,
	Site::Steps,
	Site::Cover,
	Site::CoverQuiet,
	Site::CoverStep,
	Site::Key,
	Site::Hash,
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Search {
	Check,
	Properties,
	Live,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Key {
	Canonical,
	Quotient,
}

impl Site {
	/// Whether `search` runs it.
	fn runs(self, search: Search, key: Option<Key>) -> bool {
		match self {
			Self::Key => key.is_some(),
			// A key is hashed in place of the state.
			Self::Hash => key.is_none(),
			Self::Fairness | Self::Steps => search == Search::Live,
			Self::State => search != Search::Check,
			_ => true,
		}
	}

	/// What a search calls it.
	fn name(self, search: Search, key: Option<Key>) -> &'static str {
		match (self, search, key) {
			(Self::Events, ..) => "`events`",
			(Self::Step, ..) => "`step`",
			(Self::Invariant, ..) => "`invariant`",
			(Self::Transition, ..) => "`transition`",
			(Self::Quiet, ..) => "`quiet`",
			(Self::Fairness, ..) => "`fairness`",
			(Self::State, Search::Live, _) => "property \"eventually\"",
			(Self::State, ..) => "property \"recoverable\"",
			(Self::Steps, ..) => "property \"steps settle\"",
			(Self::Cover, ..) => "goal \"state\"",
			(Self::CoverQuiet, ..) => "goal \"quiet\"",
			(Self::CoverStep, ..) => "goal \"step\"",
			(Self::Key, Search::Check | Search::Properties, Some(Key::Canonical)) => "the canonical key",
			(Self::Key, ..) => "the quotient key",
			(Self::Hash, ..) => "`Hash` or `Eq`",
		}
	}

	/// Whether it is asked about a step, rather than a state.
	fn steps(self) -> bool {
		matches!(
			self,
			Self::Step | Self::Transition | Self::Fairness | Self::Steps | Self::CoverStep
		)
	}

	/// Whether it is asked only where nothing leads on.
	fn stops(self) -> bool {
		matches!(self, Self::Quiet | Self::CoverQuiet)
	}
}

#[derive(Debug)]
struct Net {
	edges: Vec<(u8, u8)>,
	site: Site,
	/// The state whose callback panics.
	trap: u8,
}

#[derive(Clone)]
struct At {
	node: u8,
	net: Arc<Net>,
}

impl At {
	fn spring(&self, site: Site) {
		assert!(
			self.net.site != site || self.net.trap != self.node,
			"sprung at {}",
			self.node
		);
	}
}

impl fmt::Debug for At {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		write!(f, "{}", self.node)
	}
}

impl PartialEq for At {
	fn eq(&self, other: &Self) -> bool {
		self.node == other.node
	}
}

impl Eq for At {}

impl Hash for At {
	fn hash<H: Hasher>(&self, hasher: &mut H) {
		self.spring(Site::Hash);
		self.node.hash(hasher);
	}
}

impl Machine for At {
	type Event = usize;

	fn events(&self, out: &mut Vec<usize>) {
		self.spring(Site::Events);
		out.extend(0..self.net.edges.len());
	}

	fn step(&self, &event: &usize, cx: Step<'_, Self>) -> Transition {
		let (from, to) = self.net.edges[event];
		if from != self.node {
			return cx.refuse();
		}
		self.spring(Site::Step);
		cx.update(|next| next.node = to)
	}

	fn invariant(&self) -> Result<(), &'static str> {
		self.spring(Site::Invariant);
		Ok(())
	}

	fn transition(&self, _: &usize, _: &Self) -> Result<(), &'static str> {
		self.spring(Site::Transition);
		Ok(())
	}

	fn quiet(&self) -> Result<(), &'static str> {
		self.spring(Site::Quiet);
		Ok(())
	}
}

impl Fair for At {
	type Class = ();

	fn fairness(&self, _: &usize, _: &Self, out: &mut Vec<Fairness>) {
		self.spring(Site::Fairness);
		out.push(Fairness::Weak(()));
	}
}

/// How many steps lead to each node, if any do.
fn depths(edges: &[(u8, u8)], nodes: u8) -> Vec<Option<usize>> {
	let mut depths = vec![None; usize::from(nodes)];
	depths[0] = Some(0);
	let mut queue = VecDeque::from([0]);
	while let Some(node) = queue.pop_front() {
		for &(_, to) in edges.iter().filter(|(from, _)| *from == node) {
			if depths[usize::from(to)].is_none() {
				depths[usize::from(to)] = depths[usize::from(node)].map(|depth| depth + 1);
				queue.push_back(to);
			}
		}
	}
	depths
}

fn net(next: &mut Draw, site: Site) -> Option<(Net, usize)> {
	let nodes = 2 + next(6);
	// Never a step that leaves the state alone, about which no step property is asked.
	let edges: Vec<_> = (0..nodes + next(6))
		.map(|_| (next(nodes) as u8, next(nodes) as u8))
		.filter(|(from, to)| from != to)
		.collect();
	let depths = depths(&edges, nodes as u8);
	let fits = (0..nodes as u8).filter_map(|node| {
		let leads = edges.iter().any(|(from, _)| *from == node);
		let fits = !(site.steps() && !leads || site.stops() && leads);
		fits.then_some((node, depths[usize::from(node)]?))
	});
	let fits: Vec<_> = fits.collect();
	let &(trap, depth) = fits.get(next(fits.len().max(1) as u64) as usize)?;
	Some((Net { edges, site, trap }, depth))
}

/// What the search panics with, on one thread, then on two.
fn run(net: &Arc<Net>, search: Search, key: Option<Key>) -> [Option<String>; 2] {
	let asked = |site: Site| move |at: &At| at.spring(site);
	let states = [Property::recoverable("recoverable", move |at| {
		asked(Site::State)(at);
		true
	})];
	let fair = [
		Property::eventually("eventually", move |at: &At| {
			asked(Site::State)(at);
			true
		}),
		Property::steps_settle("steps settle", move |at: &At, _: &At| {
			asked(Site::Steps)(at);
			true
		}),
	];
	let by = |at: &At| {
		at.spring(Site::Key);
		at.node
	};
	// Met by nothing, or a search would stop asking.
	macro_rules! covered {
		($checker:expr) => {
			$checker
				.cover("state", |at: &At| {
					asked(Site::Cover)(at);
					false
				})
				.cover_quiet("quiet", |at| {
					asked(Site::CoverQuiet)(at);
					false
				})
				.cover_step("step", |at, _, _| {
					asked(Site::CoverStep)(at);
					false
				})
		};
	}
	// Only a quotient may match states for a fair property.
	macro_rules! search {
		($checker:expr) => {
			match (search, key) {
				(Search::Check, None) => drop(covered!($checker).check()),
				(Search::Check, Some(Key::Canonical)) => drop(covered!($checker.canonical(by).assume_sound()).check()),
				(Search::Check, Some(Key::Quotient)) => drop(covered!($checker.quotient(by).assume_sound()).check()),
				(Search::Properties, None) => drop(covered!($checker).with_properties(states.iter()).properties()),
				(Search::Properties, Some(Key::Canonical)) => {
					let keyed = covered!($checker.canonical(by).assume_sound());
					drop(keyed.with_properties(states.iter()).properties());
				}
				(Search::Properties, Some(Key::Quotient)) => {
					let keyed = covered!($checker.quotient(by).assume_sound());
					drop(keyed.with_properties(states.iter()).properties());
				}
				(Search::Live, None) => drop(covered!($checker).with_properties(fair.iter()).live()),
				(Search::Live, _) => {
					let keyed = covered!($checker.quotient(by).assume_sound());
					drop(keyed.with_properties(fair.iter()).live());
				}
			}
		};
	}
	let one = || {
		checker(At {
			node: 0,
			net: net.clone(),
		})
	};
	[panics(|| search!(one())), panics(|| search!(one().threads(2)))]
}

/// Check that `text` blames `what` for a panic at the trap, by events that lead there in `depth` steps.
fn blames(net: &Net, depth: usize, what: &str, text: &str) {
	let rest = text.strip_prefix("klaw: ").and_then(|rest| rest.strip_prefix(what));
	let rest = rest
		.and_then(|rest| rest.strip_prefix(" panicked"))
		.expect("the callback");
	let (on, rest) = rest.split_once(" after events [").expect("the events");
	let (events, rest) = rest.split_once("]: ").expect("the message");
	assert_eq!(rest, format!("sprung at {}", net.trap));
	let on: Option<usize> = on.strip_prefix(" on ").map(|event| event.parse().expect("an event"));
	let events = events.split(", ").filter(|event| !event.is_empty());
	let mut events: Vec<usize> = events.map(|event| event.parse().expect("an event")).collect();
	if net.site.steps() {
		assert_eq!(
			on.map(|event| net.edges[event].0),
			Some(net.trap),
			"not a step out of the trap"
		);
	} else {
		// A state is told apart while the step that leads to it is taken.
		events.extend(on);
	}
	let mut node = 0;
	for &event in &events {
		let (from, to) = net.edges[event];
		assert_eq!(from, node, "the events replay");
		node = to;
	}
	assert_eq!(
		(node, events.len()),
		(net.trap, depth),
		"not a shortest path to the trap"
	);
}

#[test]
#[ignore = "run the configurable batch with just fuzz-smoke"]
fn traps_fuzz_smoke() {
	let tally = fuzz(seed_count().div_ceil(10), |next, tally| {
		for site in SITES {
			let Some((net, depth)) = net(next, site) else { continue };
			let net = Arc::new(net);
			let key = [None, Some(Key::Canonical), Some(Key::Quotient)][next(3) as usize];
			for search in [Search::Check, Search::Properties, Search::Live] {
				let [one, two] = run(&net, search, key);
				if !site.runs(search, key) {
					assert_eq!((one, two), (None, None), "{search:?} {key:?} asked {net:?}");
					continue;
				}
				tally.count(format!("{site:?} {search:?}"));
				let what = site.name(search, key);
				for text in [one, two] {
					let text = text.unwrap_or_else(|| panic!("{search:?} {key:?} never asked {net:?}"));
					let blame = std::panic::AssertUnwindSafe(|| blames(&net, depth, what, &text));
					if let Err(panic) = std::panic::catch_unwind(blame) {
						eprintln!("{text} from {search:?} {key:?} of {net:?}");
						std::panic::resume_unwind(panic);
					}
				}
			}
		}
	});
	let runs = |site: Site, search| {
		[None, Some(Key::Quotient)]
			.into_iter()
			.any(|key| site.runs(search, key))
	};
	for search in [Search::Check, Search::Properties, Search::Live] {
		let kinds = SITES.into_iter().filter(|&site| runs(site, search));
		let kinds: Vec<_> = kinds.map(|site| format!("{site:?} {search:?}")).collect();
		tally.covers(20, &kinds.iter().map(String::as_str).collect::<Vec<_>>());
	}
}
