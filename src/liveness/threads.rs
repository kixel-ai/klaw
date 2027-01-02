//! Record one BFS level at a time. A worker reserves a slot in event order and fills
//! it when the visited lookup has admitted the step. Only the current level needs
//! scratch space. The same prefix sum numbers the frontier, parent links and edges.

use std::collections::HashMap;
use std::fmt;
use std::hash::Hash;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use super::graph::{self, StateGraph};
use super::recall;
use super::store::PackedBuf;
use super::{Classes, Fairness, Property, Recorded, Scope, TOLD_APART, broken, canonical, judges};
use crate::builder::Parallel;
use crate::chunks::Chunks;
use crate::coverage::{Goal, Offer, Seen};
use crate::matching::{GraphCanonical, Number, SHARDS};
use crate::parallel::{Observe, Restart, lock, trim_vec};
use crate::progress::Hook;
use crate::search::{At, Check, Names, Node, Run};
use crate::{Error, Machine, Stats, Trace};

pub(super) fn search<M, F, C>(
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
{
	let recorded = match record(run, workers, properties, names, seen, &mut progress)? {
		Ok(recorded) => recorded,
		Err(Restart::Overflow(message)) => panic!("{message}"),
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
			let recorded = super::record(run, properties, names, Some(goal), resumed)?;
			restart.completed();
			return super::finish(run, properties, recorded, progress);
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
	broken(
		run,
		properties,
		&nodes,
		stats,
		graph,
		&classes,
		workers.threads,
		|replay| visited.recall(run, &nodes, replay.states()),
	)?;
	Ok((stats, nodes))
}

#[expect(clippy::type_complexity, reason = "a complete graph, a restart, or a verdict")]
pub(super) fn record<M, F, C>(
	run: Run<'_, M, C, Check>,
	workers: Parallel,
	properties: &[Property<'_, M, F>],
	names: Names<'_>,
	seen: &Seen<'_, Goal<'_, M>>,
	progress: &mut Hook<'_>,
) -> Result<Result<Recorded<F::Class, recall::Shared>, Restart>, Error<Trace<M>>>
where
	M: Machine + Send + Sync,
	F: Scope<M> + Sync,
	F::Class: Send,
	C: GraphCanonical<M> + Sync,
{
	let threads = workers.threads.min(SHARDS);
	let judges = judges(properties);
	let judge_count = judges.len();
	let recording = Recording {
		properties,
		judges,
		seen,
		shared: Mutex::new(Shared {
			classes: Classes::new(),
			graph: StateGraph::new(properties.len()),
			rows: Vec::new(),
		}),
		batches: (0..threads).map(|_| Mutex::default()).collect(),
		commit_rows: Mutex::default(),
		commit_in: Mutex::new(None),
		commit_out: (0..threads)
			.map(|_| Mutex::new(CommitOut::new(properties.len(), judge_count)))
			.collect(),
	};
	let mut nodes = Vec::new();
	let search = run.pass::<Number, _>(workers, &recording, names, &mut nodes, progress);
	let (done, visited) = match search {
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
		visited: recall::Shared::keep(visited, workers.threads),
	}))
}

struct Recording<'a, M: Machine, F: Scope<M>> {
	properties: &'a [Property<'a, M, F>],
	judges: Vec<usize>,
	seen: &'a Seen<'a, Goal<'a, M>>,
	shared: Mutex<Shared<F::Class>>,
	batches: Vec<Mutex<Batch>>,
	/// Reusable atomic row map for parallel level commits, kept filled with `u64::MAX`.
	commit_rows: Mutex<Vec<AtomicU64>>,
	/// Read-only snapshot published across the crew for parallel indexing and packing.
	commit_in: Mutex<Option<Arc<CommitInput>>>,
	/// Per-worker packed output chunks merged in order by the leader.
	commit_out: Vec<Mutex<CommitOut>>,
}

/// Minimum expanded states in a level before committing it in parallel across the crew.
const PARALLEL_COMMIT_MIN: usize = if cfg!(test) { 2 } else { 4096 };

struct CommitInput {
	batches: Vec<Batch>,
	rows: Vec<AtomicU64>,
	first: usize,
	level_len: usize,
	label_width: u32,
	mark_widths: Vec<u32>,
	step_widths: Vec<u32>,
}

struct CommitOut {
	rel_offsets: Vec<u32>,
	to: Vec<u32>,
	labels: PackedBuf,
	marks: Vec<PackedBuf>,
	steps: Vec<PackedBuf>,
}

impl CommitOut {
	fn new(properties: usize, judges: usize) -> Self {
		Self {
			rel_offsets: Vec::new(),
			to: Vec::new(),
			labels: PackedBuf::default(),
			marks: (0..properties).map(|_| PackedBuf::default()).collect(),
			steps: (0..judges).map(|_| PackedBuf::default()).collect(),
		}
	}

	fn clear_and_trim(&mut self, keep_states: usize, keep_edges: usize) {
		self.rel_offsets.clear();
		trim_vec(&mut self.rel_offsets, keep_states);
		self.to.clear();
		trim_vec(&mut self.to, keep_edges);
		let keep_label_words = if keep_edges == 0 { 0 } else { self.labels.words_len() };
		self.labels.clear_and_trim(keep_label_words);
		for m in &mut self.marks {
			let keep = if keep_states == 0 { 0 } else { m.words_len() };
			m.clear_and_trim(keep);
		}
		for s in &mut self.steps {
			let keep = if keep_edges == 0 { 0 } else { s.words_len() };
			s.clear_and_trim(keep);
		}
	}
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
				let (number, label) = {
					let mut shared = lock(shared);
					let Shared { classes, graph, .. } = &mut *shared;
					let number = (classes.known(&class, strong, &graph.strong))
						.unwrap_or_else(|| classes.add(class.clone(), strong, &mut graph.strong));
					(number, graph.sets.label(&[number], graph.strong.len()))
				};
				// Unlocked, as this calls the class's `Clone` and `Hash`. One that panics leaves the
				// shared class whole and this worker's own not added.
				let local = self.classes.add(class, strong, &mut self.strong);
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
		let mut shared = lock(shared);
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

/// 64 KiB chunks for per-level scratch batches, eliminating power-of-two `Vec` doubling waste
/// across wide BFS levels.
const BATCH_CHUNK: usize = if cfg!(miri) { 1 << 10 } else { 1 << 16 };

struct Batch {
	/// Source and first reserved edge. Claims may arrive in any order.
	states: Chunks<(u32, u32), BATCH_CHUNK>,
	marks: Chunks<u8, BATCH_CHUNK>,
	edges: Chunks<(Number, u32), BATCH_CHUNK>,
	steps: Chunks<u8, BATCH_CHUNK>,
}

impl Default for Batch {
	fn default() -> Self {
		Self {
			states: Chunks::new(),
			marks: Chunks::new(),
			edges: Chunks::new(),
			steps: Chunks::new(),
		}
	}
}

impl Batch {
	fn clear_keep_first(&mut self) {
		self.states.clear_keep_first();
		self.marks.clear_keep_first();
		self.edges.clear_keep_first();
		self.steps.clear_keep_first();
	}

	fn reset(&mut self) {
		*self = Self::default();
	}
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
		let first_edge = u32::try_from(batch.edges.len()).expect("batch fits in u32 edges");
		batch.states.push((index, first_edge));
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
		for _ in 0..self.judges.len() {
			batch.steps.push(0);
		}
		slot
	}

	fn edge(&self, local: &mut Self::Local, slot: usize, index: u32, to: Number, offer: &Offer<'_, M>) {
		let Offer::Step { before, event, after } = *offer else {
			unreachable!()
		};
		if before == after {
			assert_eq!(index, to.index, "{TOLD_APART}");
			local.batch.edges.get_mut(slot).0 = STUTTER;
			return;
		}
		F::promise(before, event, after, &mut local.promised);
		let label = local.label(&self.shared);
		*local.batch.edges.get_mut(slot) = (to, label);
		for (j, &i) in self.judges.iter().enumerate() {
			let holds = self.properties[i].holds(before, after).expect("step predicate");
			*local.batch.steps.get_mut(slot * self.judges.len() + j) = u8::from(holds);
		}
	}

	fn exchange(&self, local: &mut Self::Local, worker: usize) {
		std::mem::swap(&mut local.batch, &mut lock(&self.batches[worker]));
	}

	fn fits(&self, index: usize) -> bool {
		index < graph::MOST
	}

	fn overflow(&self) -> &'static str {
		graph::OVERFLOW
	}

	fn admit(&self, index: usize) {
		graph::admit(index);
	}

	fn level_prepare(&self, active: usize, _offsets: &[u32]) -> bool {
		let level_len: usize = self.batches[..active].iter().map(|b| lock(b).states.len()).sum();
		if level_len < PARALLEL_COMMIT_MIN {
			return false;
		}
		let batches: Vec<Batch> = self.batches[..active]
			.iter()
			.map(|b| std::mem::take(&mut *lock(b)))
			.collect();
		let (first, label_width, mark_widths, step_widths) = {
			let shared = lock(&self.shared);
			let graph = &shared.graph;
			(
				graph.begun(),
				graph.labels.width(),
				graph.marks.iter().map(|m| m.width()).collect(),
				self.judges.iter().map(|&i| graph.steps[i].width()).collect(),
			)
		};
		let mut rows = std::mem::take(&mut *lock(&self.commit_rows));
		if rows.len() < level_len {
			rows.resize_with(level_len, || AtomicU64::new(u64::MAX));
		}
		*lock(&self.commit_in) = Some(Arc::new(CommitInput {
			batches,
			rows,
			first,
			level_len,
			label_width,
			mark_widths,
			step_widths,
		}));
		true
	}

	fn level_index(&self, worker: usize) {
		let input = lock(&self.commit_in).clone().expect("commit input published");
		let batch = &input.batches[worker];
		let worker_hi = (worker as u64) << 32;
		let mut row = 0u64;
		for slice in batch.states.slices() {
			for &(index, _) in slice {
				let packed = worker_hi | row;
				let slot = &input.rows[index as usize - input.first];
				if cfg!(debug_assertions) {
					let prev = slot.swap(packed, Ordering::Relaxed);
					debug_assert_eq!(prev, u64::MAX, "a state expanded twice");
				} else {
					slot.store(packed, Ordering::Relaxed);
				}
				row += 1;
			}
		}
		drop(input);
	}

	fn level_commit(&self, worker: usize, active: usize, offsets: &[u32]) {
		let input = lock(&self.commit_in).clone().expect("commit input published");
		let chunk = input.level_len.div_ceil(active);
		let start = (worker * chunk).min(input.level_len);
		let end = (start + chunk).min(input.level_len);
		let mut out = lock(&self.commit_out[worker]);
		out.rel_offsets.clear();
		out.to.clear();
		out.labels.reset(input.label_width);
		for (buf, &w) in out.marks.iter_mut().zip(&input.mark_widths) {
			buf.reset(w);
		}
		for (buf, &w) in out.steps.iter_mut().zip(&input.step_widths) {
			buf.reset(w);
		}
		out.rel_offsets.reserve(end - start);
		let props = self.properties.len();
		let judge_count = self.judges.len();
		for i in start..end {
			let entry = input.rows[i].swap(u64::MAX, Ordering::Relaxed);
			debug_assert_ne!(entry, u64::MAX, "missing state in level");
			let bw = (entry >> 32) as usize;
			let row = (entry as u32) as usize;
			let batch = &input.batches[bw];
			let rel = u32::try_from(out.to.len()).expect("level chunk fits in u32 edges");
			out.rel_offsets.push(rel);
			let marks = row * props;
			for (p, buf) in out.marks.iter_mut().enumerate() {
				buf.push(u32::from(*batch.marks.get(marks + p)));
			}
			let e_start = batch.states.get(row).1 as usize;
			let e_end = if row + 1 < batch.states.len() {
				batch.states.get(row + 1).1 as usize
			} else {
				batch.edges.len()
			};
			for slot in e_start..e_end {
				let (to, label) = *batch.edges.get(slot);
				assert_ne!(to, PENDING, "every reserved edge must be checked");
				if to == STUTTER {
					continue;
				}
				out.to.push(to.resolve(offsets));
				out.labels.push(label);
				if judge_count != 0 {
					let base = slot * judge_count;
					for (j, buf) in out.steps.iter_mut().enumerate() {
						buf.push(u32::from(*batch.steps.get(base + j)));
					}
				}
			}
		}
		drop(out);
		drop(input);
	}

	fn level(&self, offsets: &[u32], next_len: usize) {
		let keep_last = next_len != 0;
		if let Some(arc) = lock(&self.commit_in).take() {
			let mut input =
				Arc::try_unwrap(arc).unwrap_or_else(|_| unreachable!("workers dropped commit input before finish"));
			let active = offsets.len();
			let level_len = input.level_len;
			// Free all extra per-level batch chunks before growing the graph, keeping only chunk
			// zero across levels so narrow-level runs avoid per-level realloc churn.
			for (slot, mut batch) in self.batches.iter().zip(input.batches.drain(..)) {
				if keep_last {
					batch.clear_keep_first();
				} else {
					batch.reset();
				}
				*lock(slot) = batch;
			}
			drop(input.batches);
			let mut rows = input.rows;
			let keep_rows = if keep_last { level_len } else { 0 };
			if rows.capacity().saturating_mul(size_of::<AtomicU64>()) > 64 * 1024
				&& rows.capacity() > keep_rows.saturating_mul(4)
			{
				rows = Vec::new();
			}
			*lock(&self.commit_rows) = rows;
			{
				let mut shared = lock(&self.shared);
				let graph = &mut shared.graph;
				for worker in 0..active {
					let mut out = lock(&self.commit_out[worker]);
					let base_edge = graph.to.len();
					graph.offsets.extend_relative(base_edge, &out.rel_offsets);
					graph.to.extend_from_slice(&out.to);
					graph.labels.extend_buf(&out.labels);
					for (values, buf) in graph.marks.iter_mut().zip(&out.marks) {
						values.extend_buf(buf);
					}
					for (&i, buf) in self.judges.iter().zip(&out.steps) {
						graph.steps[i].extend_buf(buf);
					}
					// Release each worker's output buffer immediately so it does not stay live
					// while the next level expands.
					out.clear_and_trim(0, 0);
				}
			}
			for out in &self.commit_out[active..] {
				lock(out).clear_and_trim(0, 0);
			}
			for slot in &self.batches[active..] {
				lock(slot).reset();
			}
			return;
		}
		let mut shared = lock(&self.shared);
		let Shared { graph, rows, .. } = &mut *shared;
		let mut batches: Vec<_> = self.batches[..offsets.len()].iter().map(lock).collect();
		let first = graph.begun();
		let level_len: usize = batches.iter().map(|batch| batch.states.len()).sum();
		rows.resize(level_len, (u32::MAX, 0));
		for (worker, batch) in batches.iter().enumerate() {
			let mut row = 0u32;
			for slice in batch.states.slices() {
				for &(index, _) in slice {
					let source = &mut rows[index as usize - first];
					debug_assert_eq!(source.0, u32::MAX, "a state expanded twice");
					*source = (worker as u32, row);
					row += 1;
				}
			}
		}
		for &(worker, row) in rows.iter() {
			let batch = &batches[worker as usize];
			let row = row as usize;
			graph.state();
			let marks = row * self.properties.len();
			for (i, values) in graph.marks.iter_mut().enumerate() {
				values.push(u32::from(*batch.marks.get(marks + i)));
			}
			let start = batch.states.get(row).1 as usize;
			let end = if row + 1 < batch.states.len() {
				batch.states.get(row + 1).1 as usize
			} else {
				batch.edges.len()
			};
			for slot in start..end {
				let (to, label) = *batch.edges.get(slot);
				assert_ne!(to, PENDING, "every reserved edge must be checked");
				if to == STUTTER {
					continue;
				}
				graph.to.push(to.resolve(offsets));
				graph.labels.push(label);
				for (j, &i) in self.judges.iter().enumerate() {
					graph.steps[i].push(u32::from(*batch.steps.get(slot * self.judges.len() + j)));
				}
			}
		}
		rows.clear();
		trim_vec(rows, if keep_last { level_len } else { 0 });
		for batch in &mut batches {
			if keep_last {
				batch.clear_keep_first();
			} else {
				batch.reset();
			}
		}
		drop(batches);
		if !keep_last {
			for slot in &self.batches[offsets.len()..] {
				lock(slot).reset();
			}
			for out in &self.commit_out {
				lock(out).clear_and_trim(0, 0);
			}
			*lock(&self.commit_rows) = Vec::new();
		}
	}
}

#[cfg(test)]
mod test;
