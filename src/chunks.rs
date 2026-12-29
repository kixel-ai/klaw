//! Chunked arrays for the visited tables and the state graph.

use std::ops::Range;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;

/// Target size for an array with a single partially filled tail.
pub(crate) const CHUNK_BYTES: usize = 1 << 20;

/// A vector of power-of-two chunks targeting `BYTES` each (1 MiB for graph arrays).
/// Only the first grows like a `Vec`, so a short search stays small.
pub(crate) struct Chunks<T, const BYTES: usize = CHUNK_BYTES> {
	chunks: Vec<Vec<T>>,
	len: usize,
}

impl<T, const BYTES: usize> Chunks<T, BYTES> {
	/// The binary logarithm of how many values a full chunk holds, at least one.
	const SHIFT: u32 = {
		let size = if size_of::<T>() == 0 { 1 } else { size_of::<T>() };
		let count = BYTES / size;
		if count == 0 { 0 } else { count.ilog2() }
	};

	pub(crate) fn new() -> Self {
		Self {
			chunks: Vec::new(),
			len: 0,
		}
	}

	#[inline]
	pub(crate) fn len(&self) -> usize {
		self.len
	}

	#[inline]
	pub(crate) fn push(&mut self, value: T) {
		if self.len >> Self::SHIFT == self.chunks.len() {
			self.begin();
		}
		self.chunks[self.len >> Self::SHIFT].push(value);
		self.len += 1;
	}

	#[cold]
	fn begin(&mut self) {
		let room = if self.len == 0 { 0 } else { 1 << Self::SHIFT };
		self.chunks.push(Vec::with_capacity(room));
	}

	#[inline]
	pub(crate) fn get(&self, index: usize) -> &T {
		&self.chunks[index >> Self::SHIFT][index & ((1 << Self::SHIFT) - 1)]
	}

	#[inline]
	pub(crate) fn get_mut(&mut self, index: usize) -> &mut T {
		&mut self.chunks[index >> Self::SHIFT][index & ((1 << Self::SHIFT) - 1)]
	}

	pub(crate) fn iter(&self) -> impl Iterator<Item = &T> {
		self.chunks.iter().flatten()
	}

	pub(crate) fn into_chunks(self) -> Vec<Vec<T>> {
		self.chunks
	}
}

impl<T> Chunks<T> {
	/// The `len` values `fill` gives, those of any range of them in order, a chunk made at a time by
	/// each of up to `threads` threads.
	pub(crate) fn gather<I: Iterator<Item = T>>(
		len: usize,
		threads: usize,
		fill: impl Fn(Range<usize>) -> I + Sync,
	) -> Self
	where
		T: Send,
	{
		let size = 1 << Self::SHIFT;
		let chunks = collect(threads, len.div_ceil(size), |i| {
			let range = i * size..len.min((i + 1) * size);
			let mut chunk = Vec::with_capacity(range.len());
			let count = range.len();
			fill(range).for_each(|value| chunk.push(value));
			assert_eq!(chunk.len(), count, "a value for each index");
			chunk
		});
		Self { chunks, len }
	}
}

/// Its values in order, freeing each chunk once past it.
impl<T, const BYTES: usize> IntoIterator for Chunks<T, BYTES> {
	type Item = T;
	type IntoIter = std::iter::Flatten<std::vec::IntoIter<Vec<T>>>;

	fn into_iter(self) -> Self::IntoIter {
		self.chunks.into_iter().flatten()
	}
}

/// Each `make(i)`, for `i` below `count`, in order, on up to `threads` threads.
pub(crate) fn collect<T: Send>(threads: usize, count: usize, make: impl Fn(usize) -> T + Sync) -> Vec<T> {
	let threads = threads.min(count);
	if threads <= 1 {
		return (0..count).map(make).collect();
	}
	let next = AtomicUsize::new(0);
	let work = || {
		std::iter::from_fn(|| Some(next.fetch_add(1, Ordering::Relaxed)).filter(|&i| i < count))
			.map(|i| (i, make(i)))
			.collect::<Vec<_>>()
	};
	let mut made = thread::scope(|scope| {
		let others: Vec<_> = (1..threads).map(|_| scope.spawn(work)).collect();
		let mut made = work();
		for other in others {
			match other.join() {
				Ok(other) => made.extend(other),
				Err(panic) => std::panic::resume_unwind(panic),
			}
		}
		made
	});
	made.sort_unstable_by_key(|&(i, _)| i);
	made.into_iter().map(|(_, value)| value).collect()
}
