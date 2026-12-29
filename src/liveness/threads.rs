//! A liveness search on several threads, which records the very graph one thread does.
//!
//! Each thread writes the states it expands into a [`StateGraph`] of its own, in whose steps a
//! target is a number given to it as it was found. Once every state is, the graphs are
//! [gathered](super::gather) into one, whose states, steps, and classes are numbered as one thread
//! numbers them.
//!
//! A step is settled, asking the classes it takes and what each property says of it, only once its
//! level's new states are known to keep the invariant and the bounds, so neither ever sees one
//! that does not. Its event is then offered and taken again rather than kept.

use std::collections::HashMap;
use std::fmt;
use std::hash::Hash;
use std::marker::PhantomData;
use std::num::NonZeroUsize;
use std::sync::{Mutex, PoisonError};

use super::gather::{Page, Ranks, Run as Span, gather};
use super::graph::StateGraph;
use super::recall::{Digest, Share};
use super::store::Chunks;
use super::{Classes, Fairness, Property, Recorded, Scope, TOLD_APART, broken, canonical, judges, same_strength};
use crate::coverage::Offer;
use crate::hash::Engine;
use crate::matching::GraphCanonical;
use crate::parallel::record::{Ledger, Scribe, Watch, order};
use crate::progress::Hook;
use crate::search::{At, Check, Names, Node, Run, What};
use crate::step::Taken;
use crate::{Error, Machine, Parallel, SearchPhase, Stats, Trace};

/// As [`search`](super::search), on up to the threads of `workers`, except that `goal` is asked of
/// any states and steps of a level, in any order, and of steps only in levels before which `steps`
/// says so.
pub(super) fn search<M, F, C, K>(
	run: Run<'_, M, C, Check>,
	workers: Parallel,
	properties: &[Property<'_, M, F>],
	names: Names<'_>,
	goal: &(impl Fn(&Offer<'_, M>, usize, u32, Option<&At>) -> bool + Sync),
	steps: impl Fn() -> bool,
	mut progress: Hook<'_>,
) -> Result<(Stats, Vec<Node>), Error<Trace<M>>>
where
	M: Machine + Send + Sync,
	F: Scope<M> + Sync,
	F::Class: Send,
	C: GraphCanonical<M> + Sync,
	C::Key: Send,
	K: Share<C::Key>,
{
	let Some(recorded) = record::<M, F, C, K>(run, workers, properties, names, goal, steps, &mut progress)? else {
		progress.restart();
		return super::search::<M, F, C, K>(run, properties, names, Some(goal), progress);
	};
	let Recorded {
		stats,
		nodes,
		graph,
		classes,
		visited: (kept, digest),
	} = recorded;
	super::analyze(run.init, &nodes, stats, &mut progress)?;
	broken::<M, F, C, K>(
		run,
		properties,
		&nodes,
		stats,
		graph,
		&classes,
		workers.threads.get(),
		|states| {
			if K::SEARCHES {
				progress.tell(stats, SearchPhase::Replay);
			}
			K::recall_shared(kept, digest, run, workers, states)
		},
	)?;
	Ok((stats, nodes))
}

/// As [`record`](super::record), with what is kept of the tables and a digest of the states, or
/// `None` where a goal panicked that one thread has no need to ask, so one is to search alone.
#[expect(clippy::type_complexity, reason = "what was recorded, or a verdict")]
pub(super) fn record<M, F, C, K>(
	run: Run<'_, M, C, Check>,
	workers: Parallel,
	properties: &[Property<'_, M, F>],
	names: Names<'_>,
	goal: &(impl Fn(&Offer<'_, M>, usize, u32, Option<&At>) -> bool + Sync),
	steps: impl Fn() -> bool,
	progress: &mut Hook<'_>,
) -> Result<Option<Recorded<F::Class, (K::Shared, Digest)>>, Error<Trace<M>>>
where
	M: Machine + Send + Sync,
	F: Scope<M> + Sync,
	F::Class: Send,
	C: GraphCanonical<M> + Sync,
	C::Key: Send,
	K: Share<C::Key>,
{
	let engine = Engine::detect();
	let matched = |state: &M, next: &M| {
		let (from, to) = (run.canonical.key(state), run.canonical.key(next));
		K::same((&from, K::probe(engine, &from)), (&to, K::probe(engine, &to)))
	};
	let ledger = Recording::<M, F, K::Stamp> {
		properties,
		matched: &matched,
		judges: judges(properties),
		classes: Mutex::default(),
		stamp: PhantomData,
	};
	let mut nodes = Vec::new();
	// The number each state was given as it was found, by its index.
	let mut numbers = Chunks::new();
	numbers.push(0);
	let mut digest = Digest::default();
	let (done, visited) = run.record_in::<K::Numbered, _>(
		workers,
		goal,
		|_| steps(),
		(&mut nodes, names, progress),
		&ledger,
		|placed: &[u32], stamps| {
			placed.iter().for_each(|&number| numbers.push(number));
			K::log(&mut digest, stamps);
		},
	);
	let stats = run.verdict(&nodes, done)?;
	let Some(visited) = visited else {
		return Ok(None);
	};
	let classes = ledger.classes.into_inner().unwrap_or_else(PoisonError::into_inner);
	let (classes, ranks) = classes.rank();
	let threads = workers.threads.get();
	// Free the tables before the graph is gathered.
	let kept = K::share(visited.visited);
	let graph = gather(visited.pages, &numbers, visited.minted, ranks, threads);
	Ok(Some(Recorded {
		stats,
		nodes,
		graph,
		classes,
		visited: (K::with_numbers(kept, numbers), digest),
	}))
}

/// Whether a search matches one state as another.
type Matched<'p, M> = &'p (dyn Fn(&M, &M) -> bool + Sync);

/// What the threads share.
struct Recording<'p, M: Machine, F: Scope<M>, S> {
	properties: &'p [Property<'p, M, F>],
	matched: Matched<'p, M>,
	/// Which properties have a step predicate.
	judges: Vec<usize>,
	classes: Mutex<Known<F::Class>>,
	stamp: PhantomData<fn() -> S>,
}

/// The classes met so far, numbered as they were.
struct Known<C>(HashMap<C, Met>);

#[derive(Clone, Copy)]
struct Met {
	number: usize,
	strong: bool,
	/// The [`order`] of the first step known to take it, and its place among that step's promises.
	first: (u64, usize),
}

impl<C> Default for Known<C> {
	fn default() -> Self {
		Self(HashMap::new())
	}
}

impl<C: Clone + fmt::Debug + Eq + Hash> Known<C> {
	/// The number of `class`, which the promise at `at` covers a step by, and must keep its strength.
	fn meet(&mut self, class: &C, strong: bool, at: (u64, usize)) -> usize {
		let number = self.0.len();
		let met = self.0.entry(class.clone()).or_insert(Met {
			number,
			strong,
			first: at,
		});
		same_strength(class, met.strong, strong);
		met.first = met.first.min(at);
		met.number
	}

	/// The classes by the first promise of each, as one thread numbers them, and how.
	fn rank(self) -> (Classes<C>, Ranks) {
		let mut met: Vec<_> = self.0.into_iter().collect();
		met.sort_unstable_by_key(|(_, met)| met.first);
		let mut classes = Classes::new();
		let mut ranks = Ranks {
			of: vec![0; met.len()],
			strong: Vec::with_capacity(met.len()),
			firsts: Vec::with_capacity(met.len()),
		};
		for (rank, (class, met)) in met.into_iter().enumerate() {
			ranks.of[met.number] = rank;
			ranks.strong.push(met.strong);
			ranks.firsts.push(met.first.0);
			classes.add(class, rank);
		}
		(classes, ranks)
	}
}

impl<M, F, P, S> Ledger<M, P, u32> for Recording<'_, M, F, S>
where
	M: Machine,
	F: Scope<M> + Sync,
	F::Class: Send,
	S: From<P> + Copy + Send,
{
	type Stamp = S;
	type Scribe<'l>
		= Writer<'l, M, F>
	where
		Self: 'l;
	type Watch<'l>
		= Watcher<'l, M, F>
	where
		Self: 'l;

	fn stamp(&self, probe: P) -> S {
		S::from(probe)
	}

	fn scribe(&self) -> Writer<'_, M, F> {
		Writer {
			properties: self.properties,
			matched: self.matched,
			judges: &self.judges,
			known: &self.classes,
			graph: StateGraph::new(self.properties.len()),
			classes: Classes::new(),
			numbers: Vec::new(),
			firsts: Vec::new(),
			promised: Vec::new(),
			taken: Vec::new(),
			runs: Vec::new(),
			states: Vec::new(),
			steps: Vec::new(),
			events: Vec::new(),
			spare: None,
		}
	}

	fn watch(&self, first: u32) -> Watcher<'_, M, F> {
		let known = self.classes.lock().unwrap_or_else(PoisonError::into_inner);
		let before = known.0.iter().filter(|(_, met)| met.first.0 < order(first, 0));
		Watcher {
			properties: self.properties,
			matched: self.matched,
			classes: before.map(|(class, met)| (class.clone(), met.strong)).collect(),
			promised: Vec::new(),
		}
	}
}

/// One thread's states and steps.
struct Writer<'l, M: Machine, F: Scope<M>> {
	properties: &'l [Property<'l, M, F>],
	matched: Matched<'l, M>,
	judges: &'l [usize],
	known: &'l Mutex<Known<F::Class>>,
	/// Its states and steps in the order it took them, but for what is yet to be settled.
	graph: StateGraph,
	/// The classes its steps take, numbered in the order it met them.
	classes: Classes<F::Class>,
	/// The number in `known` of each.
	numbers: Vec<usize>,
	/// The [`order`] of the first step given each label of `graph`, counted from one.
	firsts: Vec<Option<u64>>,
	/// The last step's promises, then the classes they name, kept to reuse.
	promised: Vec<Fairness<F::Class>>,
	taken: Vec<usize>,
	/// Which states of the search those of `graph` are.
	runs: Vec<Span>,
	/// The states of this level, by index, each with where its steps end in `steps`.
	states: Vec<(u32, usize)>,
	/// The position of the event of each of this level's steps but stutters.
	steps: Vec<u32>,
	/// What a state offers again.
	events: Vec<M::Event>,
	/// What a step is taken again into.
	spare: Option<M>,
}

impl<M: Machine, F: Scope<M>> Writer<'_, M, F> {
	/// Ask the classes of the next step without them, which is at `at`.
	fn promise(&mut self, state: &M, event: &M::Event, next: &M, at: u64) {
		let mut promised = std::mem::take(&mut self.promised);
		F::promise(state, event, next, &mut promised);
		self.taken.clear();
		for (place, promise) in promised.drain(..).enumerate() {
			if let Some((class, strong)) = promise.promise() {
				let class = self.class(class, strong, (at, place));
				self.taken.push(class);
			}
		}
		self.promised = promised;
		canonical(&mut self.taken);
		let Some(label) = self.graph.take(&self.taken).checked_sub(1) else {
			return;
		};
		let label = label as usize;
		if label >= self.firsts.len() {
			self.firsts.resize(label + 1, None);
		}
		self.firsts[label].get_or_insert(at);
	}

	/// Ask the step predicates of the next step without a verdict.
	fn judge(&mut self, state: &M, next: &M) {
		for &i in self.judges {
			let holds = self.properties[i].holds(state, next).expect("a step predicate");
			self.graph.steps[i].push(u32::from(holds));
		}
	}

	/// The number in `classes` of the class promised at `at`.
	fn class(&mut self, class: F::Class, strong: bool, at: (u64, usize)) -> usize {
		if let Some(index) = self.classes.known(&class, strong, &self.graph.strong) {
			return index;
		}
		let number = (self.known.lock().unwrap_or_else(PoisonError::into_inner)).meet(&class, strong, at);
		self.numbers.push(number);
		let index = self.graph.strong.len();
		self.graph.strong.push(strong);
		self.classes.add(class, index);
		index
	}
}

impl<M: Machine, F: Scope<M>> Scribe<M, u32> for Writer<'_, M, F> {
	const SETTLES: bool = true;
	/// One past the index of its edge in `graph`, unless it is a stutter.
	type Slot = Option<NonZeroUsize>;
	type Page = Page;

	fn expand(&mut self, index: u32, state: &M) {
		self.graph.state();
		for (property, marks) in self.properties.iter().zip(&mut self.graph.marks) {
			marks.push(property.mark(state));
		}
		match self.runs.last_mut() {
			Some(run) if run.first + run.len == index => run.len += 1,
			_ => self.runs.push(Span { first: index, len: 1 }),
		}
		self.states.push((index, self.steps.len()));
	}

	fn step(&mut self, state: &M, position: u32, next: &M) -> Option<NonZeroUsize> {
		if stutters(state, next, self.matched) {
			return None;
		}
		self.graph.to.push(u32::MAX);
		self.steps.push(position);
		self.states.last_mut().expect("a state expanded").1 = self.steps.len();
		NonZeroUsize::new(self.graph.to.len())
	}

	fn reach(&mut self, slot: Option<NonZeroUsize>, to: u32) {
		if let Some(slot) = slot {
			*self.graph.to.get_mut(slot.get() - 1) = to;
		}
	}

	fn settle<'m>(&mut self, limit: u64, state: impl Fn(u32) -> &'m M)
	where
		M: 'm,
	{
		let mut states = std::mem::take(&mut self.states);
		let mut steps = std::mem::take(&mut self.steps);
		let mut events = std::mem::take(&mut self.events);
		let mut start = 0;
		for (index, end) in states.drain(..) {
			let positions = &steps[start..end];
			start = end;
			if positions.is_empty() {
				continue;
			}
			let state = state(index);
			events.clear();
			state.events(&mut events);
			for &position in positions {
				let at = order(index, position);
				if at >= limit {
					// The search stops here, so what is left is never read.
					return;
				}
				let event = (events.get(position as usize))
					.expect("a state offered fewer events the second time: `events` is not deterministic");
				let mut spare = self.spare.take();
				let taken = Taken::new(state, event, &mut spare, None);
				let Ok(Taken { next: Some(next), .. }) = taken else {
					panic!("a step taken again was not: `step` is not deterministic");
				};
				self.promise(state, event, next, at);
				self.judge(state, next);
				self.spare = spare;
			}
		}
		steps.clear();
		// Keep what they allocated.
		(self.states, self.steps, self.events) = (states, steps, events);
	}

	fn close(mut self) -> Page {
		self.graph.end();
		Page {
			graph: self.graph,
			runs: self.runs,
			classes: self.numbers,
			firsts: self.firsts,
		}
	}
}

/// Whether a step from `state` into `next` leads back to an equal state. One into another state
/// that shares its key is no stutter, as in a [`Recorder`](super::Recorder).
///
/// # Panics
///
/// If the states are equal but not `matched`, as a `Recorder` does.
fn stutters<M: Machine>(state: &M, next: &M, matched: Matched<'_, M>) -> bool {
	let equal = next == state;
	assert!(!equal || matched(state, next), "{TOLD_APART}");
	equal
}

/// Asks what a [`Recorder`](super::Recorder) does, recording nothing.
struct Watcher<'l, M: Machine, F: Scope<M>> {
	properties: &'l [Property<'l, M, F>],
	matched: Matched<'l, M>,
	/// Whether each class met so far is strong.
	classes: HashMap<F::Class, bool>,
	/// The last step's promises, kept to reuse.
	promised: Vec<Fairness<F::Class>>,
}

impl<M: Machine, F: Scope<M>> Watch<M> for Watcher<'_, M, F> {
	fn expand(&mut self, state: &M, at: &At) {
		for (index, property) in self.properties.iter().enumerate() {
			at.what.set(What::Property(index));
			property.mark(state);
		}
	}

	fn stutters(&self, state: &M, next: &M) -> bool {
		stutters(state, next, self.matched)
	}

	fn step(&mut self, state: &M, event: &M::Event, next: &M, at: &At) {
		at.what.set(What::Fairness);
		F::promise(state, event, next, &mut self.promised);
		for (class, strong) in self.promised.drain(..).filter_map(Fairness::promise) {
			match self.classes.get(&class) {
				Some(&kept) => same_strength(&class, kept, strong),
				None => {
					self.classes.insert(class, strong);
				}
			}
		}
		for (index, property) in self.properties.iter().enumerate() {
			at.what.set(What::Property(index));
			property.holds(state, next);
		}
	}
}
