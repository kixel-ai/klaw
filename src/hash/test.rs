use std::collections::HashSet;
use std::hash::{Hash, Hasher};

use super::Engine;
use crate::tests::{SHARDS, shards};

/// Every engine this host runs.
fn engines() -> Vec<Engine> {
	let mut engines = vec![Engine::Portable];
	if !matches!(Engine::detect(), Engine::Portable) {
		engines.push(Engine::detect());
	}
	engines
}

/// Feeds its bytes and no length, in one write.
struct Raw<'a>(&'a [u8]);

impl Hash for Raw<'_> {
	fn hash<H: Hasher>(&self, state: &mut H) {
		state.write(self.0);
	}
}

/// A stream of random numbers from a fixed seed.
struct Random(u64);

impl Random {
	fn next(&mut self) -> u64 {
		self.0 ^= self.0 << 13;
		self.0 ^= self.0 >> 7;
		self.0 ^= self.0 << 17;
		self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
	}

	fn bytes(&mut self, len: usize) -> Vec<u8> {
		(0..len).map(|_| (self.next() >> 56) as u8).collect()
	}
}

/// The portable engine is SipHash-1-3-128 under a zero key, by the `siphasher` crate's digests
/// of the bytes 0, 1, 2 and on.
#[test]
fn portable_is_siphash() {
	let digests = [
		(0, [0x2134935d61d9b40d, 0xb91c5ed031fb3303]),
		(1, [0x137938170a0ccf21, 0x380942019dd8a6fe]),
		(7, [0xf3a0dc9aa6a83398, 0x898647dc0d0ce8bc]),
		(8, [0x8a9a193357f1e7cd, 0x07a507cc441650c6]),
		(9, [0x5dd1a6fd4832c3b1, 0xe28d4cc0d1838bfb]),
		(15, [0xd17b440059accb51, 0xf954bd9d934087f3]),
		(16, [0xa835ecded469b0be, 0xc64c3a1be5bea00b]),
		(17, [0xcf237e985fa34695, 0xd780b25b848912c0]),
		(24, [0x1f45cf9a43e40c24, 0x6bec6d85c8ad37b3]),
		(31, [0xa02ad0cc60794f1f, 0x05a75d512b77bdef]),
		(32, [0x74a58dcff406e1a3, 0xb9c164997a947de3]),
		(63, [0xcb3d0ba1720380dd, 0xd2d852caf9274ade]),
		(255, [0x59eecc984a0ecf02, 0xa7e55559dfa1ab3d]),
		(256, [0xb738b846ffdf9dc0, 0xd17809b4c9c19667]),
	];
	for (len, digest) in digests {
		let bytes: Vec<u8> = (0..len).map(|i| i as u8).collect();
		assert_eq!(Engine::Portable.digest(&Raw(&bytes)), digest, "{len} bytes");
	}
}

/// The hash the CPU's instructions compute, from the AES standard's own definitions.
#[cfg(all(
	any(target_arch = "aarch64", target_arch = "x86_64"),
	target_endian = "little",
	not(miri)
))]
mod model {
	use crate::hash::Block;
	use crate::hash::aes::{KEYS, START};

	fn number([low, high]: Block) -> u128 {
		u128::from(low) | u128::from(high) << 64
	}

	/// Multiply in AES's field.
	fn times(mut a: u8, mut b: u8) -> u8 {
		let mut product = 0;
		while b != 0 {
			if b & 1 != 0 {
				product ^= a;
			}
			a = a << 1 ^ if a & 0x80 != 0 { 0x1b } else { 0 };
			b >>= 1;
		}
		product
	}

	fn sbox() -> [u8; 256] {
		std::array::from_fn(|x| {
			let inverse = (0..=255).find(|&y| times(x as u8, y) == 1).unwrap_or(0);
			(0..5).fold(0x63, |all, turn| all ^ inverse.rotate_left(turn))
		})
	}

	fn permute(sbox: &[u8; 256], mut block: u128) -> u128 {
		for key in [0].into_iter().chain(KEYS.map(number)) {
			let bytes = (block ^ key).to_le_bytes();
			// Byte `row` of a column comes from `row` columns on.
			let shifted: [u8; 16] = std::array::from_fn(|i| sbox[bytes[(i + 4 * (i % 4)) % 16] as usize]);
			block = u128::from_le_bytes(std::array::from_fn(|i| {
				let at = |step| shifted[i / 4 * 4 + (i + step) % 4];
				times(at(0), 2) ^ times(at(1), 3) ^ at(2) ^ at(3)
			}));
		}
		block
	}

	pub(super) fn digest(sbox: &[u8; 256], bytes: &[u8]) -> [u64; 2] {
		let mut b = START.map(number).to_vec();
		let mut push = |block| b.push(b[b.len() - 1] ^ permute(sbox, b[b.len() - 2] ^ block));
		for chunk in bytes.chunks(16) {
			let mut block = [0; 16];
			block[..chunk.len()].copy_from_slice(chunk);
			push(u128::from_le_bytes(block));
		}
		push(bytes.len() as u128);
		let digest = b[b.len() - 1];
		[digest as u64, (digest >> 64) as u64]
	}

	#[test]
	fn aes_matches_the_standard() {
		#[cfg(target_arch = "aarch64")]
		let has_aes = std::arch::is_aarch64_feature_detected!("aes");
		#[cfg(target_arch = "x86_64")]
		let has_aes = std::arch::is_x86_feature_detected!("aes");
		let engine = crate::hash::Engine::detect();
		assert_eq!(matches!(engine, crate::hash::Engine::Aes(_)), has_aes);
		if !has_aes {
			return;
		}
		let sbox = sbox();
		// FIPS 197, figure 7.
		assert_eq!([sbox[0x00], sbox[0x53], sbox[0xff]], [0x63, 0xed, 0x16]);
		let mut random = super::Random(1);
		for len in (0..=100).chain([255, 256, 4096]) {
			let bytes = random.bytes(len);
			assert_eq!(engine.digest(&super::Raw(&bytes)), digest(&sbox, &bytes), "{len} bytes");
		}
	}
}

/// Feeds its bytes in writes of every kind, split by a seed.
struct Split<'a>(&'a [u8], u64);

impl Hash for Split<'_> {
	fn hash<H: Hasher>(&self, state: &mut H) {
		let mut random = Random(self.1);
		let mut bytes = self.0;
		while !bytes.is_empty() {
			macro_rules! number {
				($write:ident, $int:ty) => {
					if let Some((value, rest)) = bytes.split_first_chunk() {
						state.$write(<$int>::from_ne_bytes(*value));
						bytes = rest;
					}
				};
			}
			match random.next() >> 60 {
				0 => number!(write_u8, u8),
				1 => number!(write_u16, u16),
				2 => number!(write_u32, u32),
				3 => number!(write_u64, u64),
				4 => number!(write_u128, u128),
				5 => number!(write_usize, usize),
				6 => number!(write_i8, i8),
				7 => number!(write_i16, i16),
				8 => number!(write_i32, i32),
				9 => number!(write_i64, i64),
				10 => number!(write_i128, i128),
				11 => number!(write_isize, isize),
				_ => {
					let (value, rest) = bytes.split_at(random.next() as usize % (bytes.len() + 1));
					state.write(value);
					bytes = rest;
				}
			}
		}
	}
}

#[test]
fn splitting_writes_changes_nothing() {
	let mut random = Random(2);
	for engine in engines() {
		for len in 0..if cfg!(miri) { 40 } else { 200 } {
			let bytes = random.bytes(len);
			for _ in 0..8 {
				let split = Split(&bytes, random.next());
				assert_eq!(engine.digest(&split), engine.digest(&Raw(&bytes)), "{len} bytes");
			}
		}
	}
}

/// A state may hash a part of itself to a `u64` through the hasher it is given.
#[test]
fn finish_reads_without_resetting() {
	struct Finishes;
	impl Hash for Finishes {
		fn hash<H: Hasher>(&self, state: &mut H) {
			state.write_u8(1);
			assert_eq!(state.finish(), state.finish());
			state.write_u8(2);
		}
	}
	for engine in engines() {
		assert_eq!(engine.digest(&Finishes), engine.digest(&Raw(&[1, 2])));
	}
}

/// Flipping any input bit flips each output bit about half the time, for every length up to
/// four blocks, so no block, lane or tail reaches the digest without full diffusion.
#[test]
fn every_input_bit_flips_every_output_bit_evenly() {
	const SAMPLES: usize = 256;
	let lengths: &[usize] = if cfg!(miri) {
		&[1]
	} else {
		&[1, 7, 8, 15, 16, 17, 32, 33, 48, 64]
	};
	let mut random = Random(3);
	for engine in engines() {
		for &len in lengths {
			let mut flips = vec![[0usize; 128]; 8 * len];
			for _ in 0..SAMPLES {
				let mut bytes = random.bytes(len);
				let before = engine.digest(&Raw(&bytes));
				for (bit, flips) in flips.iter_mut().enumerate() {
					bytes[bit / 8] ^= 1 << (bit % 8);
					let after = engine.digest(&Raw(&bytes));
					bytes[bit / 8] ^= 1 << (bit % 8);
					for (out, flips) in flips.iter_mut().enumerate() {
						*flips += ((before[out / 64] ^ after[out / 64]) >> (out % 64) & 1) as usize;
					}
				}
			}
			// Seven standard deviations, `sqrt(SAMPLES) / 2` each, from half.
			let spread = 7 * 8;
			for (bit, flips) in flips.iter().enumerate() {
				for (out, &flips) in flips.iter().enumerate() {
					assert!(
						flips.abs_diff(SAMPLES / 2) < spread,
						"input bit {bit} of {len} bytes flipped output bit {out} {flips} times of {SAMPLES}"
					);
				}
			}
		}
	}
}

#[test]
fn lengths_are_told_apart() {
	for engine in engines() {
		let zeros = [0; 100];
		let mut digests: HashSet<_> = (0..=100).map(|len| engine.digest(&Raw(&zeros[..len]))).collect();
		assert_eq!(digests.len(), 101);
		// The same elements, split differently between two fields.
		let items = [7u8; 40];
		for split in 0..=40 {
			assert!(
				digests.insert(engine.digest(&items.split_at(split))),
				"split at {split}"
			);
		}
	}
}

/// Differences built to cancel, as they would were a block absorbed with fewer rounds: one round
/// takes a one-byte difference to a multiple of (2, 1, 1, 3) down one column, which a next block
/// differing by just that undoes. Each input differs in a byte of the first block, maybe in
/// the same byte of the second, and by such a column in the second or third.
fn column_differences_do_not_cancel(shard: usize) {
	let first = shard * 16 / SHARDS;
	let positions = first..if cfg!(miri) { first + 1 } else { first + 16 / SHARDS };
	let steps = if cfg!(miri) { 64 } else { 1 };
	for engine in engines() {
		for position in positions.clone() {
			// ShiftRows moves the byte to this column, where MixColumns spreads it.
			let column = (position / 4 + 4 - position % 4) % 4;
			for second in (0..=255u8).step_by(steps) {
				// A digest per value of the second block, so each output difference is met.
				let mut blocks = [0u8; 48];
				blocks[16 + position] = second;
				let clean = engine.digest(&Raw(&blocks));
				blocks[position] ^= 1;
				for (twice, target) in [(false, 16), (true, 32)] {
					blocks[16 + position] = second ^ u8::from(twice);
					for sigma in (1..=255u8).step_by(steps) {
						let double = sigma << 1 ^ if sigma & 0x80 != 0 { 0x1b } else { 0 };
						let mut spread = [double, sigma, sigma, double ^ sigma];
						spread.rotate_right(position % 4);
						let at = target + 4 * column;
						for (byte, delta) in blocks[at..at + 4].iter_mut().zip(spread) {
							*byte ^= delta;
						}
						assert_ne!(engine.digest(&Raw(&blocks)), clean, "byte {position}, {twice}, {sigma}");
						for (byte, delta) in blocks[at..at + 4].iter_mut().zip(spread) {
							*byte ^= delta;
						}
					}
				}
			}
		}
	}
}

shards!(column_differences_do_not_cancel);

/// States of small integers, as models have, collide in each 32 bits of a digest about as often
/// as random numbers do. `state` takes six bits of its number per counter.
fn small_integers_hash_like_random_numbers<T: Hash>(state: impl Fn([u64; 3]) -> T) {
	let count = if cfg!(miri) { 1 << 6 } else { 1 << 18 };
	for engine in engines() {
		let digests: Vec<_> = (0..count)
			.map(|i: u64| engine.digest(&state([i & 63, i >> 6 & 63, i >> 12 & 63])))
			.collect();
		for part in 0..4 {
			let words = digests
				.iter()
				.map(|digest| (digest[part / 2] >> (32 * (part % 2))) as u32);
			let collisions = digests.len() - words.collect::<HashSet<_>>().len();
			// Random numbers collide 2^18 × 2^18 / 2^33 = 8 times, give or take 2.8.
			assert!(collisions < 28, "{collisions} collisions in part {part}");
		}
	}
}

#[test]
fn small_integers_in_bytes_hash_like_random_numbers() {
	small_integers_hash_like_random_numbers(|at| at.map(|n| n as u8));
}

#[test]
fn small_integers_in_a_block_each_hash_like_random_numbers() {
	small_integers_hash_like_random_numbers(|[a, b, c]| [a, 0, b, 0, c, 0]);
}

#[test]
fn small_integers_far_apart_hash_like_random_numbers() {
	small_integers_hash_like_random_numbers(|at| {
		let mut state = [0u64; 64];
		[state[0], state[31], state[63]] = at;
		state
	});
}

#[test]
fn small_integers_in_vectors_hash_like_random_numbers() {
	small_integers_hash_like_random_numbers(|[a, b, c]| (vec![a as u8; b as usize + 1], c));
}
