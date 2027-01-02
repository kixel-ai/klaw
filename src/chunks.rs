//! Chunked arrays for the visited tables and the state graph.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;

#[cfg(test)]
mod test;

/// Target size for an array with a single partially filled tail.
pub(crate) const CHUNK_BYTES: usize = if cfg!(miri) { 1 << 12 } else { 1 << 20 };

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
	pub(crate) fn slices(&self) -> &[Vec<T>] {
		&self.chunks
	}

	/// Clear all elements, releasing every chunk past the first so small levels reuse chunk zero
	/// without reallocation while wide levels release their extra chunks immediately.
	pub(crate) fn clear_keep_first(&mut self) {
		self.chunks.truncate(1);
		if let Some(first) = self.chunks.first_mut() {
			first.clear();
		}
		self.len = 0;
	}

	#[inline]
	pub(crate) fn push(&mut self, value: T) {
		if self.len >> Self::SHIFT == self.chunks.len() {
			self.begin();
		}
		self.chunks[self.len >> Self::SHIFT].push(value);
		self.len += 1;
	}

	pub(crate) fn extend_from_slice(&mut self, mut slice: &[T])
	where
		T: Copy,
	{
		let cap = 1usize << Self::SHIFT;
		while !slice.is_empty() {
			let ci = self.len >> Self::SHIFT;
			if ci == self.chunks.len() {
				self.begin();
			}
			let chunk = &mut self.chunks[ci];
			let room = cap - chunk.len();
			let take = slice.len().min(room);
			chunk.extend_from_slice(&slice[..take]);
			self.len += take;
			slice = &slice[take..];
		}
	}

	pub(crate) fn extend_from_iter_exact(&mut self, mut iter: impl ExactSizeIterator<Item = T>) {
		let cap = 1usize << Self::SHIFT;
		while iter.len() > 0 {
			let ci = self.len >> Self::SHIFT;
			if ci == self.chunks.len() {
				self.begin();
			}
			let chunk = &mut self.chunks[ci];
			let room = cap - chunk.len();
			let take = iter.len().min(room);
			chunk.extend(iter.by_ref().take(take));
			self.len += take;
		}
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

	#[cfg(test)]
	pub(crate) fn iter(&self) -> impl Iterator<Item = &T> {
		self.chunks.iter().flatten()
	}

	pub(crate) fn into_chunks(self) -> Vec<Vec<T>> {
		self.chunks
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
