//! Going through a state graph on several threads, where what is found depends on no order.
//!
//! Multi-level floods reuse a single [`Crew`] worker pool across all levels instead of spawning
//! fresh OS threads per level, and double-buffer per-worker frontier buckets to avoid serial
//! concatenation.

use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;

use super::graph::StateGraph;
use crate::parallel::{Crew, lock};

/// How many states a thread takes at once. A thread costs tens of microseconds to start, and a
/// state tens of nanoseconds, so fewer are not worth another. Tests spread any two.
pub(super) const BLOCK: usize = if cfg!(test) { 1 } else { 1 << 12 };

/// Halts a [`Crew`] when dropped, releasing every waiting worker even during an unwind.
pub(super) struct Halt<'a>(pub(super) &'a Crew);

impl Drop for Halt<'_> {
	fn drop(&mut self) {
		self.0.halt();
	}
}

/// Whether `graph` is worth more than one of `threads` threads.
pub(super) fn spreads(graph: &StateGraph, threads: usize) -> bool {
	threads > 1 && graph.len() >= BLOCK
}

/// Immutable per-level frontier made of non-empty worker buckets, read lock-free in parallel.
pub(super) struct Frontier {
	buckets: Vec<Vec<u32>>,
	prefix: Vec<usize>,
}

impl Frontier {
	pub(super) fn new(buckets: Vec<Vec<u32>>) -> Self {
		let mut prefix = Vec::with_capacity(buckets.len() + 1);
		let mut total = 0;
		prefix.push(0);
		for bucket in &buckets {
			total += bucket.len();
			prefix.push(total);
		}
		Self { buckets, prefix }
	}

	#[inline]
	pub(super) fn len(&self) -> usize {
		*self.prefix.last().expect("at least one prefix entry")
	}

	/// Visit the virtual slice `start..end` across buckets without flattening them.
	#[inline]
	pub(super) fn visit_range(
		&self,
		start: usize,
		end: usize,
		next: &mut Vec<u32>,
		mut visit: impl FnMut(u32, &mut Vec<u32>),
	) {
		let mut pos = start;
		let mut bi = self.prefix.partition_point(|&p| p <= pos) - 1;
		while pos < end {
			let b_start = self.prefix[bi];
			let bucket = &self.buckets[bi];
			let off = pos - b_start;
			let take = (end - pos).min(bucket.len() - off);
			for &s in &bucket[off..off + take] {
				visit(s, next);
			}
			pos += take;
			bi += 1;
		}
	}

	pub(super) fn into_buckets(self) -> Vec<Vec<u32>> {
		self.buckets
	}
}

/// Shrink an empty scratch buffer whose retained capacity far exceeds its recent usage.
#[inline]
pub(super) fn trim_bucket(bucket: &mut Vec<u32>, used: usize) {
	const KEEP: usize = 16 * 1024;
	if bucket.capacity() > KEEP && bucket.capacity() > used.saturating_mul(4) {
		*bucket = Vec::new();
	}
}

/// Visit each state of `level`, then of the level after, which is what each `visit` pushes, until
/// one is empty or `max_levels` levels have been expanded, on up to `threads` threads.
/// Returns the number of levels expanded.
pub(super) fn flood_bounded(
	threads: usize,
	mut level: Vec<u32>,
	max_levels: Option<usize>,
	visit: impl Fn(u32, &mut Vec<u32>) + Sync,
) -> usize {
	if level.is_empty() || max_levels == Some(0) {
		return 0;
	}
	if threads <= 1 {
		let mut next = Vec::new();
		let mut taken = 0;
		while !level.is_empty() && max_levels != Some(taken) {
			next.clear();
			for &s in &level {
				visit(s, &mut next);
			}
			std::mem::swap(&mut level, &mut next);
			taken += 1;
		}
		return taken;
	}

	let crew = Crew::new(threads);
	let current: Mutex<Option<Arc<Frontier>>> = Mutex::new(None);
	let out: Vec<Mutex<Vec<u32>>> = (0..threads).map(|_| Mutex::default()).collect();
	let cursor = AtomicUsize::new(0);
	let active = AtomicUsize::new(1);
	let panic: Mutex<Option<crate::panic::Payload>> = Mutex::new(None);

	let run_worker = |index: usize, local_next: &mut Vec<u32>| {
		let result = catch_unwind(AssertUnwindSafe(|| {
			let n = active.load(Ordering::Relaxed);
			let frontier = lock(&current).clone().expect("frontier published before start");
			let total = frontier.len();
			local_next.clear();
			loop {
				let block = cursor.fetch_add(1, Ordering::Relaxed);
				let start = block * BLOCK;
				if start >= total {
					break;
				}
				let end = (start + BLOCK).min(total);
				frontier.visit_range(start, end, local_next, &visit);
			}
			// Drop the shared Arc before finish() so leader's Arc::try_unwrap succeeds.
			drop(frontier);
			std::mem::swap(local_next, &mut *lock(&out[index]));
			crew.finish(index, n);
		}));
		if let Err(payload) = result {
			lock(&panic).get_or_insert(payload);
			crew.halt();
		}
	};

	let mut buckets = vec![Vec::new(); threads];
	buckets[0] = level;
	let mut spare_buckets = vec![Vec::new(); threads];
	let mut taken = 0;

	thread::scope(|scope| {
		let _halt = Halt(&crew);
		let mut spawned = 1usize;
		let mut leader_next = Vec::new();
		while max_levels != Some(taken) {
			let frontier = Frontier::new(buckets);
			let total = frontier.len();
			if total == 0 {
				break;
			}
			let need = total.div_ceil(BLOCK).clamp(1, threads);
			if need == 1 {
				// Tiny level: run inline on leader without waking any workers.
				leader_next.clear();
				frontier.visit_range(0, total, &mut leader_next, &visit);
				buckets = frontier.into_buckets();
				for b in &mut buckets {
					let used = b.len();
					b.clear();
					trim_bucket(b, used);
				}
				std::mem::swap(&mut buckets[0], &mut leader_next);
				taken += 1;
				continue;
			}
			while spawned < need {
				let index = spawned;
				spawned += 1;
				let crew = &crew;
				scope.spawn(move || {
					let mut local_next = Vec::new();
					crew.work(index, || run_worker(index, &mut local_next));
				});
			}
			// Give workers back their cleared spare buckets to reuse capacity.
			for (slot, spare) in out.iter().zip(&mut spare_buckets).take(need) {
				std::mem::swap(&mut *lock(slot), spare);
			}
			cursor.store(0, Ordering::Relaxed);
			active.store(need, Ordering::Relaxed);
			*lock(&current) = Some(Arc::new(frontier));
			crew.start(need);
			run_worker(0, &mut leader_next);
			if crew.stopped() {
				break;
			}
			let arc = lock(&current).take().expect("published frontier");
			spare_buckets = Arc::try_unwrap(arc)
				.unwrap_or_else(|_| unreachable!("all active workers dropped their Arc before finish"))
				.into_buckets();
			for b in &mut spare_buckets {
				let used = b.len();
				b.clear();
				trim_bucket(b, used);
			}
			buckets = (0..threads)
				.map(|i| {
					if i < need {
						std::mem::take(&mut *lock(&out[i]))
					} else {
						Vec::new()
					}
				})
				.collect();
			taken += 1;
		}
	});
	if let Some(payload) = panic.into_inner().unwrap_or_else(std::sync::PoisonError::into_inner) {
		resume_unwind(payload);
	}
	taken
}

/// Visit each state of `level`, then of the level after, which is what each `visit` pushes, until
/// one is empty, on up to `threads` threads.
pub(super) fn flood(threads: usize, level: Vec<u32>, visit: impl Fn(u32, &mut Vec<u32>) + Sync) {
	flood_bounded(threads, level, None, visit);
}
