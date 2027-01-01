//! Bounded checks for equal states or keys that their hashes tell apart.

use super::Fingerprint;

const SAMPLED: usize = 256;

/// Keep the first 256 permanently, plus a reservoir of the same size over the rest.
/// Store state or key numbers so sampling a deep path never has to format or copy it.
pub(crate) struct Sample<T> {
	first: Vec<(T, Fingerprint, usize)>,
	later: Vec<(T, Fingerprint, usize)>,
	random: u64,
}

impl<T: Clone + Eq> Sample<T> {
	pub(crate) fn new() -> Self {
		Self {
			first: Vec::new(),
			later: Vec::new(),
			random: 0x243f_6a88_85a3_08d3,
		}
	}

	/// The number of one kept that equals `new` but not its `hash`. A hash table
	/// finds such a conflict only if the two happen to probe the same place.
	pub(crate) fn conflict(&self, new: &T, hash: Fingerprint) -> Option<usize> {
		self.first
			.iter()
			.chain(&self.later)
			.find_map(|(kept, other, at)| (*other != hash && kept == new).then_some(*at))
	}

	/// Called once per new state or key, numbered consecutively from zero.
	pub(crate) fn keep(&mut self, new: &T, hash: Fingerprint, index: usize) {
		let entry = || (new.clone(), hash, index);
		if self.first.len() < SAMPLED {
			self.first.push(entry());
		} else if self.later.len() < SAMPLED {
			self.later.push(entry());
		} else {
			// Algorithm R: the nth item after the prefix replaces each slot with
			// probability 1/n. Check for conflicts before replacing an entry.
			let slot = self.below((index - SAMPLED + 1) as u64);
			if slot < SAMPLED as u64 {
				self.later[slot as usize] = entry();
			}
		}
	}

	/// Values retained by the fixed-prefix and reservoir sample.
	pub(crate) fn values(&self) -> impl Iterator<Item = &T> {
		self.first.iter().chain(&self.later).map(|(value, _, _)| value)
	}

	/// Fixed-seed SplitMix64. Reject the incomplete range to avoid modulo bias.
	fn below(&mut self, n: u64) -> u64 {
		let skip = n.wrapping_neg() % n;
		loop {
			self.random = self.random.wrapping_add(0x9e37_79b9_7f4a_7c15);
			let mut x = self.random;
			x = (x ^ x >> 30).wrapping_mul(0xbf58_476d_1ce4_e5b9);
			x = (x ^ x >> 27).wrapping_mul(0x94d0_49bb_1331_11eb);
			x ^= x >> 31;
			if x >= skip {
				return x % n;
			}
		}
	}
}

#[cfg(test)]
mod test;
