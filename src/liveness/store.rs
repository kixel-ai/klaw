//! Compact, append-only storage for the state graph: every array grows a chunk at a time, so
//! none ever holds a second copy of itself, and each takes only the bits its values need.

use std::num::NonZeroU32;

pub(super) use crate::chunks::Chunks;
pub(super) use crate::matching::Index;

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
		self.widen_to(Self::bits(value));
	}

	/// Repack every value into `bits` bits each (a power of two in `1..=32`).
	#[cold]
	#[inline(never)]
	fn widen_to(&mut self, bits: u32) {
		let old = std::mem::replace(
			self,
			Self {
				width: bits,
				..Self::new()
			},
		);
		if old.width == 0 {
			self.extend_uniform(old.first, old.len);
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

	fn repeat_word(value: u32, width: u32) -> u64 {
		let mut word = u64::from(value);
		let mut step = width;
		while step < 64 {
			word |= word << step;
			step <<= 1;
		}
		word
	}

	fn extend_uniform(&mut self, value: u32, mut count: usize) {
		debug_assert!(self.width > 0);
		debug_assert_eq!(u64::from(value) >> self.width, 0);
		let shift = self.width.trailing_zeros();
		let per_word = 64usize >> shift;
		let rem = self.len & (per_word - 1);
		if rem != 0 {
			let fill = (per_word - rem).min(count);
			for _ in 0..fill {
				self.append(value);
			}
			count -= fill;
		}
		let full_words = count >> (6 - shift);
		if full_words > 0 {
			let word = Self::repeat_word(value, self.width);
			self.words.extend_from_iter_exact(std::iter::repeat_n(word, full_words));
			self.len += full_words << (6 - shift);
			count &= per_word - 1;
		}
		for _ in 0..count {
			self.append(value);
		}
	}

	/// Append all values packed in `buf`, using word-level shifts whenever widths match.
	pub(super) fn extend_buf(&mut self, buf: &PackedBuf) {
		if buf.len == 0 {
			return;
		}
		if buf.width == 0 {
			if self.width == 0 {
				if self.len == 0 {
					self.first = buf.first;
					self.len = buf.len;
					return;
				}
				if self.first == buf.first {
					self.len += buf.len;
					return;
				}
				self.widen(self.first.max(buf.first));
			} else if u64::from(buf.first) >> self.width != 0 {
				self.widen(buf.first);
			}
			self.extend_uniform(buf.first, buf.len);
			return;
		}
		if self.width == 0 {
			if self.len == 0 {
				self.width = buf.width;
			} else {
				self.widen_to(buf.width.max(Self::bits(self.first)));
			}
		} else if self.width < buf.width {
			self.widen_to(buf.width);
		}
		if self.width == buf.width {
			let shift = self.width.trailing_zeros();
			let per_word = 64usize >> shift;
			let rem_vals = self.len & (per_word - 1);
			let bit_off = rem_vals << shift;
			if bit_off == 0 {
				self.words.extend_from_slice(&buf.words);
				self.open = buf.open;
				self.len += buf.len;
			} else {
				let inv = 64 - bit_off;
				for &w in &buf.words {
					self.words.push(self.open | (w << bit_off));
					self.open = w >> inv;
				}
				let tail_vals = buf.len & (per_word - 1);
				if tail_vals > 0 {
					self.open |= buf.open << bit_off;
					if rem_vals + tail_vals >= per_word {
						self.words.push(self.open);
						self.open = buf.open >> inv;
					}
				}
				self.len += buf.len;
			}
			return;
		}
		let mask = u64::from(u32::MAX >> (32 - buf.width));
		let mut copied = 0;
		for &word in buf.words.iter().chain(std::iter::once(&buf.open)) {
			for at in (0..64).step_by(buf.width as usize) {
				if copied == buf.len {
					return;
				}
				self.append((word >> at & mask) as u32);
				copied += 1;
			}
		}
	}

	/// The bits each of several values up to `most` takes.
	fn bits(most: u32) -> u32 {
		(32 - most.leading_zeros()).max(1).next_power_of_two()
	}

	pub(super) fn width(&self) -> u32 {
		self.width
	}
}

/// Worker-local bit-packed buffer with the same word layout as [`Packed`].
#[derive(Default)]
pub(super) struct PackedBuf {
	width: u32,
	first: u32,
	len: usize,
	words: Vec<u64>,
	open: u64,
}

impl PackedBuf {
	pub(super) fn reset(&mut self, hint_width: u32) {
		self.width = hint_width;
		self.first = 0;
		self.len = 0;
		self.words.clear();
		self.open = 0;
	}

	pub(super) fn clear_and_trim(&mut self, keep_words: usize) {
		self.len = 0;
		self.open = 0;
		self.words.clear();
		crate::parallel::trim_vec(&mut self.words, keep_words);
	}

	pub(super) fn words_len(&self) -> usize {
		self.words.len()
	}

	#[inline]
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
	fn append(&mut self, value: u32) {
		let shift = self.width.trailing_zeros();
		let at = (self.len & ((64 >> shift) - 1)) << shift;
		self.open |= u64::from(value) << at;
		self.len += 1;
		if at + self.width as usize == 64 {
			self.words.push(std::mem::take(&mut self.open));
		}
	}

	#[cold]
	#[inline(never)]
	fn widen(&mut self, value: u32) {
		let bits = Packed::bits(value);
		let old_width = self.width;
		let old_first = self.first;
		let old_len = self.len;
		let old_open = self.open;
		let old_words = std::mem::take(&mut self.words);
		self.width = bits;
		self.len = 0;
		self.open = 0;
		if old_width == 0 {
			for _ in 0..old_len {
				self.append(old_first);
			}
			return;
		}
		let mask = u64::from(u32::MAX >> (32 - old_width));
		for word in old_words.into_iter().chain([old_open]) {
			for at in (0..64).step_by(old_width as usize) {
				if self.len == old_len {
					break;
				}
				self.append((word >> at & mask) as u32);
			}
		}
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

	#[inline]
	pub(super) fn get(&self, index: usize) -> usize {
		match self {
			Self::Short(offsets) => *offsets.get(index) as usize,
			// Pushed as a `usize`.
			Self::Long(offsets) => *offsets.get(index) as usize,
		}
	}

	/// Append `base + r` for each ascending relative offset `r` in `rel`.
	pub(super) fn extend_relative(&mut self, base: usize, rel: &[u32]) {
		let Some(&last) = rel.last() else {
			return;
		};
		if let Self::Short(offsets) = self
			&& let Some(max) = base.checked_add(last as usize)
			&& u32::try_from(max).is_ok()
		{
			let base = base as u32;
			offsets.extend_from_iter_exact(rel.iter().map(|&r| base + r));
			return;
		}
		for &r in rel {
			self.push(base + r as usize);
		}
	}
}
