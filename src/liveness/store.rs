//! Compact, append-only storage for the state graph: every array grows a chunk at a time, so
//! none ever holds a second copy of itself, and each takes only the bits its values need.

use std::num::NonZeroU32;
use std::ops::Range;

use super::gather::collect;
pub(super) use crate::chunks::Chunks;
pub(super) use crate::matching::{Index, Tag};

/// A `u32` below `u32::MAX`, so an `Option` of one takes 4 bytes too.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Id(NonZeroU32);

impl Id {
	/// # Panics
	///
	/// If `n` is `u32::MAX`.
	#[inline]
	pub(super) fn new(n: u32) -> Self {
		Self(NonZeroU32::new(!n).expect("an id below u32::MAX"))
	}

	#[inline]
	pub(super) fn get(self) -> u32 {
		!self.0.get()
	}
}

/// A vector of small numbers, each in as many bits, a power of two, as the largest needs, and
/// in none while all are equal.
pub(super) struct Packed {
	/// The bits each value takes; zero while all equal `first`.
	width: u32,
	first: u32,
	len: usize,
	/// The full words, then the one still filling.
	words: Chunks<u64>,
	open: u64,
}

impl Packed {
	pub(super) fn new() -> Self {
		Self {
			width: 0,
			first: 0,
			len: 0,
			words: Chunks::new(),
			open: 0,
		}
	}

	// Out of line in dev builds, as `graph` says.
	#[cfg_attr(not(debug_assertions), inline)]
	#[cfg_attr(debug_assertions, inline(never))]
	pub(super) fn push(&mut self, value: u32) {
		if self.width == 0 {
			if self.len == 0 {
				self.first = value;
			}
			if value == self.first {
				self.len += 1;
				return;
			}
			self.widen(value.max(self.first));
		} else if u64::from(value) >> self.width != 0 {
			self.widen(value);
		}
		self.append(value);
	}

	#[inline]
	pub(super) fn get(&self, index: usize) -> u32 {
		debug_assert!(index < self.len);
		if self.width == 0 {
			return self.first;
		}
		// Widths are powers of two, so no value straddles two words.
		let shift = self.width.trailing_zeros();
		let word = index >> (6 - shift);
		let word = if word == self.words.len() {
			self.open
		} else {
			*self.words.get(word)
		};
		let at = (index & ((64 >> shift) - 1)) << shift;
		(word >> at) as u32 & (u32::MAX >> (32 - self.width))
	}

	#[inline]
	fn append(&mut self, value: u32) {
		let shift = self.width.trailing_zeros();
		let at = (self.len & ((64 >> shift) - 1)) << shift;
		self.open |= u64::from(value) << at;
		self.len += 1;
		if at + self.width as usize == 64 {
			self.words.push(std::mem::take(&mut self.open));
		}
	}

	/// Repack every value into the bits `value`, the largest yet, needs.
	#[cold]
	#[inline(never)]
	fn widen(&mut self, value: u32) {
		let bits = Self::bits(value);
		let old = std::mem::replace(
			self,
			Self {
				width: bits,
				..Self::new()
			},
		);
		if old.width == 0 {
			for _ in 0..old.len {
				self.append(old.first);
			}
			return;
		}
		let mask = u64::from(u32::MAX >> (32 - old.width));
		for word in old.words.into_iter().chain([old.open]) {
			for at in (0..64).step_by(old.width as usize) {
				if self.len == old.len {
					break;
				}
				self.append((word >> at & mask) as u32);
			}
		}
	}

	/// `len` values, all `value`.
	pub(super) fn repeat(value: u32, len: usize) -> Self {
		Self {
			first: value,
			len,
			..Self::new()
		}
	}

	pub(super) fn len(&self) -> usize {
		self.len
	}

	/// What every value is, if known to be the same.
	pub(super) fn constant(&self) -> Option<u32> {
		(self.width == 0).then_some(self.first)
	}

	/// What no value is above.
	pub(super) fn most(&self) -> u32 {
		match self.width {
			0 => self.first,
			width => u32::MAX >> (32 - width),
		}
	}

	/// The bits each of several values up to `most` takes.
	fn bits(most: u32) -> u32 {
		(32 - most.leading_zeros()).max(1).next_power_of_two()
	}

	/// As [`Chunks::gather`], for values up to `most`.
	pub(super) fn gather<I: Iterator<Item = u32>>(
		len: usize,
		most: u32,
		threads: usize,
		fill: impl Fn(Range<usize>) -> I + Sync,
	) -> Self {
		/// How many words are filled at a time, as a chunk holds too many values.
		const WORDS: usize = 1 << 11;
		let width = Self::bits(most);
		let each = 64 / width as usize;
		let block = WORDS * each;
		let blocks = collect(threads, len.div_ceil(block), |i| {
			let range = i * block..len.min((i + 1) * block);
			let mut part = Self { width, ..Self::new() };
			let count = range.len();
			fill(range).for_each(|value| part.append(value));
			assert_eq!(part.len, count, "a value for each index");
			part
		});
		let mut whole = Self {
			width,
			len,
			..Self::new()
		};
		for block in blocks {
			// Only the last leaves a word open.
			block.words.into_iter().for_each(|word| whole.words.push(word));
			whole.open = block.open;
		}
		whole
	}

	#[cfg(test)]
	pub(super) fn width(&self) -> u32 {
		self.width
	}
}

/// Ascending edge indices, 4 bytes each until one is past `u32::MAX`.
pub(super) enum Offsets {
	Short(Chunks<u32>),
	Long(Chunks<u64>),
}

impl Offsets {
	pub(super) fn new() -> Self {
		Self::Short(Chunks::new())
	}

	#[inline]
	pub(super) fn len(&self) -> usize {
		match self {
			Self::Short(offsets) => offsets.len(),
			Self::Long(offsets) => offsets.len(),
		}
	}

	#[inline]
	pub(super) fn push(&mut self, offset: usize) {
		match self {
			Self::Short(offsets) => match u32::try_from(offset) {
				Ok(offset) => offsets.push(offset),
				Err(_) => {
					let mut long = Chunks::new();
					for short in std::mem::replace(offsets, Chunks::new()) {
						long.push(u64::from(short));
					}
					long.push(offset as u64);
					*self = Self::Long(long);
				}
			},
			Self::Long(offsets) => offsets.push(offset as u64),
		}
	}

	/// As [`Chunks::gather`], for offsets up to `most`.
	pub(super) fn gather<I: Iterator<Item = usize>>(
		len: usize,
		most: usize,
		threads: usize,
		fill: impl Fn(Range<usize>) -> I + Sync,
	) -> Self {
		if u32::try_from(most).is_ok() {
			Self::Short(Chunks::gather(len, threads, |range| {
				fill(range).map(|offset| offset as u32)
			}))
		} else {
			Self::Long(Chunks::gather(len, threads, |range| {
				fill(range).map(|offset| offset as u64)
			}))
		}
	}

	#[inline]
	pub(super) fn get(&self, index: usize) -> usize {
		match self {
			Self::Short(offsets) => *offsets.get(index) as usize,
			// Pushed as a `usize`.
			Self::Long(offsets) => *offsets.get(index) as usize,
		}
	}
}
