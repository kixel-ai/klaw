//! Record one BFS level at a time. A worker reserves a slot in event order and fills
//! it when the visited lookup has admitted the step. Only the current level needs
//! scratch space. The same prefix sum numbers the frontier, parent links and edges.

use std::collections::HashMap;
use std::fmt;
use std::hash::Hash;
use std::sync::Mutex;

use super::graph::{self, StateGraph};
use super::recall::Share;
use super::{Classes, Fairness, Property, Recorded, Scope, TOLD_APART, broken, canonical, judges};
use crate::coverage::{Goal, Offer, Seen};
use crate::matching::{GraphCanonical, Number, SHARDS, Visited};
use crate::parallel::{Observe, Restart};
use crate::progress::Hook;
use crate::search::{At, Check, Names, Node, Run};
use crate::{Error, Machine, Parallel, SearchPhase, Stats, Trace};

pub(super) fn search<M, F, C, K>(
	run: Run<'_, M, C, Check>,
	workers: Parallel,
	properties: &[Property<'_, M, F>],
	names: Names<'_>,
	seen: &mut Seen<'_, Goal<'_, M>>,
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
	let recorded = match record::<M, F, C, K>(run, workers, properties, names, seen, &mut progress)? {
		Ok(recorded) => recorded,
		Err(restart) => {
			// A partial level at a state cap, or a panic. Discard the speculative
			// graph and witnesses together, before a serial search in offer order.
			seen.reset();
			let mut silent = Hook::default();
			let (run, resumed) = restart.resume(run, &mut progress, &mut silent);
			let goal = |offer: &Offer<'_, M>, depth, index, at: Option<&At>| {
				seen.observe(offer, depth, index, at);
				false
			};
			let recorded = super::record::<M, F, C, K>(run, properties, names, Some(goal), resumed)?;
			restart.completed();
			return super::finish::<M, F, C, K>(run, properties, recorded, progress);
		}
	};
	let Recorded {
		stats,
		nodes,
		graph,
		classes,
		visited,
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
			K::recall_shared(visited, states)
		},
	)?;
	Ok((stats, nodes))
}

#[expect(clippy::type_complexity, reason = "a complete graph, a restart, or a verdict")]
pub(super) fn record<M, F, C, K>(
	run: Run<'_, M, C, Check>,
	workers: Parallel,
	properties: &[Property<'_, M, F>],
	names: Names<'_>,
	seen: &Seen<'_, Goal<'_, M>>,
	progress: &mut Hook<'_>,
) -> Result<Result<Recorded<F::Class, Vec<Vec<(K::Key, Number)>>>, Restart>, Error<Trace<M>>>
where
	M: Machine + Send + Sync,
	F: Scope<M> + Sync,
	F::Class: Send,
	C: GraphCanonical<M> + Sync,
	C::Key: Send,
	K: Share<C::Key>,
{
	let recording = Recording {
		properties,
		judges: judges(properties),
		seen,
		shared: Mutex::new(Shared {
			classes: Classes::new(),
			graph: StateGraph::new(properties.len()),
			rows: Vec::new(),
		}),
		batches: (0..workers.threads.get().min(SHARDS))
			.map(|_| Mutex::default())
			.collect(),
	};
	let mut nodes = Vec::new();
	let mut visited = Visited::default();
	let search = run.pass::<K::Numbered, _>(workers, &recording, names, &mut nodes, progress, &mut visited);
	let done = match search {
		Ok(done) => done,
		Err(restart) => return Ok(Err(restart)),
	};
	let stats = run.verdict(&nodes, done)?;
	let Shared { classes, mut graph, .. } = recording.shared.into_inner().unwrap();
	graph.end();
	assert_eq!(graph.len(), stats.distinct, "each state is expanded once");
	Ok(Ok(Recorded {
		stats,
		nodes,
		graph,
		classes,
		visited: K::share(visited),
	}))
}

struct Recording<'a, M: Machine, F: Scope<M>> {
	properties: &'a [Property<'a, M, F>],
	judges: Vec<usize>,
	seen: &'a Seen<'a, Goal<'a, M>>,
	shared: Mutex<Shared<F::Class>>,
	batches: Vec<Mutex<Batch>>,
}

/// Only a new class or combination needs the lock during expansion.
struct Shared<C> {
	classes: Classes<C>,
	graph: StateGraph,
	/// Worker and row for each source, indexed from the first of this level.
	rows: Vec<(u32, u32)>,
}

struct Writer<C> {
	batch: Batch,
	promised: Vec<Fairness<C>>,
	taken: Vec<usize>,
	classes: Classes<C>,
	strong: Vec<bool>,
	/// Global class and singleton label for each locally known class.
	numbers: Vec<(usize, u32)>,
	sets: HashMap<Vec<usize>, u32>,
}

impl<C: fmt::Debug + Eq + Hash> Default for Writer<C> {
	fn default() -> Self {
		Self {
			batch: Batch::default(),
			promised: Vec::new(),
			taken: Vec::new(),
			classes: Classes::new(),
			strong: Vec::new(),
			numbers: Vec::new(),
			sets: HashMap::new(),
		}
	}
}

impl<C: Clone + fmt::Debug + Eq + Hash> Writer<C> {
	fn label(&mut self, shared: &Mutex<Shared<C>>) -> u32 {
		self.taken.clear();
		let mut single = 0;
		for promise in self.promised.drain(..) {
			let Some((class, strong)) = promise.promise() else {
				continue;
			};
			let local = self.classes.known(&class, strong, &self.strong).unwrap_or_else(|| {
				let mut shared = shared.lock().unwrap();
				let Shared { classes, graph, .. } = &mut *shared;
				let number = classes.known(&class, strong, &graph.strong).unwrap_or_else(|| {
					let index = graph.strong.len();
					graph.strong.push(strong);
					classes.add(class.clone(), index);
					index
				});
				let label = graph.sets.label(&[number], graph.strong.len());
				let local = self.strong.len();
				self.strong.push(strong);
				self.classes.add(class, local);
				self.numbers.push((number, label));
				local
			});
			let (number, label) = self.numbers[local];
			self.taken.push(number);
			single = label;
		}
		canonical(&mut self.taken);
		if self.taken.len() <= 1 {
			return single;
		}
		if let Some(&label) = self.sets.get(&self.taken) {
			return label;
		}
		let mut shared = shared.lock().unwrap();
		let graph = &mut shared.graph;
		let label = graph.sets.label(&self.taken, graph.strong.len());
		self.sets.insert(self.taken.clone(), label);
		label
	}
}

/// Neither marker is a possible target (see graph::admit). Only a checked
/// stutter can be omitted when committing a completed level.
const PENDING: Number = Number {
	index: u32::MAX,
	worker: u32::MAX,
};
const STUTTER: Number = Number {
	index: u32::MAX,
	worker: 0,
};

#[derive(Default)]
struct Batch {
	/// Source and first reserved edge. Claims may arrive in any order.
	states: Vec<(u32, usize)>,
	marks: Vec<u8>,
	edges: Vec<(Number, u32)>,
	steps: Vec<u8>,
}

impl<M: Machine, F: Scope<M> + Sync> Observe<M> for Recording<'_, M, F>
where
	F::Class: Send,
{
	type Local = Writer<F::Class>;

	fn steps(&self) -> bool {
		self.seen.steps()
	}

	fn offer(&self, _: &mut Self::Local, offer: &Offer<'_, M>, depth: usize, index: u32, at: Option<&At>) -> bool {
		self.seen.offer(&mut (), offer, depth, index, at)
	}

	fn expand(&self, local: &mut Self::Local, index: u32, state: &M) {
		let batch = &mut local.batch;
		batch.states.push((index, batch.edges.len()));
		for property in self.properties {
			batch
				.marks
				.push(u8::try_from(property.mark(state)).expect("three state predicates"));
		}
	}

	fn reserve(&self, local: &mut Self::Local) -> usize {
		let batch = &mut local.batch;
		let slot = batch.edges.len();
		batch.edges.push((PENDING, 0));
		batch.steps.resize(batch.steps.len() + self.judges.len(), 0);
		slot
	}

	fn edge(&self, local: &mut Self::Local, slot: usize, index: u32, to: Number, offer: &Offer<'_, M>) {
		let Offer::Step { before, event, after } = *offer else {
			unreachable!()
		};
		if before == after {
			assert_eq!(index, to.index, "{TOLD_APART}");
			local.batch.edges[slot].0 = STUTTER;
			return;
		}
		F::promise(before, event, after, &mut local.promised);
		let label = local.label(&self.shared);
		local.batch.edges[slot] = (to, label);
		for (j, &i) in self.judges.iter().enumerate() {
			let holds = self.properties[i].holds(before, after).expect("step predicate");
			local.batch.steps[slot * self.judges.len() + j] = u8::from(holds);
		}
	}

	fn exchange(&self, local: &mut Self::Local, worker: usize) {
		std::mem::swap(&mut local.batch, &mut self.batches[worker].lock().unwrap());
	}

	fn level(&self, distinct: usize, offsets: &[u32]) {
		graph::admit(distinct - 1);
		let mut shared = self.shared.lock().unwrap();
		let Shared { graph, rows, .. } = &mut *shared;
		let mut batches: Vec<_> = self.batches[..offsets.len()]
			.iter()
			.map(|batch| batch.lock().unwrap())
			.collect();
		let first = graph.begun();
		rows.resize(batches.iter().map(|batch| batch.states.len()).sum(), (u32::MAX, 0));
		for (worker, batch) in batches.iter().enumerate() {
			for (row, &(index, _)) in batch.states.iter().enumerate() {
				let source = &mut rows[index as usize - first];
				debug_assert_eq!(source.0, u32::MAX, "a state expanded twice");
				*source = (worker as u32, row as u32);
			}
		}
		for &(worker, row) in rows.iter() {
			let batch = &batches[worker as usize];
			let row = row as usize;
			graph.state();
			let marks = row * self.properties.len();
			for (i, values) in graph.marks.iter_mut().enumerate() {
				values.push(u32::from(batch.marks[marks + i]));
			}
			let start = batch.states[row].1;
			let end = batch.states.get(row + 1).map_or(batch.edges.len(), |&(_, start)| start);
			for slot in start..end {
				let (to, label) = batch.edges[slot];
				assert_ne!(to, PENDING, "every reserved edge must be checked");
				if to == STUTTER {
					continue;
				}
				graph.to.push(to.resolve(offsets));
				graph.labels.push(label);
				for (j, &i) in self.judges.iter().enumerate() {
					graph.steps[i].push(u32::from(batch.steps[slot * self.judges.len() + j]));
				}
			}
		}
		rows.clear();
		for batch in &mut batches {
			batch.states.clear();
			batch.marks.clear();
			batch.edges.clear();
			batch.steps.clear();
		}
	}
}
