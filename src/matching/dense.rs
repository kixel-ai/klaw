//! Numbered 128-bit fingerprint tables backed by 64-byte single-cache-line buckets.
//!
//! Each bucket packs 3 × 128-bit fingerprints (48 B), 3 × 32-bit state indices (12 B), and
//! 3 × 10-bit worker tags (4 B) into exactly one 64-byte cache line.

use super::{
	EMPTY, Note, Number, SERIAL_BATCH, Set, Shards, bucket_limit, buckets_for, fast_range, next_buckets, shard,
};
use crate::hash::Fingerprint;

/// Three 128-bit fingerprints with their 32-bit indices and 10-bit worker tags in one cache line.
#[repr(align(64))]
#[derive(Clone, Copy, Default)]
struct NumberedBucket {
	prints: [Fingerprint; 3],
	indices: [u32; 3],
	/// Three 10-bit worker lanes (bits `0..10`, `10..20`, `20..30`). Finalized states and worker 0
	/// store `0`. `OVERFLOW_WORKER` (`1023`) indicates a worker id stored in `overflow_workers`.
	workers: u32,
}

const _: () = assert!(size_of::<NumberedBucket>() == 64 && align_of::<NumberedBucket>() == 64);

const WORKER_MASK: u32 = 0x3ff;
const OVERFLOW_WORKER: u32 = WORKER_MASK;

#[inline(always)]
fn get_worker(packed: u32, slot: usize) -> u32 {
	(packed >> (slot * 10)) & WORKER_MASK
}

#[inline(always)]
fn set_worker(packed: &mut u32, slot: usize, worker: u32) {
	let shift = slot * 10;
	*packed = (*packed & !(WORKER_MASK << shift)) | ((worker & WORKER_MASK) << shift);
}

#[inline(always)]
fn pack_loc(bucket: usize, slot: usize) -> u32 {
	((bucket as u32) << 2) | (slot as u32)
}

/// One shard of a parallel numbered visited table (`Visited<Number>`).
///
/// Eliminates the 4-byte `worker` padding per finalized state: finalized states (`worker == 0`)
/// pay only 20 payload bytes inside 64-byte buckets, while unresolved non-zero worker entries from
/// the current BFS level are tracked in `pending` and resolved in O(level) at the barrier.
#[derive(Default)]
pub(crate) struct Dense {
	buckets: Box<[NumberedBucket]>,
	len: u32,
	limit: u32,
	zero: Option<Number>,
	/// Locations `(bucket << 2 | slot)` with `worker != 0` inserted during the current level.
	pending: Vec<u32>,
	/// Cold fallback for worker IDs `>= 1023` (never allocated during normal `<= 1023`-thread runs).
	overflow_workers: Vec<(u32, u32)>,
}

impl Dense {
	#[inline]
	fn read_number(&self, bucket: usize, slot: usize) -> Number {
		let b = &self.buckets[bucket];
		let packed = get_worker(b.workers, slot);
		let worker = if packed == OVERFLOW_WORKER {
			let loc = pack_loc(bucket, slot);
			self.overflow_workers
				.iter()
				.find_map(|&(l, w)| (l == loc).then_some(w))
				.expect("overflow worker entry")
		} else {
			packed
		};
		Number {
			index: b.indices[slot],
			worker,
		}
	}

	#[inline]
	fn write_slot(&mut self, bucket: usize, slot: usize, print: Fingerprint, note: Number) {
		let b = &mut self.buckets[bucket];
		b.prints[slot] = print;
		b.indices[slot] = note.index;
		if note.worker != 0 {
			let loc = pack_loc(bucket, slot);
			if note.worker < OVERFLOW_WORKER {
				set_worker(&mut b.workers, slot, note.worker);
			} else {
				set_worker(&mut b.workers, slot, OVERFLOW_WORKER);
				self.overflow_workers.push((loc, note.worker));
			}
			self.pending.push(loc);
		}
	}

	#[cold]
	#[inline(never)]
	fn grow(&mut self) {
		let new_n = next_buckets(self.buckets.len());
		let mut next = vec![NumberedBucket::default(); new_n].into_boxed_slice();
		let old_overflow = std::mem::take(&mut self.overflow_workers);
		let had_pending = !self.pending.is_empty();
		self.pending.clear();
		for (old_bucket_idx, bucket) in self.buckets.iter().enumerate() {
			for slot in 0..3 {
				let fp = bucket.prints[slot];
				if fp == EMPTY {
					break;
				}
				let index = bucket.indices[slot];
				let packed = get_worker(bucket.workers, slot);
				let worker = if packed == OVERFLOW_WORKER {
					let old_loc = pack_loc(old_bucket_idx, slot);
					old_overflow
						.iter()
						.find_map(|&(l, w)| (l == old_loc).then_some(w))
						.expect("overflow worker entry")
				} else {
					packed
				};
				let mut idx = fast_range(fp[0], new_n);
				loop {
					let dst = &mut next[idx];
					if dst.prints[2] == EMPTY {
						let dst_slot = if dst.prints[0] == EMPTY {
							0
						} else if dst.prints[1] == EMPTY {
							1
						} else {
							2
						};
						dst.prints[dst_slot] = fp;
						dst.indices[dst_slot] = index;
						if worker != 0 {
							let loc = pack_loc(idx, dst_slot);
							if worker < OVERFLOW_WORKER {
								set_worker(&mut dst.workers, dst_slot, worker);
							} else {
								set_worker(&mut dst.workers, dst_slot, OVERFLOW_WORKER);
								self.overflow_workers.push((loc, worker));
							}
							if had_pending {
								self.pending.push(loc);
							}
						}
						break;
					}
					idx += 1;
					if idx == new_n {
						idx = 0;
					}
				}
			}
		}
		self.buckets = next;
		self.limit = bucket_limit::<3>(new_n);
	}

	#[cold]
	#[inline(never)]
	fn grow_and_insert(&mut self, print: Fingerprint, note: Number) {
		self.grow();
		let n = self.buckets.len();
		let mut idx = fast_range(print[0], n);
		loop {
			let b = &self.buckets[idx];
			if b.prints[2] == EMPTY {
				let slot = if b.prints[0] == EMPTY {
					0
				} else if b.prints[1] == EMPTY {
					1
				} else {
					2
				};
				self.write_slot(idx, slot, print, note);
				self.len += 1;
				return;
			}
			idx += 1;
			if idx == n {
				idx = 0;
			}
		}
	}

	pub(super) fn into_chunks(self) -> Vec<Vec<(Fingerprint, Number)>> {
		let total = self.len as usize + usize::from(self.zero.is_some());
		if total == 0 {
			return Vec::new();
		}
		let mut out = Vec::with_capacity(total);
		if let Some(num) = self.zero {
			out.push((EMPTY, num));
		}
		for (bucket_idx, bucket) in self.buckets.iter().enumerate() {
			for slot in 0..3 {
				let fp = bucket.prints[slot];
				if fp == EMPTY {
					break;
				}
				let packed = get_worker(bucket.workers, slot);
				let worker = if packed == OVERFLOW_WORKER {
					let loc = pack_loc(bucket_idx, slot);
					self.overflow_workers
						.iter()
						.find_map(|&(l, w)| (l == loc).then_some(w))
						.expect("overflow worker entry")
				} else {
					packed
				};
				out.push((
					fp,
					Number {
						index: bucket.indices[slot],
						worker,
					},
				));
			}
		}
		vec![out]
	}
}

impl Set for Dense {
	type Note = Number;

	fn with_capacity(capacity: usize) -> Self {
		let buckets = buckets_for::<3>(capacity);
		if buckets == 0 {
			Self::default()
		} else {
			Self {
				buckets: vec![NumberedBucket::default(); buckets].into_boxed_slice(),
				len: 0,
				limit: bucket_limit::<3>(buckets),
				zero: None,
				pending: Vec::new(),
				overflow_workers: Vec::new(),
			}
		}
	}

	#[inline]
	fn note(&mut self, print: Fingerprint, note: Number) -> Result<(), Number> {
		if print == EMPTY {
			return match self.zero {
				Some(existing) => Err(existing),
				None => {
					self.zero = Some(note);
					Ok(())
				}
			};
		}
		let n = self.buckets.len();
		if n == 0 {
			self.grow_and_insert(print, note);
			return Ok(());
		}
		let p0 = print[0];
		let mut idx = fast_range(p0, n);
		loop {
			let b = &self.buckets[idx];
			if (b.prints[0][0] == p0) | (b.prints[1][0] == p0) | (b.prints[2][0] == p0) {
				let hit = u32::from(b.prints[0] == print)
					| (u32::from(b.prints[1] == print) << 1)
					| (u32::from(b.prints[2] == print) << 2);
				if hit != 0 {
					return Err(self.read_number(idx, hit.trailing_zeros() as usize));
				}
			}
			if b.prints[2] == EMPTY {
				if self.len >= self.limit {
					self.grow_and_insert(print, note);
					return Ok(());
				}
				let slot = if b.prints[0] == EMPTY {
					0
				} else if b.prints[1] == EMPTY {
					1
				} else {
					2
				};
				self.write_slot(idx, slot, print, note);
				self.len += 1;
				return Ok(());
			}
			idx += 1;
			if idx == n {
				idx = 0;
			}
		}
	}

	#[inline]
	fn find(&self, print: Fingerprint) -> Option<Number> {
		if print == EMPTY {
			return self.zero;
		}
		let n = self.buckets.len();
		if n == 0 {
			return None;
		}
		let p0 = print[0];
		let mut idx = fast_range(p0, n);
		loop {
			let b = &self.buckets[idx];
			if (b.prints[0][0] == p0) | (b.prints[1][0] == p0) | (b.prints[2][0] == p0) {
				let hit = u32::from(b.prints[0] == print)
					| (u32::from(b.prints[1] == print) << 1)
					| (u32::from(b.prints[2] == print) << 2);
				if hit != 0 {
					return Some(self.read_number(idx, hit.trailing_zeros() as usize));
				}
			}
			if b.prints[2] == EMPTY {
				return None;
			}
			idx += 1;
			if idx == n {
				idx = 0;
			}
		}
	}

	#[inline(always)]
	fn touch(&self, print: Fingerprint) -> u64 {
		let n = self.buckets.len();
		if n != 0 {
			self.buckets[fast_range(print[0], n)].prints[0][0]
		} else {
			0
		}
	}

	#[inline(always)]
	fn needs_touch(&self) -> bool {
		self.buckets.len() >= 256
	}

	/// Resolve all entries inserted with a non-zero worker offset during this level.
	fn resolve(&mut self, before: usize, offsets: &[u32]) {
		if let Some(num) = &mut self.zero
			&& (num.index as usize) >= before
		{
			*num = Number::new(0, num.resolve(offsets) as usize);
		}
		if self.pending.is_empty() {
			return;
		}
		let buckets = &mut self.buckets;
		let overflow = &mut self.overflow_workers;
		let touch = buckets.len() >= 256;
		let mut write = 0usize;
		let total = self.pending.len();
		let mut start = 0usize;
		while start < total {
			let end = (start + 32).min(total);
			if touch {
				let mut acc = 0u32;
				for &loc in &self.pending[start..end] {
					acc ^= buckets[(loc >> 2) as usize].workers;
				}
				std::hint::black_box(acc);
			}
			for pos in start..end {
				let loc = self.pending[pos];
				let bucket = (loc >> 2) as usize;
				let slot = (loc & 3) as usize;
				let b = &mut buckets[bucket];
				let index = b.indices[slot];
				if (index as usize) < before {
					self.pending[write] = loc;
					write += 1;
					continue;
				}
				let packed = get_worker(b.workers, slot);
				let worker = if packed == OVERFLOW_WORKER {
					overflow
						.iter()
						.find_map(|&(l, w)| (l == loc).then_some(w))
						.expect("overflow worker entry")
				} else {
					packed
				};
				b.indices[slot] = Number { index, worker }.resolve(offsets);
				set_worker(&mut b.workers, slot, 0);
			}
			start = end;
		}
		self.pending.truncate(write);
		if write == 0 {
			overflow.clear();
		} else if !overflow.is_empty() {
			overflow.retain(|&(loc, _)| self.pending.contains(&loc));
		}
	}
}

/// One shard of a serial [`Index`], storing `(Fingerprint, u32)` inline in 64-byte buckets.
#[derive(Default)]
struct IndexShard {
	buckets: Box<[NumberedBucket]>,
	len: u32,
	limit: u32,
}

const _: () = assert!(size_of::<IndexShard>() == 2 * size_of::<usize>() + 8);

impl IndexShard {
	fn with_capacity(capacity: usize) -> Self {
		let buckets = buckets_for::<3>(capacity);
		if buckets == 0 {
			Self::default()
		} else {
			Self {
				buckets: vec![NumberedBucket::default(); buckets].into_boxed_slice(),
				len: 0,
				limit: bucket_limit::<3>(buckets),
			}
		}
	}

	#[cold]
	#[inline(never)]
	fn grow(&mut self) {
		let new_n = next_buckets(self.buckets.len());
		let mut next = vec![NumberedBucket::default(); new_n].into_boxed_slice();
		for bucket in &self.buckets {
			for slot in 0..3 {
				let fp = bucket.prints[slot];
				if fp == EMPTY {
					break;
				}
				let index = bucket.indices[slot];
				let mut idx = fast_range(fp[0], new_n);
				loop {
					let dst = &mut next[idx];
					if dst.prints[2] == EMPTY {
						let dst_slot = if dst.prints[0] == EMPTY {
							0
						} else if dst.prints[1] == EMPTY {
							1
						} else {
							2
						};
						dst.prints[dst_slot] = fp;
						dst.indices[dst_slot] = index;
						break;
					}
					idx += 1;
					if idx == new_n {
						idx = 0;
					}
				}
			}
		}
		self.buckets = next;
		self.limit = bucket_limit::<3>(new_n);
	}

	#[cold]
	#[inline(never)]
	fn grow_and_insert(&mut self, print: Fingerprint, id: u32) {
		self.grow();
		let n = self.buckets.len();
		let mut idx = fast_range(print[0], n);
		loop {
			let b = &mut self.buckets[idx];
			if b.prints[2] == EMPTY {
				let slot = if b.prints[0] == EMPTY {
					0
				} else if b.prints[1] == EMPTY {
					1
				} else {
					2
				};
				b.prints[slot] = print;
				b.indices[slot] = id;
				self.len += 1;
				return;
			}
			idx += 1;
			if idx == n {
				idx = 0;
			}
		}
	}

	#[inline]
	fn find(&self, print: Fingerprint) -> Option<u32> {
		let n = self.buckets.len();
		if n == 0 {
			return None;
		}
		let p0 = print[0];
		let mut idx = fast_range(p0, n);
		loop {
			let b = &self.buckets[idx];
			if (b.prints[0][0] == p0) | (b.prints[1][0] == p0) | (b.prints[2][0] == p0) {
				let hit = u32::from(b.prints[0] == print)
					| (u32::from(b.prints[1] == print) << 1)
					| (u32::from(b.prints[2] == print) << 2);
				if hit != 0 {
					return Some(b.indices[hit.trailing_zeros() as usize]);
				}
			}
			if b.prints[2] == EMPTY {
				return None;
			}
			idx += 1;
			if idx == n {
				idx = 0;
			}
		}
	}

	#[inline]
	fn insert(&mut self, print: Fingerprint, next_id: u32) -> Result<u32, u32> {
		let n = self.buckets.len();
		if n == 0 {
			self.grow_and_insert(print, next_id);
			return Ok(next_id);
		}
		let p0 = print[0];
		let mut idx = fast_range(p0, n);
		loop {
			let b = &mut self.buckets[idx];
			if (b.prints[0][0] == p0) | (b.prints[1][0] == p0) | (b.prints[2][0] == p0) {
				let hit = u32::from(b.prints[0] == print)
					| (u32::from(b.prints[1] == print) << 1)
					| (u32::from(b.prints[2] == print) << 2);
				if hit != 0 {
					return Err(b.indices[hit.trailing_zeros() as usize]);
				}
			}
			if b.prints[2] == EMPTY {
				if self.len >= self.limit {
					self.grow_and_insert(print, next_id);
					return Ok(next_id);
				}
				let slot = if b.prints[0] == EMPTY {
					0
				} else if b.prints[1] == EMPTY {
					1
				} else {
					2
				};
				b.prints[slot] = print;
				b.indices[slot] = next_id;
				self.len += 1;
				return Ok(next_id);
			}
			idx += 1;
			if idx == n {
				idx = 0;
			}
		}
	}

	#[inline(always)]
	fn touch(&self, print: Fingerprint) -> u64 {
		let n = self.buckets.len();
		if n != 0 {
			self.buckets[fast_range(print[0], n)].prints[0][0]
		} else {
			0
		}
	}

	#[inline(always)]
	fn needs_touch(&self) -> bool {
		self.buckets.len() >= 256
	}
}

/// Serial numbered visited table mapping each distinct 128-bit fingerprint to its sequential `u32`.
pub(crate) struct Index {
	shards: Shards<IndexShard>,
	len: usize,
	zero: Option<u32>,
}

// Concrete and never inlined, so compiled as this crate is rather than as the machine's.
impl Index {
	#[cfg(test)]
	pub(crate) fn new() -> Self {
		Self {
			shards: Shards::new(),
			len: 0,
			zero: None,
		}
	}

	pub(crate) fn with_shard_capacity(capacity: usize) -> Self {
		Self {
			shards: Shards::with_each(|| IndexShard::with_capacity(capacity)),
			len: 0,
			zero: None,
		}
	}

	#[inline]
	pub(crate) fn len(&self) -> usize {
		self.len
	}

	#[inline]
	pub(crate) fn wants_batch(&self) -> bool {
		self.shards.tables.first().is_some_and(IndexShard::needs_touch)
	}

	#[inline]
	fn touch_primary(&self, prints: &[Fingerprint]) {
		if self.shards.tables.is_empty() || !self.shards.tables[0].needs_touch() {
			return;
		}
		let mut acc = 0u64;
		for &print in prints {
			acc ^= self.shards.get(shard(print)).touch(print);
		}
		std::hint::black_box(acc);
	}

	#[inline(never)]
	pub(crate) fn find(&self, print: Fingerprint) -> Option<u32> {
		if print == EMPTY {
			return self.zero;
		}
		self.shards.get(shard(print)).find(print)
	}

	#[inline]
	fn insert_inner(&mut self, print: Fingerprint) -> Result<u32, u32> {
		if print == EMPTY {
			if let Some(existing) = self.zero {
				return Err(existing);
			}
			let id = u32::try_from(self.len).expect("at most 2^32 keys per table");
			self.zero = Some(id);
			self.len += 1;
			return Ok(id);
		}
		let id = u32::try_from(self.len).expect("at most 2^32 keys per table");
		let res = self.shards.get_mut(shard(print)).insert(print, id);
		if res.is_ok() {
			self.len += 1;
		}
		res
	}

	/// Number `print` as the next, or else return, as `Err`, its number.
	#[inline(never)]
	pub(crate) fn insert(&mut self, print: Fingerprint) -> Result<u32, u32> {
		self.insert_inner(print)
	}

	#[inline(never)]
	pub(crate) fn insert_batch(&mut self, prints: &[Fingerprint]) -> Result<(), usize> {
		for (chunk_idx, chunk) in prints.chunks(SERIAL_BATCH).enumerate() {
			self.touch_primary(chunk);
			let base = chunk_idx * SERIAL_BATCH;
			for (offset, &print) in chunk.iter().enumerate() {
				let i = base + offset;
				let new = self.insert_inner(print).map_err(|_| i)?;
				debug_assert_eq!(new as usize, i);
			}
		}
		Ok(())
	}

	#[inline(never)]
	pub(crate) fn note_serial_batch(&mut self, prints: &[Fingerprint], ids: &mut [u32]) -> u32 {
		debug_assert!(prints.len() <= 32);
		self.touch_primary(prints);
		let mut new_mask = 0u32;
		for (i, &print) in prints.iter().enumerate() {
			match self.insert_inner(print) {
				Ok(id) => {
					ids[i] = id;
					new_mask |= 1u32 << i;
				}
				Err(id) => {
					ids[i] = id;
				}
			}
		}
		new_mask
	}
}

#[cfg(test)]
mod test;
