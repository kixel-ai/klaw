//! The AES hash on the CPU's AES instructions.

#![allow(
	unsafe_code,
	reason = "CPU-detected AES SIMD intrinsics with verified safety preconditions"
)]

use std::hash::{Hash, Hasher};

use super::{BATCH, Block, Buffer, Core};

#[cfg(target_arch = "aarch64")]
use std::arch::aarch64::*;
#[cfg(target_arch = "x86_64")]
use std::arch::x86_64::*;

/// The first two values of `b`, then the keys of the last three rounds, a block's own value
/// being the first's: the hexadecimal digits of π.
pub(super) const START: [Block; 2] = [
	[0x243f_6a88_85a3_08d3, 0x1319_8a2e_0370_7344],
	[0xa409_3822_299f_31d0, 0x082e_fa98_ec4e_6c89],
];
pub(super) const KEYS: [Block; 3] = [
	[0x4528_21e6_38d0_1377, 0xbe54_66cf_34e9_0c6c],
	[0xc0ac_29b7_c97c_50dd, 0x3f84_d5b5_b547_0917],
	[0x9216_d5d9_8979_fb1b, 0xd131_0ba6_98df_b5ac],
];

/// [`START`] in vectors, made at compile time, as loading them costs a dev build, which compiles
/// [`digest`] unoptimized, several calls a hash.
// SAFETY: a block has a vector's size and any bits are a vector. Its words lie in memory as a
// vector's do, since this is compiled only for little-endian targets.
const LOADED: [Vector; 2] = unsafe { std::mem::transmute(START) };

/// Proof that this CPU has AES instructions.
#[derive(Clone, Copy)]
pub(crate) struct Detected(());

impl Detected {
	pub(super) fn new() -> Option<Self> {
		#[cfg(target_arch = "aarch64")]
		let detected = std::arch::is_aarch64_feature_detected!("aes");
		#[cfg(target_arch = "x86_64")]
		let detected = std::arch::is_x86_feature_detected!("aes");
		detected.then_some(Self(()))
	}

	#[inline]
	pub(super) fn digest<T: Hash + ?Sized>(self, value: &T) -> [u64; 2] {
		// SAFETY: `self` is made only once the CPU is found to have AES instructions.
		unsafe { digest(value) }
	}
}

/// Hash `value` where the compiler may inline both its `Hash` and the AES instructions.
#[target_feature(enable = "aes")]
fn digest<T: Hash + ?Sized>(value: &T) -> [u64; 2] {
	let mut buffer = Buffer::<Aes>::new(Aes(LOADED));
	value.hash(&mut buffer);
	buffer.digest()
}

/// The last two values of `b`, made only in [`digest`], so holding one proves the CPU has AES
/// instructions.
#[derive(Clone, Copy)]
struct Aes([Vector; 2]);

buffer!(Aes);

impl Core for Aes {
	#[inline(always)]
	fn absorb(&mut self, blocks: &[Block]) {
		// SAFETY: an `Aes` is made only where the CPU has AES instructions.
		self.0 = unsafe { absorb(self.0, blocks) };
	}

	#[inline(always)]
	fn finish(self, blocks: &[Block], last: Block, len: u64) -> [u64; 2] {
		// SAFETY: an `Aes` is made only where the CPU has AES instructions.
		unsafe { finish(self.0, blocks, last, len) }
	}
}

#[inline]
#[target_feature(enable = "aes")]
fn absorb([mut prior, mut last]: [Vector; 2], blocks: &[Block]) -> [Vector; 2] {
	for &block in blocks {
		(prior, last) = (last, xor(last, permute(prior, load(block))));
	}
	[prior, last]
}

#[inline]
#[target_feature(enable = "aes")]
fn finish([mut prior, mut last]: [Vector; 2], blocks: &[Block], tail: Block, len: u64) -> [u64; 2] {
	for &block in blocks {
		(prior, last) = (last, xor(last, permute(prior, load(block))));
	}
	if !len.is_multiple_of(16) {
		(prior, last) = (last, xor(last, permute(prior, load(tail))));
	}
	store(xor(last, permute(prior, load([len, 0]))))
}

#[cfg(target_arch = "aarch64")]
type Vector = uint8x16_t;
#[cfg(target_arch = "x86_64")]
type Vector = __m128i;

#[inline(always)]
#[target_feature(enable = "aes")]
fn load([low, high]: Block) -> Vector {
	#[cfg(target_arch = "aarch64")]
	return vreinterpretq_u8_u64(vcombine_u64(vcreate_u64(low), vcreate_u64(high)));
	#[cfg(target_arch = "x86_64")]
	return _mm_set_epi64x(high as i64, low as i64);
}

#[inline(always)]
#[target_feature(enable = "aes")]
fn store(vector: Vector) -> [u64; 2] {
	#[cfg(target_arch = "aarch64")]
	{
		let words = vreinterpretq_u64_u8(vector);
		[vgetq_lane_u64::<0>(words), vgetq_lane_u64::<1>(words)]
	}
	#[cfg(target_arch = "x86_64")]
	[
		_mm_cvtsi128_si64(vector) as u64,
		_mm_cvtsi128_si64(_mm_unpackhi_epi64(vector, vector)) as u64,
	]
}

#[inline(always)]
#[target_feature(enable = "aes")]
fn xor(a: Vector, b: Vector) -> Vector {
	#[cfg(target_arch = "aarch64")]
	return veorq_u8(a, b);
	#[cfg(target_arch = "x86_64")]
	return _mm_xor_si128(a, b);
}

/// Four AES rounds of `a ^ b`, each adding its key first.
#[inline(always)]
#[target_feature(enable = "aes")]
fn permute(a: Vector, b: Vector) -> Vector {
	#[cfg(target_arch = "aarch64")]
	{
		// `AESE` adds a key before the round, so it takes `b` as the first.
		let first = vaesmcq_u8(vaeseq_u8(a, b));
		KEYS.iter()
			.fold(first, |state, &key| vaesmcq_u8(vaeseq_u8(state, load(key))))
	}
	#[cfg(target_arch = "x86_64")]
	{
		// `AESENC` adds a key after the round, so each takes the next one's.
		let [second, third, fourth] = KEYS;
		[second, third, fourth, [0; 2]]
			.iter()
			.fold(_mm_xor_si128(a, b), |state, &key| _mm_aesenc_si128(state, load(key)))
	}
}
