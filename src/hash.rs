//! The 128-bit hash states are told apart by: AES where the CPU has instructions for it,
//! SipHash-1-3-128 elsewhere.
//!
//! Keys are fixed, so a run is reproducible, and a digest depends only on the bytes fed, however
//! they are split across writes.
//!
//! Digests are not comparable across targets: WASM always takes SipHash, and a `usize` feeds as
//! many bytes as the target's pointers have. No search order depends on them.
//!
//! The AES hash splits its input into 16-byte blocks `m` and keeps the last two values of
//! `b[i] = b[i-1] ^ P(b[i-2] ^ m[i])`, where `P` is four AES rounds under fixed keys. `P` is a
//! permutation, so inputs differing in one block differ after it, and later blocks bring both
//! kept values back together only by two 128-bit coincidences in a row. Four rounds make none
//! likely: a difference passes at least 25 S-boxes, so any one trail has probability at most
//! 2⁻¹⁵⁰ (Daemen and Rijmen's wide trail strategy). One round would spread a one-byte
//! difference to only four bytes, which the next blocks could cancel. No block waits for the
//! `P` of the one before, so the CPU overlaps the two.
//!
//! This is no cryptographic hash. The keys are public and few rounds separate the blocks, so
//! whoever chose the states could make two collide, and none of this helps a `Hash` that skips a
//! field.

use std::hash::{Hash, Hasher};

/// What visited states are told apart by: 128 bits that stand for all a state feeds its `Hash`.
pub(crate) type Fingerprint = [u64; 2];

/// A digest of a sequence of fingerprints, as wide as each.
///
/// Adding a fingerprint is a bijection of the digest before it, so sequences differing in one
/// never share a digest, and those differing in more, whose fingerprints are as good as random,
/// do as rarely as two states share a fingerprint.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Digest(u128);

impl Digest {
	pub(crate) fn add(&mut self, print: Fingerprint) {
		// Any odd factor with bits throughout: this is the fraction of the golden ratio.
		const FACTOR: u128 = 0x9e37_79b9_7f4a_7c15_f39c_c060_5ced_c835;
		let print = u128::from(print[1]) << 64 | u128::from(print[0]);
		// A product's low bits depend on low bits alone, so swap the halves.
		self.0 = ((self.0 ^ print).wrapping_add(1)).wrapping_mul(FACTOR).rotate_left(64);
	}
}

/// The hash the CPU runs fastest. Detect it once per search, as each state is hashed with it.
#[derive(Clone, Copy)]
pub(crate) enum Engine {
	Aes(aes::Detected),
	Portable,
}

impl Engine {
	pub(crate) fn detect() -> Self {
		aes::Detected::new().map_or(Self::Portable, Self::Aes)
	}

	/// The digest of what `value` feeds a hasher.
	#[inline]
	pub(crate) fn digest<T: Hash + ?Sized>(self, value: &T) -> Fingerprint {
		match self {
			Self::Aes(detected) => detected.digest(value),
			Self::Portable => {
				let mut buffer = Buffer::<Sip>::new(Sip::new());
				value.hash(&mut buffer);
				buffer.digest()
			}
		}
	}
}

/// 16 bytes of input, each word little-endian.
type Block = [u64; 2];

/// How many blocks a [`Buffer`] gathers before its [`Core`] absorbs them: 8 blocks (128 bytes)
/// keeps typical protocol states from crossing an out-of-line `absorb` boundary mid-hash while
/// still fitting in two stack cache lines.
const BATCH: usize = 8;

/// What hashes a stream of blocks.
trait Core: Copy {
	fn absorb(&mut self, blocks: &[Block]);

	/// The digest of the blocks absorbed, then `blocks`, then the first `len % 16` bytes of
	/// `last`, `len` bytes in all. `last` is zero past them.
	fn finish(self, blocks: &[Block], last: Block, len: u64) -> [u64; 2];
}

/// Packs writes, most a few bytes, into words for a [`Core`]. Words rather than bytes, as a load
/// waits for every narrower store it overlaps to reach the cache.
struct Buffer<C> {
	core: C,
	/// The whole words written since the last batch, then anything.
	blocks: [Block; BATCH],
	/// The last `len % 8` bytes written, zero above them.
	tail: u64,
	len: u64,
}

/// Writes a [`Buffer`]'s methods for one [`Core`] rather than for any, so that they are compiled
/// here: a dev build that optimizes only this crate then hashes with optimized code. Release
/// builds inline them into each model's `Hash` instead.
macro_rules! buffer {
	($core:ty) => {
		impl Buffer<$core> {
			// Small enough that rustc would inline it into the caller's crate unasked.
			#[cfg_attr(not(debug_assertions), inline)]
			#[cfg_attr(debug_assertions, inline(never))]
			fn new(core: $core) -> Self {
				Self {
					core,
					blocks: [[0; 2]; BATCH],
					tail: 0,
					len: 0,
				}
			}

			#[cold]
			#[inline(never)]
			fn flush(&mut self) {
				self.core.absorb(&self.blocks);
			}

			/// Write the low `size` bytes of `value`, whose others are zero.
			#[inline(always)]
			fn push(&mut self, value: u64, size: usize) {
				let (at, fill) = (self.len as usize / 8 % (2 * BATCH), self.len as usize % 8);
				self.len = self.len.wrapping_add(size as u64);
				self.tail |= value << (8 * fill);
				if fill + size >= 8 {
					self.blocks[at / 2][at % 2] = self.tail;
					// In two shifts, as a word that was empty took all 64 bits.
					self.tail = value >> 1 >> (63 - 8 * fill);
					if at == 2 * BATCH - 1 {
						self.flush();
					}
				}
			}

			/// Specialized single-byte push avoiding the cross-word remainder shift.
			#[inline(always)]
			fn push_u8(&mut self, value: u8) {
				let len = self.len as usize;
				let fill = len & 7;
				self.len = self.len.wrapping_add(1);
				self.tail |= u64::from(value) << (8 * fill);
				if fill == 7 {
					let at = (len >> 3) & (2 * BATCH - 1);
					self.blocks[at >> 1][at & 1] = self.tail;
					self.tail = 0;
					if at == 2 * BATCH - 1 {
						self.flush();
					}
				}
			}

			#[cfg_attr(not(debug_assertions), inline)]
			fn digest(&self) -> [u64; 2] {
				let words = self.len as usize / 8 % (2 * BATCH);
				let (blocks, rest) = self.blocks.split_at(words / 2);
				let last = if words.is_multiple_of(2) {
					[self.tail, 0]
				} else {
					[rest[0][0], self.tail]
				};
				self.core.finish(blocks, last, self.len)
			}
		}

		/// Each integer feeds the bytes it has in memory, as `write` would, so that a slice of
		/// integers, which feeds them all in one write, hashes on any target as they do one by
		/// one. The methods left out, of the signed integers and `u128`, feed those bytes by
		/// default.
		impl Hasher for Buffer<$core> {
			#[cfg_attr(not(debug_assertions), inline)]
			fn write(&mut self, bytes: &[u8]) {
				let (words, rest) = bytes.as_chunks();
				for word in words {
					self.push(u64::from_le_bytes(*word), 8);
				}
				// Two overlapping reads cover each length without a call to copy it.
				let size = rest.len();
				let value = if let (Some(low), Some(high)) = (rest.first_chunk(), rest.last_chunk()) {
					u64::from(u32::from_le_bytes(*low)) | u64::from(u32::from_le_bytes(*high)) << (8 * (size - 4))
				} else if let (Some(low), Some(high)) = (rest.first_chunk(), rest.last_chunk()) {
					u64::from(u16::from_le_bytes(*low)) | u64::from(u16::from_le_bytes(*high)) << (8 * (size - 2))
				} else if let [byte] = rest {
					u64::from(*byte)
				} else {
					return;
				};
				self.push(value, size);
			}

			#[cfg_attr(not(debug_assertions), inline)]
			fn write_u8(&mut self, value: u8) {
				self.push_u8(value);
			}

			#[cfg_attr(not(debug_assertions), inline)]
			fn write_u16(&mut self, value: u16) {
				self.push(value.to_le().into(), size_of::<u16>());
			}

			#[cfg_attr(not(debug_assertions), inline)]
			fn write_u32(&mut self, value: u32) {
				self.push(value.to_le().into(), size_of::<u32>());
			}

			#[cfg_attr(not(debug_assertions), inline)]
			fn write_u64(&mut self, value: u64) {
				self.push(value.to_le(), size_of::<u64>());
			}

			#[cfg_attr(not(debug_assertions), inline)]
			fn write_usize(&mut self, value: usize) {
				self.push(value.to_le() as u64, size_of::<usize>());
			}

			#[cfg_attr(not(debug_assertions), inline)]
			fn finish(&self) -> u64 {
				self.digest()[0]
			}
		}
	};
}

buffer!(Sip);

/// SipHash-1-3-128 under a zero key.
#[derive(Clone, Copy)]
struct Sip([u64; 4]);

impl Sip {
	fn new() -> Self {
		Self([
			0x736f_6d65_7073_6575,
			0x646f_7261_6e64_6f6d ^ 0xee,
			0x6c79_6765_6e65_7261,
			0x7465_6462_7974_6573,
		])
	}

	#[inline]
	fn round(&mut self) {
		let [a, b, c, d] = &mut self.0;
		*a = a.wrapping_add(*b);
		*c = c.wrapping_add(*d);
		*b = b.rotate_left(13) ^ *a;
		*d = d.rotate_left(16) ^ *c;
		*a = a.rotate_left(32).wrapping_add(*d);
		*c = c.wrapping_add(*b);
		*d = d.rotate_left(21) ^ *a;
		*b = b.rotate_left(17) ^ *c;
		*c = c.rotate_left(32);
	}

	#[inline]
	fn word(&mut self, word: u64) {
		self.0[3] ^= word;
		self.round();
		self.0[0] ^= word;
	}

	#[inline]
	fn output(&mut self) -> u64 {
		for _ in 0..3 {
			self.round();
		}
		self.0.iter().fold(0, |all, word| all ^ word)
	}
}

impl Core for Sip {
	fn absorb(&mut self, blocks: &[Block]) {
		for &word in blocks.as_flattened() {
			self.word(word);
		}
	}

	fn finish(mut self, blocks: &[Block], [mut word, high]: Block, len: u64) -> [u64; 2] {
		self.absorb(blocks);
		if len % 16 >= 8 {
			self.word(word);
			word = high;
		}
		self.word(word | len << 56);
		self.0[2] ^= 0xee;
		let low = self.output();
		self.0[1] ^= 0xdd;
		[low, self.output()]
	}
}

// Below `buffer!`, which it uses.
#[cfg(all(
	any(target_arch = "aarch64", target_arch = "x86_64"),
	target_endian = "little",
	not(miri)
))]
mod aes;
#[cfg(not(all(
	any(target_arch = "aarch64", target_arch = "x86_64"),
	target_endian = "little",
	not(miri)
)))]
mod aes {
	/// Never made, as no AES hash is written for this target.
	#[derive(Clone, Copy)]
	pub(crate) enum Detected {}

	impl Detected {
		pub(super) fn new() -> Option<Self> {
			None
		}

		pub(super) fn digest<T: ?Sized>(self, _: &T) -> [u64; 2] {
			match self {}
		}
	}
}

#[cfg(test)]
mod test;
