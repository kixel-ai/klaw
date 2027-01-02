//! Finding the first state a target is out of reach of, backward from every state it holds in.

use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::sync::atomic::Ordering::Relaxed;
use std::sync::atomic::{AtomicU64, AtomicUsize};
use std::sync::{Arc, Mutex};
use std::thread;

use super::flood::{BLOCK, Halt, flood_bounded, spreads};
use super::graph::StateGraph;
use crate::parallel::{Crew, lock};

/// Ascending per-partition reverse edge offsets: 4 bytes/state while edge counts fit in `u32`.
enum ReverseOffsets {
	Short(Vec<u32>),
	Long(Vec<usize>),
}

impl ReverseOffsets {
	#[inline]
	fn range(&self, index: usize) -> std::ops::Range<usize> {
		match self {
			Self::Short(offsets) => offsets[index] as usize..offsets[index + 1] as usize,
			Self::Long(offsets) => offsets[index]..offsets[index + 1],
		}
	}
}

struct ReversePart {
	offsets: ReverseOffsets,
	from: Vec<u32>,
}

impl ReversePart {
	#[inline]
	fn slice(&self, local: usize) -> &[u32] {
		&self.from[self.offsets.range(local)]
	}
}

/// The states each state's edges in come from, one for each edge, partitioned into L2-sized
/// blocks when built in parallel.
pub(super) struct Reverse {
	part_shift: u32,
	parts: Vec<ReversePart>,
}

impl Reverse {
	pub(super) fn new(graph: &StateGraph, threads: usize) -> Self {
		if !spreads(graph, threads) {
			return Self::serial(graph);
		}
		Self::parallel(graph, threads)
	}

	fn serial(graph: &StateGraph) -> Self {
		let len = graph.len();
		let edges = graph.to.len();
		let part = if u32::try_from(edges).is_ok() {
			// Counted two places on, so that filling moves each start to the next state's.
			let mut offsets = vec![0u32; len + 2];
			for s in graph.states() {
				for e in graph.out(s) {
					offsets[graph.to(e) as usize + 2] += 1;
				}
			}
			for i in 2..offsets.len() {
				offsets[i] += offsets[i - 1];
			}
			let mut from = vec![0u32; edges];
			for s in graph.states() {
				for e in graph.out(s) {
					let next = &mut offsets[graph.to(e) as usize + 1];
					from[*next as usize] = s;
					*next += 1;
				}
			}
			ReversePart {
				offsets: ReverseOffsets::Short(offsets),
				from,
			}
		} else {
			let mut offsets = vec![0usize; len + 2];
			for s in graph.states() {
				for e in graph.out(s) {
					offsets[graph.to(e) as usize + 2] += 1;
				}
			}
			for i in 2..offsets.len() {
				offsets[i] += offsets[i - 1];
			}
			let mut from = vec![0u32; edges];
			for s in graph.states() {
				for e in graph.out(s) {
					let next = &mut offsets[graph.to(e) as usize + 1];
					from[*next] = s;
					*next += 1;
				}
			}
			ReversePart {
				offsets: ReverseOffsets::Long(offsets),
				from,
			}
		};
		Self {
			part_shift: 0,
			parts: vec![part],
		}
	}

	fn parallel(graph: &StateGraph, threads: usize) -> Self {
		const COUNT_SCATTER: usize = 0;
		const COUNT_REDUCE: usize = 1;
		const PREFIX: usize = 2;
		const FILL_SCATTER: usize = 3;
		const FILL_REDUCE: usize = 4;

		let len = graph.len();
		let workers = threads.min(len.div_ceil(BLOCK)).max(1);
		let target_part = if cfg!(test) {
			1usize
		} else {
			(len / (workers * 2).max(1)).clamp(1 << 12, 1 << 18).next_power_of_two()
		};
		let part_shift = target_part.trailing_zeros();
		let part_len = 1usize << part_shift;
		let num_parts = len.div_ceil(part_len).max(1);
		let short = u32::try_from(graph.to.len()).is_ok();

		let parts: Vec<Mutex<ReversePart>> = (0..num_parts)
			.map(|p| {
				let start = p << part_shift;
				let count = (start + part_len).min(len) - start;
				let offsets = if short {
					ReverseOffsets::Short(vec![0u32; count + 2])
				} else {
					ReverseOffsets::Long(vec![0usize; count + 2])
				};
				Mutex::new(ReversePart {
					offsets,
					from: Vec::new(),
				})
			})
			.collect();

		let count_bins: Vec<Mutex<Vec<Vec<u32>>>> = (0..workers)
			.map(|_| Mutex::new((0..num_parts).map(|_| Vec::new()).collect()))
			.collect();
		let fill_bins: Vec<Mutex<Vec<Vec<(u32, u32)>>>> = (0..workers)
			.map(|_| Mutex::new((0..num_parts).map(|_| Vec::new()).collect()))
			.collect();
		let shared_counts: Mutex<Option<Arc<Vec<Vec<Vec<u32>>>>>> = Mutex::new(None);
		let shared_fills: Mutex<Option<Arc<Vec<Vec<Vec<(u32, u32)>>>>>> = Mutex::new(None);

		let crew = Crew::new(workers);
		let phase = AtomicUsize::new(COUNT_SCATTER);
		let active = AtomicUsize::new(workers);
		let cursor = AtomicUsize::new(0);
		let wave_start = AtomicUsize::new(0);
		let wave_end = AtomicUsize::new(0);
		let panic: Mutex<Option<crate::panic::Payload>> = Mutex::new(None);

		let run_worker = |index: usize| {
			let result = catch_unwind(AssertUnwindSafe(|| {
				let n = active.load(Relaxed);
				match phase.load(Relaxed) {
					COUNT_SCATTER => {
						let w_start = wave_start.load(Relaxed);
						let w_end = wave_end.load(Relaxed);
						let mut bins = lock(&count_bins[index]);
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
							for s in start as u32..end as u32 {
								for e in graph.out(s) {
									let to = graph.to(e);
									bins[to as usize >> part_shift].push(to);
								}
							}
						}
					}
					COUNT_REDUCE => {
						let all = lock(&shared_counts).clone().expect("count bins published");
						loop {
							let p = cursor.fetch_add(1, Relaxed);
							if p >= num_parts {
								break;
							}
							let base = p << part_shift;
							let mut part = lock(&parts[p]);
							match &mut part.offsets {
								ReverseOffsets::Short(offsets) => {
									for wb in all.iter() {
										for &to in &wb[p] {
											offsets[to as usize - base + 2] += 1;
										}
									}
								}
								ReverseOffsets::Long(offsets) => {
									for wb in all.iter() {
										for &to in &wb[p] {
											offsets[to as usize - base + 2] += 1;
										}
									}
								}
							}
						}
						drop(all);
					}
					PREFIX => loop {
						let p = cursor.fetch_add(1, Relaxed);
						if p >= num_parts {
							break;
						}
						let mut part = lock(&parts[p]);
						let total = match &mut part.offsets {
							ReverseOffsets::Short(offsets) => {
								for i in 2..offsets.len() {
									offsets[i] += offsets[i - 1];
								}
								*offsets.last().expect("offsets non-empty") as usize
							}
							ReverseOffsets::Long(offsets) => {
								for i in 2..offsets.len() {
									offsets[i] += offsets[i - 1];
								}
								*offsets.last().expect("offsets non-empty")
							}
						};
						part.from = vec![0u32; total];
					},
					FILL_SCATTER => {
						let w_start = wave_start.load(Relaxed);
						let w_end = wave_end.load(Relaxed);
						let mut bins = lock(&fill_bins[index]);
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
							for s in start as u32..end as u32 {
								for e in graph.out(s) {
									let to = graph.to(e);
									bins[to as usize >> part_shift].push((to, s));
								}
							}
						}
					}
					FILL_REDUCE => {
						let all = lock(&shared_fills).clone().expect("fill bins published");
						loop {
							let p = cursor.fetch_add(1, Relaxed);
							if p >= num_parts {
								break;
							}
							let base = p << part_shift;
							let mut part = lock(&parts[p]);
							let ReversePart { offsets, from } = &mut *part;
							match offsets {
								ReverseOffsets::Short(offsets) => {
									for wb in all.iter() {
										for &(to, s) in &wb[p] {
											let next = &mut offsets[to as usize - base + 1];
											from[*next as usize] = s;
											*next += 1;
										}
									}
								}
								ReverseOffsets::Long(offsets) => {
									for wb in all.iter() {
										for &(to, s) in &wb[p] {
											let next = &mut offsets[to as usize - base + 1];
											from[*next] = s;
											*next += 1;
										}
									}
								}
							}
						}
						drop(all);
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

		let part_workers = workers.min(num_parts);
		const WAVE: usize = if cfg!(test) { 4 } else { 1 << 20 };

		thread::scope(|scope| {
			let _halt = Halt(&crew);
			for index in 1..workers {
				let crew = &crew;
				scope.spawn(move || {
					crew.work(index, || run_worker(index));
				});
			}

			// Pass 1: count in-degrees per L2-sized target partition in bounded waves.
			let mut w_start = 0;
			while w_start < len {
				let w_end = (w_start + WAVE).min(len);
				wave_start.store(w_start, Relaxed);
				wave_end.store(w_end, Relaxed);
				phase.store(COUNT_SCATTER, Relaxed);
				cursor.store(0, Relaxed);
				active.store(workers, Relaxed);
				crew.start(workers);
				run_worker(0);
				if crew.stopped() {
					return;
				}
				let gathered: Vec<Vec<Vec<u32>>> = count_bins.iter().map(|m| std::mem::take(&mut *lock(m))).collect();
				*lock(&shared_counts) = Some(Arc::new(gathered));
				phase.store(COUNT_REDUCE, Relaxed);
				cursor.store(0, Relaxed);
				active.store(part_workers, Relaxed);
				crew.start(part_workers);
				run_worker(0);
				if crew.stopped() {
					return;
				}
				let arc = lock(&shared_counts).take().expect("count bins");
				let recycled = Arc::try_unwrap(arc).unwrap_or_else(|_| unreachable!("workers dropped count bins"));
				for (slot, bins) in count_bins.iter().zip(recycled) {
					*lock(slot) = bins;
				}
				w_start = w_end;
			}
			// Release count bins before allocating `from` arrays.
			for slot in &count_bins {
				*lock(slot) = Vec::new();
			}

			// Prefix sums and per-partition `from` allocation.
			phase.store(PREFIX, Relaxed);
			cursor.store(0, Relaxed);
			active.store(part_workers, Relaxed);
			crew.start(part_workers);
			run_worker(0);
			if crew.stopped() {
				return;
			}

			// Pass 2: scatter (to, from) pairs into each partition's `from` slice.
			let mut w_start = 0;
			while w_start < len {
				let w_end = (w_start + WAVE).min(len);
				wave_start.store(w_start, Relaxed);
				wave_end.store(w_end, Relaxed);
				phase.store(FILL_SCATTER, Relaxed);
				cursor.store(0, Relaxed);
				active.store(workers, Relaxed);
				crew.start(workers);
				run_worker(0);
				if crew.stopped() {
					return;
				}
				let gathered: Vec<Vec<Vec<(u32, u32)>>> =
					fill_bins.iter().map(|m| std::mem::take(&mut *lock(m))).collect();
				*lock(&shared_fills) = Some(Arc::new(gathered));
				phase.store(FILL_REDUCE, Relaxed);
				cursor.store(0, Relaxed);
				active.store(part_workers, Relaxed);
				crew.start(part_workers);
				run_worker(0);
				if crew.stopped() {
					return;
				}
				let arc = lock(&shared_fills).take().expect("fill bins");
				let recycled = Arc::try_unwrap(arc).unwrap_or_else(|_| unreachable!("workers dropped fill bins"));
				for (slot, bins) in fill_bins.iter().zip(recycled) {
					*lock(slot) = bins;
				}
				w_start = w_end;
			}
		});

		if let Some(payload) = panic.into_inner().unwrap_or_else(std::sync::PoisonError::into_inner) {
			resume_unwind(payload);
		}
		let parts = parts
			.into_iter()
			.map(|p| p.into_inner().unwrap_or_else(std::sync::PoisonError::into_inner))
			.collect();
		Self { part_shift, parts }
	}

	#[inline]
	pub(super) fn into(&self, state: u32) -> &[u32] {
		if self.parts.len() == 1 {
			return self.parts[0].slice(state as usize);
		}
		let s = state as usize;
		let p = s >> self.part_shift;
		self.parts[p].slice(s - (p << self.part_shift))
	}
}

/// The first state, and so a nearest to the initial one, that the first predicate of `property`
/// holds in and from which no path, of at most `steps` steps if bounded, reaches one its second
/// holds in. `reverse` is asked for only if some state must search for its target.
pub(super) fn wedged<'r>(
	graph: &StateGraph,
	property: usize,
	steps: Option<usize>,
	threads: usize,
	reverse: impl FnOnce() -> &'r Reverse,
) -> Option<u32> {
	let mark = |s: u32| graph.marks[property].get(s as usize);
	graph.states().find(|&s| mark(s) == 1)?;

	let len = graph.len();
	let words = len.div_ceil(64);
	if spreads(graph, threads) {
		let reaches: Vec<AtomicU64> = (0..words).map(|_| AtomicU64::new(0)).collect();
		let workers = threads.min(words.div_ceil(64)).max(1);
		let level = if workers <= 1 {
			let mut level = Vec::new();
			for wi in 0..words {
				let base = wi << 6;
				let end = (base + 64).min(len);
				let mut mask = 0u64;
				for s in base..end {
					if mark(s as u32) & 2 != 0 {
						mask |= 1u64 << (s - base);
						level.push(s as u32);
					}
				}
				if mask != 0 {
					reaches[wi].store(mask, Relaxed);
				}
			}
			level
		} else {
			let chunk_words = words.div_ceil(workers);
			let parts = thread::scope(|scope| {
				let reaches = &reaches;
				let mut handles = Vec::with_capacity(workers);
				for w in 0..workers {
					let w_start = (w * chunk_words).min(words);
					let w_end = (w_start + chunk_words).min(words);
					handles.push(scope.spawn(move || {
						let mut local = Vec::new();
						for wi in w_start..w_end {
							let base = wi << 6;
							let end = (base + 64).min(len);
							let mut mask = 0u64;
							for s in base..end {
								if mark(s as u32) & 2 != 0 {
									mask |= 1u64 << (s - base);
									local.push(s as u32);
								}
							}
							if mask != 0 {
								reaches[wi].store(mask, Relaxed);
							}
						}
						local
					}));
				}
				let mut all = Vec::new();
				for h in handles {
					all.extend(h.join().unwrap_or_else(|p| resume_unwind(p)));
				}
				all
			});
			parts
		};
		if !level.is_empty() && steps != Some(0) {
			let reverse = reverse();
			let reach = |s: u32| {
				let word = &reaches[s as usize >> 6];
				let bit = 1u64 << (s & 63);
				word.load(Relaxed) & bit == 0 && word.fetch_or(bit, Relaxed) & bit == 0
			};
			flood_bounded(threads, level, steps, |s, next| {
				for &from in reverse.into(s) {
					if reach(from) {
						next.push(from);
					}
				}
			});
		}
		for (wi, word) in reaches.iter().enumerate() {
			let w = word.load(Relaxed);
			if w == u64::MAX {
				continue;
			}
			let base = wi << 6;
			let end = (base + 64).min(len);
			let mut missing = !w;
			while missing != 0 {
				let bit = missing.trailing_zeros() as usize;
				let s = base + bit;
				if s >= end {
					break;
				}
				if mark(s as u32) & 1 == 1 {
					return Some(s as u32);
				}
				missing &= missing - 1;
			}
		}
		return None;
	}

	let mut reaches = vec![0u64; words];
	let mut level = Vec::new();
	for wi in 0..words {
		let base = wi << 6;
		let end = (base + 64).min(len);
		let mut mask = 0u64;
		for s in base..end {
			if mark(s as u32) & 2 != 0 {
				mask |= 1u64 << (s - base);
				level.push(s as u32);
			}
		}
		reaches[wi] = mask;
	}
	let mut taken = 0;
	if !level.is_empty() && steps != Some(0) {
		let reverse = reverse();
		let mut next = Vec::new();
		while !level.is_empty() && steps != Some(taken) {
			next.clear();
			for &s in &level {
				for &from in reverse.into(s) {
					let word = &mut reaches[from as usize >> 6];
					let bit = 1u64 << (from & 63);
					if *word & bit == 0 {
						*word |= bit;
						next.push(from);
					}
				}
			}
			std::mem::swap(&mut level, &mut next);
			taken += 1;
		}
	}
	for (wi, &w) in reaches.iter().enumerate() {
		if w == u64::MAX {
			continue;
		}
		let base = wi << 6;
		let end = (base + 64).min(len);
		let mut missing = !w;
		while missing != 0 {
			let bit = missing.trailing_zeros() as usize;
			let s = base + bit;
			if s >= end {
				break;
			}
			if mark(s as u32) & 1 == 1 {
				return Some(s as u32);
			}
			missing &= missing - 1;
		}
	}
	None
}
