//! The fair components of a state graph: the sets of states a fair behavior can stay in
//! forever, visiting each infinitely often.

use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::sync::atomic::Ordering::Relaxed;
use std::sync::atomic::{AtomicU32, AtomicUsize};
use std::sync::{Arc, Mutex};
use std::thread;

use super::flood::{BLOCK, Frontier, Halt, spreads, trim_bucket};
use super::graph::StateGraph;
use super::store::Id;
use crate::parallel::{Crew, lock};

/// Each state's group: the component, or the set awaiting a split, it is in, or none once no
/// fair cycle in the searched states passes it.
pub(super) type Groups = Vec<Option<Id>>;

/// The group of every state to search, before any is split.
pub(super) const SEARCHED: u32 = 0;

/// Split the states grouped as [`SEARCHED`] into their fair components, each its own group,
/// ungrouping the rest, on up to `threads` threads. The components are the same on any number, but
/// not how their groups are numbered.
pub(super) fn split(graph: &StateGraph, groups: &mut Groups, threads: usize) {
	let mut split = Split {
		graph,
		groups,
		last: SEARCHED,
		threads,
		masks: graph.sets.masks(&graph.strong),
		tally: Tally::new(if graph.strong.len() > 64 { graph.strong.len() } else { 0 }),
	};
	let searched = Some(Id::new(SEARCHED));

	let left;
	let index;
	if spreads(graph, threads) {
		// The entered first, as threads can peel those in any order.
		let parts = peel(graph, split.groups, threads);
		if split.number(&parts) == 0 {
			return;
		}
		left = split.ends();
		if left == 0 {
			return;
		}
		let mut flat = Vec::with_capacity(graph.len());
		for part in parts {
			flat.extend_from_slice(&part);
		}
		index = flat;
	} else {
		let ended = split.ends();
		if ended == 0 {
			return;
		}
		(left, index) = split.starts(ended);
	}
	if left == 0 {
		return;
	}

	let mut set = Vec::with_capacity(left);
	set.extend(graph.states().filter(|&s| split.groups[s as usize] == searched));
	let mut tarjan = Tarjan {
		index,
		stack: Vec::new(),
		calls: Vec::new(),
	};
	let mut work = vec![set];
	while let Some(set) = work.pop() {
		tarjan.run(graph, set, &mut split, &mut work);
	}
}

/// The count of a state not to peel, as it saturated: Tarjan's algorithm settles it instead.
/// Kept well below [`UNSEARCHED`] so concurrent `fetch_add(1)` overshoots can never collide with
/// the sentinel values.
const STUCK: u32 = 1 << 30;

/// Sentinel count for states outside the searched set, so [`peel`] skips them without consulting
/// `groups[to]` on every edge.
const UNSEARCHED: u32 = u32::MAX - 1;

/// The count [`peel`] leaves of a state it peeled that is fair alone. It leaves zero of any other
/// it peeled.
const FAIR: u32 = u32::MAX;

/// Minimum state count before [`peel`] switches from L3-resident atomic counters to
/// L2-partitioned non-atomic scatter/reduce. Below 2M states (~8 MiB of `u32` counts),
/// atomic counters fit in L3 cache and avoid two-phase edge copying.
const PARTITION_MIN: usize = if cfg!(test) { 16 } else { 1 << 21 };

/// Peel every searched state no searched step enters once those before it are peeled, returning
/// count partitions for each state: [`FAIR`] or zero if peeled, [`UNSEARCHED`] if outside the
/// searched set, else how many steps enter it yet, up to [`STUCK`].
pub(super) fn peel(graph: &StateGraph, groups: &Groups, threads: usize) -> Vec<Vec<u32>> {
	if graph.len() < PARTITION_MIN {
		vec![peel_atomic(graph, groups, threads)]
	} else {
		peel_partitioned(graph, groups, threads)
	}
}

/// Single-`Crew` atomic peeling for graphs whose `counts` array fits in L3 cache.
fn peel_atomic(graph: &StateGraph, groups: &Groups, threads: usize) -> Vec<u32> {
	const INIT: usize = 0;
	const INDEG: usize = 1;
	const FIRST: usize = 2;
	const FLOOD: usize = 3;

	let len = graph.len();
	let workers = threads.min(len.div_ceil(BLOCK)).max(1);
	let searched = |s: u32| groups[s as usize] == Some(Id::new(SEARCHED));
	let counts: Vec<AtomicU32> = (0..len).map(|_| AtomicU32::new(UNSEARCHED)).collect();

	let crew = Crew::new(workers);
	let phase = AtomicUsize::new(INIT);
	let active = AtomicUsize::new(workers);
	let cursor = AtomicUsize::new(0);
	let current: Mutex<Option<Arc<Frontier>>> = Mutex::new(None);
	let out: Vec<Mutex<Vec<u32>>> = (0..workers).map(|_| Mutex::default()).collect();
	let panic: Mutex<Option<crate::panic::Payload>> = Mutex::new(None);

	let run_worker = |index: usize, local_next: &mut Vec<u32>| {
		let result = catch_unwind(AssertUnwindSafe(|| {
			let n = active.load(Relaxed);
			match phase.load(Relaxed) {
				INIT => loop {
					let block = cursor.fetch_add(1, Relaxed);
					let start = block * BLOCK;
					if start >= len {
						break;
					}
					let end = (start + BLOCK).min(len);
					for s in start as u32..end as u32 {
						if searched(s) {
							counts[s as usize].store(0, Relaxed);
						}
					}
				},
				INDEG => loop {
					let block = cursor.fetch_add(1, Relaxed);
					let start = block * BLOCK;
					if start >= len {
						break;
					}
					let end = (start + BLOCK).min(len);
					for s in (start as u32..end as u32).filter(|&s| searched(s)) {
						for e in graph.out(s) {
							let c = &counts[graph.to(e) as usize];
							if c.load(Relaxed) < STUCK {
								c.fetch_add(1, Relaxed);
							}
						}
					}
				},
				FIRST => {
					local_next.clear();
					loop {
						let block = cursor.fetch_add(1, Relaxed);
						let start = block * BLOCK;
						if start >= len {
							break;
						}
						let end = (start + BLOCK).min(len);
						for s in start as u32..end as u32 {
							if counts[s as usize].load(Relaxed) == 0 {
								if alone(graph, s) {
									counts[s as usize].store(FAIR, Relaxed);
								}
								local_next.push(s);
							}
						}
					}
					std::mem::swap(local_next, &mut *lock(&out[index]));
				}
				FLOOD => {
					let frontier = lock(&current).clone().expect("frontier published");
					let total = frontier.len();
					local_next.clear();
					loop {
						let block = cursor.fetch_add(1, Relaxed);
						let start = block * BLOCK;
						if start >= total {
							break;
						}
						let end = (start + BLOCK).min(total);
						frontier.visit_range(start, end, local_next, |s, next| {
							for e in graph.out(s) {
								let to = graph.to(e);
								let c = &counts[to as usize];
								if c.load(Relaxed) < STUCK && c.fetch_sub(1, Relaxed) == 1 {
									if alone(graph, to) {
										c.store(FAIR, Relaxed);
									}
									next.push(to);
								}
							}
						});
					}
					drop(frontier);
					std::mem::swap(local_next, &mut *lock(&out[index]));
				}
				_ => {}
			}
			crew.finish(index, n);
		}));
		if let Err(payload) = result {
			lock(&panic).get_or_insert(payload);
			crew.halt();
		}
	};

	thread::scope(|scope| {
		let _halt = Halt(&crew);
		let mut leader_next = Vec::new();
		for index in 1..workers {
			let crew = &crew;
			scope.spawn(move || {
				let mut local_next = Vec::new();
				crew.work(index, || run_worker(index, &mut local_next));
			});
		}

		for next_phase in [INIT, INDEG, FIRST] {
			phase.store(next_phase, Relaxed);
			cursor.store(0, Relaxed);
			active.store(workers, Relaxed);
			crew.start(workers);
			run_worker(0, &mut leader_next);
			if crew.stopped() {
				return;
			}
		}

		let mut buckets: Vec<Vec<u32>> = (0..workers).map(|i| std::mem::take(&mut *lock(&out[i]))).collect();
		let mut spare_buckets = vec![Vec::new(); workers];
		loop {
			let frontier = Frontier::new(buckets);
			let total = frontier.len();
			if total == 0 {
				break;
			}
			let need = total.div_ceil(BLOCK).clamp(1, workers);
			if need == 1 {
				leader_next.clear();
				frontier.visit_range(0, total, &mut leader_next, |s, next| {
					for e in graph.out(s) {
						let to = graph.to(e);
						let c = &counts[to as usize];
						if c.load(Relaxed) < STUCK && c.fetch_sub(1, Relaxed) == 1 {
							if alone(graph, to) {
								c.store(FAIR, Relaxed);
							}
							next.push(to);
						}
					}
				});
				buckets = frontier.into_buckets();
				for b in &mut buckets {
					let used = b.len();
					b.clear();
					trim_bucket(b, used);
				}
				std::mem::swap(&mut buckets[0], &mut leader_next);
				continue;
			}
			for (slot, spare) in out.iter().zip(&mut spare_buckets).take(need) {
				std::mem::swap(&mut *lock(slot), spare);
			}
			phase.store(FLOOD, Relaxed);
			cursor.store(0, Relaxed);
			active.store(need, Relaxed);
			*lock(&current) = Some(Arc::new(frontier));
			crew.start(need);
			run_worker(0, &mut leader_next);
			if crew.stopped() {
				return;
			}
			let arc = lock(&current).take().expect("published frontier");
			spare_buckets = Arc::try_unwrap(arc)
				.unwrap_or_else(|_| unreachable!("workers dropped frontier"))
				.into_buckets();
			for b in &mut spare_buckets {
				let used = b.len();
				b.clear();
				trim_bucket(b, used);
			}
			buckets = (0..workers)
				.map(|i| {
					if i < need {
						std::mem::take(&mut *lock(&out[i]))
					} else {
						Vec::new()
					}
				})
				.collect();
		}
	});
	if let Some(payload) = panic.into_inner().unwrap_or_else(std::sync::PoisonError::into_inner) {
		resume_unwind(payload);
	}
	counts.into_iter().map(AtomicU32::into_inner).collect()
}

/// L2-partitioned non-atomic peeling for large graphs whose `counts` array spills L3 cache.
/// Each partition is owned exclusively by one worker during reduction, eliminating cross-core
/// atomic RMW (`lock xadd`) stalls and `groups[to]` DRAM misses.
fn peel_partitioned(graph: &StateGraph, groups: &Groups, threads: usize) -> Vec<Vec<u32>> {
	const INIT: usize = 0;
	const INDEG_SCATTER: usize = 1;
	const INDEG_REDUCE: usize = 2;
	const FIRST: usize = 3;
	const FLOOD_SCATTER: usize = 4;
	const FLOOD_REDUCE: usize = 5;

	let len = graph.len();
	let workers = threads.min(len.div_ceil(BLOCK)).max(1);
	// Choose a power-of-two partition size so `to >> shift` is one cycle and each partition fits
	// inside private L2 cache (at most 1 MiB = 262,144 u32s) with enough partitions to load-balance.
	let target_part = if cfg!(test) {
		1usize
	} else {
		(len / (workers * 2).max(1)).clamp(1 << 12, 1 << 18).next_power_of_two()
	};
	let part_shift = target_part.trailing_zeros();
	let part_len = 1usize << part_shift;
	let num_parts = len.div_ceil(part_len).max(1);

	let searched = |s: u32| groups[s as usize] == Some(Id::new(SEARCHED));
	let parts: Vec<Mutex<Vec<u32>>> = (0..num_parts).map(|_| Mutex::default()).collect();
	let worker_bins: Vec<Mutex<Vec<Vec<u32>>>> = (0..workers)
		.map(|_| Mutex::new((0..num_parts).map(|_| Vec::new()).collect()))
		.collect();
	let shared_bins: Mutex<Option<Arc<Vec<Vec<Vec<u32>>>>>> = Mutex::new(None);

	let crew = Crew::new(workers);
	let phase = AtomicUsize::new(INIT);
	let active = AtomicUsize::new(workers);
	let cursor = AtomicUsize::new(0);
	let wave_start = AtomicUsize::new(0);
	let wave_end = AtomicUsize::new(0);
	let current: Mutex<Option<Arc<Frontier>>> = Mutex::new(None);
	let out: Vec<Mutex<Vec<u32>>> = (0..workers).map(|_| Mutex::default()).collect();
	let panic: Mutex<Option<crate::panic::Payload>> = Mutex::new(None);

	let run_worker = |index: usize, local_next: &mut Vec<u32>| {
		let result = catch_unwind(AssertUnwindSafe(|| {
			let n = active.load(Relaxed);
			match phase.load(Relaxed) {
				INIT => loop {
					let p = cursor.fetch_add(1, Relaxed);
					if p >= num_parts {
						break;
					}
					let start = p << part_shift;
					let end = (start + part_len).min(len);
					let mut vec = Vec::with_capacity(end - start);
					for s in start as u32..end as u32 {
						vec.push(if searched(s) { 0 } else { UNSEARCHED });
					}
					*lock(&parts[p]) = vec;
				},
				INDEG_SCATTER => {
					let w_start = wave_start.load(Relaxed);
					let w_end = wave_end.load(Relaxed);
					let mut bins = lock(&worker_bins[index]);
					for b in bins.iter_mut() {
						b.clear();
					}
					loop {
						let block = cursor.fetch_add(1, Relaxed);
						let start = w_start + block * BLOCK;
						if start >= w_end {
							break;
						}
						let end = (start + BLOCK).min(w_end);
						for s in (start as u32..end as u32).filter(|&s| searched(s)) {
							for e in graph.out(s) {
								let to = graph.to(e);
								bins[to as usize >> part_shift].push(to);
							}
						}
					}
				}
				INDEG_REDUCE => {
					let all = lock(&shared_bins).clone().expect("bins published");
					loop {
						let p = cursor.fetch_add(1, Relaxed);
						if p >= num_parts {
							break;
						}
						let base = p << part_shift;
						let mut part = lock(&parts[p]);
						for wb in all.iter() {
							for &to in &wb[p] {
								let c = &mut part[to as usize - base];
								if *c < STUCK {
									*c += 1;
								}
							}
						}
					}
					drop(all);
				}
				FIRST => {
					local_next.clear();
					loop {
						let p = cursor.fetch_add(1, Relaxed);
						if p >= num_parts {
							break;
						}
						let base = p << part_shift;
						let mut part = lock(&parts[p]);
						for (off, c) in part.iter_mut().enumerate() {
							if *c == 0 {
								let s = (base + off) as u32;
								if alone(graph, s) {
									*c = FAIR;
								}
								local_next.push(s);
							}
						}
					}
					std::mem::swap(local_next, &mut *lock(&out[index]));
				}
				FLOOD_SCATTER => {
					let frontier = lock(&current).clone().expect("frontier published");
					let total = frontier.len();
					let mut bins = lock(&worker_bins[index]);
					for b in bins.iter_mut() {
						b.clear();
					}
					loop {
						let block = cursor.fetch_add(1, Relaxed);
						let start = block * BLOCK;
						if start >= total {
							break;
						}
						let end = (start + BLOCK).min(total);
						frontier.visit_range(start, end, local_next, |s, _| {
							for e in graph.out(s) {
								let to = graph.to(e);
								bins[to as usize >> part_shift].push(to);
							}
						});
					}
					drop(frontier);
				}
				FLOOD_REDUCE => {
					let all = lock(&shared_bins).clone().expect("bins published");
					local_next.clear();
					loop {
						let p = cursor.fetch_add(1, Relaxed);
						if p >= num_parts {
							break;
						}
						let base = p << part_shift;
						let mut part = lock(&parts[p]);
						for wb in all.iter() {
							for &to in &wb[p] {
								let c = &mut part[to as usize - base];
								if *c < STUCK {
									*c -= 1;
									if *c == 0 {
										if alone(graph, to) {
											*c = FAIR;
										}
										local_next.push(to);
									}
								}
							}
						}
					}
					drop(all);
					std::mem::swap(local_next, &mut *lock(&out[index]));
				}
				_ => {}
			}
			crew.finish(index, n);
		}));
		if let Err(payload) = result {
			lock(&panic).get_or_insert(payload);
			crew.halt();
		}
	};

	thread::scope(|scope| {
		let _halt = Halt(&crew);
		let mut leader_next = Vec::new();
		for index in 1..workers {
			let crew = &crew;
			scope.spawn(move || {
				let mut local_next = Vec::new();
				crew.work(index, || run_worker(index, &mut local_next));
			});
		}

		// Phase 0: initialize L2-sized count partitions in parallel.
		let init_n = workers.min(num_parts);
		phase.store(INIT, Relaxed);
		cursor.store(0, Relaxed);
		active.store(init_n, Relaxed);
		crew.start(init_n);
		run_worker(0, &mut leader_next);
		if crew.stopped() {
			return;
		}

		// Phase 1: count in-degrees in bounded-memory waves (at most 1M states per wave).
		const WAVE: usize = if cfg!(test) { 4 } else { 1 << 20 };
		let mut w_start = 0;
		while w_start < len {
			let w_end = (w_start + WAVE).min(len);
			wave_start.store(w_start, Relaxed);
			wave_end.store(w_end, Relaxed);
			phase.store(INDEG_SCATTER, Relaxed);
			cursor.store(0, Relaxed);
			active.store(workers, Relaxed);
			crew.start(workers);
			run_worker(0, &mut leader_next);
			if crew.stopped() {
				return;
			}
			let gathered: Vec<Vec<Vec<u32>>> = worker_bins.iter().map(|m| std::mem::take(&mut *lock(m))).collect();
			*lock(&shared_bins) = Some(Arc::new(gathered));
			phase.store(INDEG_REDUCE, Relaxed);
			cursor.store(0, Relaxed);
			active.store(init_n, Relaxed);
			crew.start(init_n);
			run_worker(0, &mut leader_next);
			if crew.stopped() {
				return;
			}
			let arc = lock(&shared_bins).take().expect("published bins");
			let recycled = Arc::try_unwrap(arc).unwrap_or_else(|_| unreachable!("workers dropped bins"));
			for (slot, bins) in worker_bins.iter().zip(recycled) {
				*lock(slot) = bins;
			}
			w_start = w_end;
		}

		// Phase 2: collect initial zero-indegree searched states.
		phase.store(FIRST, Relaxed);
		cursor.store(0, Relaxed);
		active.store(init_n, Relaxed);
		crew.start(init_n);
		run_worker(0, &mut leader_next);
		if crew.stopped() {
			return;
		}

		// Phase 3: level-by-level peeling with L2-resident non-atomic reductions.
		let mut buckets: Vec<Vec<u32>> = (0..workers)
			.map(|i| {
				if i < init_n {
					std::mem::take(&mut *lock(&out[i]))
				} else {
					Vec::new()
				}
			})
			.collect();
		let mut spare_buckets = vec![Vec::new(); workers];
		loop {
			let frontier = Frontier::new(buckets);
			let total = frontier.len();
			if total == 0 {
				break;
			}
			let need = total.div_ceil(BLOCK).clamp(1, workers);
			if need == 1 {
				leader_next.clear();
				frontier.visit_range(0, total, &mut leader_next, |s, next| {
					for e in graph.out(s) {
						let to = graph.to(e);
						let p = to as usize >> part_shift;
						let off = to as usize - (p << part_shift);
						let mut part = lock(&parts[p]);
						let c = &mut part[off];
						if *c < STUCK {
							*c -= 1;
							if *c == 0 {
								if alone(graph, to) {
									*c = FAIR;
								}
								next.push(to);
							}
						}
					}
				});
				buckets = frontier.into_buckets();
				for b in &mut buckets {
					let used = b.len();
					b.clear();
					trim_bucket(b, used);
				}
				std::mem::swap(&mut buckets[0], &mut leader_next);
				continue;
			}
			phase.store(FLOOD_SCATTER, Relaxed);
			cursor.store(0, Relaxed);
			active.store(need, Relaxed);
			*lock(&current) = Some(Arc::new(frontier));
			crew.start(need);
			run_worker(0, &mut leader_next);
			if crew.stopped() {
				return;
			}
			let arc = lock(&current).take().expect("published frontier");
			spare_buckets = Arc::try_unwrap(arc)
				.unwrap_or_else(|_| unreachable!("workers dropped frontier"))
				.into_buckets();
			for b in &mut spare_buckets {
				let used = b.len();
				b.clear();
				trim_bucket(b, used);
			}
			let gathered: Vec<Vec<Vec<u32>>> = (0..need).map(|i| std::mem::take(&mut *lock(&worker_bins[i]))).collect();
			*lock(&shared_bins) = Some(Arc::new(gathered));
			let reduce_n = workers.min(num_parts);
			for (slot, spare) in out.iter().zip(&mut spare_buckets).take(reduce_n) {
				std::mem::swap(&mut *lock(slot), spare);
			}
			phase.store(FLOOD_REDUCE, Relaxed);
			cursor.store(0, Relaxed);
			active.store(reduce_n, Relaxed);
			crew.start(reduce_n);
			run_worker(0, &mut leader_next);
			if crew.stopped() {
				return;
			}
			let arc = lock(&shared_bins).take().expect("published bins");
			let mut recycled = Arc::try_unwrap(arc).unwrap_or_else(|_| unreachable!("workers dropped bins"));
			for (slot, mut bins) in worker_bins.iter().zip(recycled.drain(..)) {
				for b in &mut bins {
					let used = b.len();
					b.clear();
					trim_bucket(b, used);
				}
				*lock(slot) = bins;
			}
			buckets = (0..workers)
				.map(|i| {
					if i < reduce_n {
						std::mem::take(&mut *lock(&out[i]))
					} else {
						Vec::new()
					}
				})
				.collect();
		}
	});
	if let Some(payload) = panic.into_inner().unwrap_or_else(std::sync::PoisonError::into_inner) {
		resume_unwind(payload);
	}
	parts
		.into_iter()
		.map(|p| p.into_inner().unwrap_or_else(std::sync::PoisonError::into_inner))
		.collect()
}

/// Whether a component of `state` alone, that no step leads back into, is fair: it enables no class.
fn alone(graph: &StateGraph, state: u32) -> bool {
	graph.out(state).all(|e| !graph.has_classes(e))
}

struct Split<'g> {
	graph: &'g StateGraph,
	groups: &'g mut Groups,
	/// The last group made. A split drops a state from every later component, so there are at
	/// most as many components as states, and each takes a group.
	last: u32,
	threads: usize,
	/// Precomputed `(strong_mask, label_masks)` when there are at most 64 fairness classes.
	masks: Option<(u64, Vec<u64>)>,
	tally: Tally,
}

impl Split<'_> {
	fn fresh(&mut self) -> Id {
		self.last += 1;
		Id::new(self.last)
	}

	/// Settle a component of one state that no step leads back into.
	fn alone(&mut self, state: u32) {
		let fair = alone(self.graph, state);
		self.groups[state as usize] = fair.then(|| self.fresh());
	}

	fn searched(&self, state: u32) -> bool {
		self.groups[state as usize] == Some(Id::new(SEARCHED))
	}

	/// Settle the states [`peel`] left `parts` of, in index order so that no schedule shows,
	/// returning how many are left to search.
	fn number(&mut self, parts: &[Vec<u32>]) -> usize {
		let mut left = 0;
		let mut s = 0usize;
		for part in parts {
			for &count in part {
				if count != UNSEARCHED {
					match count {
						FAIR => self.groups[s] = Some(self.fresh()),
						0 => self.groups[s] = None,
						_ => left += 1,
					}
				}
				s += 1;
			}
		}
		left
	}

	/// Settle states no searched step leaves, each a component alone, returning how many are left
	/// to search. Steps mostly lead to later states, so going backward each state's successors are
	/// mostly settled before it.
	fn ends(&mut self) -> usize {
		let graph = self.graph;
		let mut left = 0;
		for s in graph.states().rev() {
			if !self.searched(s) {
				continue;
			}
			if graph.out(s).any(|e| self.searched(graph.to(e))) {
				left += 1;
			} else {
				self.alone(s);
			}
		}
		left
	}

	/// Settle, of the `left` to search, every state no searched step enters once those before it
	/// are settled, returning how many are left and what is left of the counts, to reuse.
	fn starts(&mut self, mut left: usize) -> (usize, Vec<u32>) {
		let graph = self.graph;
		// A count that saturates never reaches zero, leaving its state to Tarjan's algorithm.
		let mut counts = vec![0u32; graph.len()];
		for s in graph.states().filter(|&s| self.searched(s)) {
			for e in graph.out(s) {
				let to = graph.to(e) as usize;
				counts[to] = counts[to].saturating_add(1);
			}
		}
		let mut stack: Vec<u32> = graph
			.states()
			.filter(|&s| self.searched(s) && counts[s as usize] == 0)
			.collect();
		while let Some(s) = stack.pop() {
			self.alone(s);
			left -= 1;
			for e in graph.out(s) {
				let to = graph.to(e);
				if self.searched(to) && counts[to as usize] != u32::MAX {
					counts[to as usize] -= 1;
					if counts[to as usize] == 0 {
						stack.push(to);
					}
				}
			}
		}
		(left, counts)
	}

	/// Settle a component, or return what remains of it to split again.
	fn settle(&mut self, component: &[u32]) -> Option<Vec<u32>> {
		let graph = self.graph;
		if let &[state] = component
			&& graph.out(state).all(|e| graph.to(e) != state)
		{
			self.alone(state);
			return None;
		}
		let group = self.fresh();
		for &s in component {
			self.groups[s as usize] = Some(group);
		}
		if let Some((strong_mask, label_masks)) = &self.masks {
			return settle_small(
				graph,
				self.groups,
				component,
				group,
				*strong_mask,
				label_masks,
				self.threads,
			);
		}
		self.tally.count(graph, component, group, self.groups);
		let starved = self.tally.starve(&graph.strong, component.len());
		let rest = match starved {
			Starved::Nothing => None,
			Starved::Weak => {
				// Every subcycle starves the class too.
				for &s in component {
					self.groups[s as usize] = None;
				}
				None
			}
			Starved::Strong => {
				// No fair cycle passes a state enabling a starved strong class; split the rest.
				let starved = &self.tally.starved;
				let mut rest = Vec::new();
				for &s in component {
					if graph.out(s).any(|e| graph.classes(e).any(|c| starved[c])) {
						self.groups[s as usize] = None;
					} else {
						rest.push(s);
					}
				}
				(!rest.is_empty()).then_some(rest)
			}
		};
		self.tally.clear();
		rest
	}
}

/// Fast 64-bit bitmask fairness tally and strong-fairness pruning for graphs with at most 64
/// fairness classes, parallelizing large SCCs across `threads`.
fn settle_small(
	graph: &StateGraph,
	groups: &mut Groups,
	component: &[u32],
	group: Id,
	strong_mask: u64,
	label_masks: &[u64],
	threads: usize,
) -> Option<Vec<u32>> {
	let n_classes = graph.strong.len();
	if n_classes == 0 {
		return None;
	}
	let valid_mask = if n_classes == 64 {
		u64::MAX
	} else {
		(1u64 << n_classes) - 1
	};
	let target = Some(group);
	let scan = |slice: &[u32], groups: &Groups| -> (u64, u64, u64) {
		let mut any_en = 0u64;
		let mut all_en = !0u64;
		let mut taken = 0u64;
		for &s in slice {
			let mut state_en = 0u64;
			for e in graph.out(s) {
				let m = label_masks[graph.labels.get(e) as usize];
				if m == 0 {
					continue;
				}
				state_en |= m;
				if (m & !taken) != 0 && groups[graph.to(e) as usize] == target {
					taken |= m;
				}
			}
			any_en |= state_en;
			all_en &= state_en;
		}
		(any_en, all_en, taken)
	};
	let workers = if threads > 1 && component.len() >= BLOCK {
		threads.min(component.len().div_ceil(BLOCK))
	} else {
		1
	};
	let (any_en, all_en, taken) = if workers <= 1 {
		scan(component, groups)
	} else {
		let chunk = component.len().div_ceil(workers);
		let groups_ref: &Groups = groups;
		thread::scope(|scope| {
			let mut handles = Vec::with_capacity(workers);
			for slice in component.chunks(chunk) {
				handles.push(scope.spawn(move || scan(slice, groups_ref)));
			}
			let mut any_en = 0u64;
			let mut all_en = !0u64;
			let mut taken = 0u64;
			for h in handles {
				let (a, all, t) = h.join().unwrap_or_else(|p| resume_unwind(p));
				any_en |= a;
				all_en &= all;
				taken |= t;
			}
			(any_en, all_en, taken)
		})
	};

	let weak_mask = valid_mask & !strong_mask;
	if (all_en & !taken & weak_mask) != 0 {
		for &s in component {
			groups[s as usize] = None;
		}
		return None;
	}
	let strong_starved = any_en & !taken & strong_mask;
	if strong_starved == 0 {
		return None;
	}

	if workers <= 1 {
		let mut rest = Vec::new();
		for &s in component {
			if graph
				.out(s)
				.any(|e| (label_masks[graph.labels.get(e) as usize] & strong_starved) != 0)
			{
				groups[s as usize] = None;
			} else {
				rest.push(s);
			}
		}
		return (!rest.is_empty()).then_some(rest);
	}

	let chunk = component.len().div_ceil(workers);
	let (kept, dropped) = thread::scope(|scope| {
		let mut handles = Vec::with_capacity(workers);
		for slice in component.chunks(chunk) {
			handles.push(scope.spawn(move || {
				let mut keep = Vec::new();
				let mut drop_list = Vec::new();
				for &s in slice {
					if graph
						.out(s)
						.any(|e| (label_masks[graph.labels.get(e) as usize] & strong_starved) != 0)
					{
						drop_list.push(s);
					} else {
						keep.push(s);
					}
				}
				(keep, drop_list)
			}));
		}
		let mut kept = Vec::new();
		let mut dropped = Vec::new();
		for h in handles {
			let (k, d) = h.join().unwrap_or_else(|p| resume_unwind(p));
			kept.extend(k);
			dropped.extend(d);
		}
		(kept, dropped)
	});
	for s in dropped {
		groups[s as usize] = None;
	}
	(!kept.is_empty()).then_some(kept)
}

/// The classes a component enables but never takes inside, if one rules a fair cycle through
/// some of its states out.
enum Starved {
	Nothing,
	/// A weakly fair one, enabled in every state.
	Weak,
	/// Strongly fair ones alone, marked in [`Tally::starved`].
	Strong,
}

/// Per class, what one component's states and internal steps show.
struct Tally {
	/// States enabling it.
	enabled: Vec<usize>,
	/// Whether a step inside takes it.
	taken: Vec<bool>,
	/// The last state counted as enabling it.
	last: Vec<Option<Id>>,
	/// Whether it is strongly fair and starved.
	starved: Vec<bool>,
	/// The classes seen, to clear.
	touched: Vec<usize>,
}

impl Tally {
	fn new(classes: usize) -> Self {
		Self {
			enabled: vec![0; classes],
			taken: vec![false; classes],
			last: vec![None; classes],
			starved: vec![false; classes],
			touched: Vec::new(),
		}
	}

	fn count(&mut self, graph: &StateGraph, component: &[u32], group: Id, groups: &Groups) {
		for &s in component {
			let state = Some(Id::new(s));
			for e in graph.out(s) {
				for c in graph.classes(e) {
					if self.last[c].is_none() {
						self.touched.push(c);
					}
					if self.last[c] != state {
						self.last[c] = state;
						self.enabled[c] += 1;
					}
					if !self.taken[c] {
						self.taken[c] = groups[graph.to(e) as usize] == Some(group);
					}
				}
			}
		}
	}

	fn starve(&mut self, strong: &[bool], states: usize) -> Starved {
		let mut found = Starved::Nothing;
		for &c in &self.touched {
			if self.taken[c] {
				continue;
			}
			if strong[c] {
				self.starved[c] = true;
				found = Starved::Strong;
			} else if self.enabled[c] == states {
				return Starved::Weak;
			}
		}
		found
	}

	fn clear(&mut self) {
		for c in self.touched.drain(..) {
			self.enabled[c] = 0;
			self.taken[c] = false;
			self.last[c] = None;
			self.starved[c] = false;
		}
	}
}

/// Tarjan's strongly connected components, iteratively, over one group's states, in Pearce's
/// form: one number a state, and only finished states on the stack.
struct Tarjan {
	/// The least number, from one, of an unsettled state each opened state is known to reach;
	/// zero before it is opened.
	index: Vec<u32>,
	/// Finished states whose component is still open.
	stack: Vec<u32>,
	calls: Vec<Call>,
}

/// An open state, packed into 16 bytes so deep DFS stacks keep peak memory low.
struct Call {
	state: u32,
	/// Remaining outgoing edges, or `u16::MAX` when the state has at least `u16::MAX` edges
	/// and the end must be queried from the graph.
	left: u16,
	/// Whether it may yet be the first of its component opened.
	root: bool,
	/// Its next edge to follow.
	edge: usize,
}

impl Tarjan {
	/// Settle each component of `set`, whose states are all the ones in their group, along
	/// edges inside it, adding what to split again to `work`.
	fn run(&mut self, graph: &StateGraph, set: Vec<u32>, split: &mut Split<'_>, work: &mut Vec<Vec<u32>>) {
		let id = split.groups[set[0] as usize];
		for &s in &set {
			self.index[s as usize] = 0;
		}
		let mut opened = 0;
		for &first in &set {
			// Settled with a component already.
			if self.index[first as usize] != 0 {
				continue;
			}
			opened += 1;
			self.index[first as usize] = opened;
			let mut call = Call::new(graph, first);
			'call: loop {
				let v = call.state as usize;
				let end = if call.left == u16::MAX {
					graph.out(call.state).end
				} else {
					call.edge + usize::from(call.left)
				};
				while call.edge < end {
					let w = graph.to(call.edge);
					call.edge += 1;
					if call.left != u16::MAX {
						call.left -= 1;
					}
					// A settled component's states have left the group.
					if split.groups[w as usize] != id {
						continue;
					}
					if self.index[w as usize] == 0 {
						opened += 1;
						self.index[w as usize] = opened;
						self.calls.push(std::mem::replace(&mut call, Call::new(graph, w)));
						continue 'call;
					}
					if self.index[w as usize] < self.index[v] {
						self.index[v] = self.index[w as usize];
						call.root = false;
					}
				}
				self.stack.push(call.state);
				if call.root {
					// The component is `v` and the finished states numbered since it opened.
					let least = self.index[v];
					let below = self.stack[..self.stack.len() - 1]
						.iter()
						.rposition(|&w| self.index[w as usize] < least);
					let begin = below.map_or(0, |i| i + 1);
					work.extend(split.settle(&self.stack[begin..]));
					self.stack.truncate(begin);
				}
				let Some(mut parent) = self.calls.pop() else {
					break;
				};
				let u = parent.state as usize;
				if !call.root && self.index[v] < self.index[u] {
					self.index[u] = self.index[v];
					parent.root = false;
				}
				call = parent;
			}
		}
	}
}

impl Call {
	fn new(graph: &StateGraph, state: u32) -> Self {
		let out = graph.out(state);
		let left = u16::try_from(out.end - out.start).unwrap_or(u16::MAX);
		Self {
			state,
			left,
			root: true,
			edge: out.start,
		}
	}
}
