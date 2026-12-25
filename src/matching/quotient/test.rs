use std::collections::HashSet;

use super::{Filter, Fingerprints, HIGH_BITS, SHARD_BITS, Value};

/// A reproducible stream of 64-bit words (SplitMix64).
struct Random(u64);

impl Random {
	fn next(&mut self) -> u64 {
		self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
		let mut x = self.0;
		x = (x ^ x >> 30).wrapping_mul(0xbf58_476d_1ce4_e5b9);
		x = (x ^ x >> 27).wrapping_mul(0x94d0_49bb_1331_11eb);
		x ^ x >> 31
	}

	/// A fingerprint of the first shard.
	fn probe(&mut self) -> [u64; 2] {
		[self.next(), self.next() >> SHARD_BITS]
	}
}

/// Fill a filter with values of `homes` homes from the last slot on, checking every answer, and
/// the values it gives back, against a plain set at each step.
fn matches_a_set(slot_bits: u32, homes: u64, random: &mut Random) {
	let mut filter = Filter::new(slot_bits);
	let mut set = HashSet::new();
	let high_bits = HIGH_BITS - slot_bits;
	let slots = 1u64 << slot_bits;
	while filter.len < filter.capacity() {
		// Around the end, so runs and clusters wrap, their remainders at the extremes, one bit
		// apart, or anything.
		let home = (slots - 1 + random.next() % homes) % slots;
		let (high, low) = match random.next() % 5 {
			0 => (0, random.next() % 2),
			1 => (u64::MAX, u64::MAX),
			2 => (0, 1 << (random.next() % 64)),
			3 => (1 << (random.next() % 64), 0),
			_ => (random.next(), random.next()),
		};
		let high = home << high_bits | high & ((1 << high_bits) - 1);
		let value = Value { high, low };
		let vacancy = filter.vacancy(value);
		assert_eq!(vacancy.is_some(), set.insert(value));
		if let Some(vacancy) = vacancy {
			filter.add(vacancy);
		}
		assert!(filter.contains(value));
		let mut kept = HashSet::new();
		filter.for_each(|value| assert!(kept.insert(value), "{value:?} given back twice"));
		assert_eq!(kept, set);
		assert_eq!(filter.len as usize, set.len());
		assert!(set.iter().all(|&value| filter.contains(value)));
	}
}

#[test]
fn a_filter_matches_a_set() {
	let mut random = Random(1);
	for slot_bits in 2..=8 {
		// From every value in a few long runs to the spread of a hash.
		for homes in [1, 2, 3, 7, 1 << (slot_bits - 1), 1 << slot_bits] {
			for _ in 0..if slot_bits < 7 { 8 } else { 1 } {
				matches_a_set(slot_bits, homes, &mut random);
			}
		}
	}
}

fn filters(fingerprints: &Fingerprints) -> impl Iterator<Item = &Filter> {
	std::iter::once(&fingerprints.first).chain(&fingerprints.second)
}

/// The bytes `fingerprints` keeps allocated.
fn size(fingerprints: &Fingerprints) -> usize {
	filters(fingerprints).map(|filter| size_of_val(&*filter.words)).sum()
}

#[test]
fn growing_keeps_every_fingerprint() {
	let mut random = Random(2);
	let mut fingerprints = Fingerprints::default();
	let mut set = HashSet::new();
	assert!(!fingerprints.contains([0; 2]));
	for n in 0..12_000 {
		let probe = random.probe();
		assert!(!fingerprints.contains(probe));
		assert!(fingerprints.insert(probe));
		assert!(!fingerprints.insert(probe));
		set.insert(probe);
		assert_eq!(fingerprints.len(), n + 1);
	}
	assert!(set.iter().all(|&probe| fingerprints.contains(probe)));
	for [first, second] in set {
		// Told apart from its neighbor in each bit.
		assert!((0..64).all(|bit| !fingerprints.contains([first ^ 1 << bit, second])));
		assert!((0..HIGH_BITS).all(|bit| !fingerprints.contains([first, second ^ 1 << bit])));
	}
}

#[test]
fn a_repeat_never_grows() {
	let mut random = Random(3);
	let mut fingerprints = Fingerprints::default();
	let mut probes = Vec::new();
	for _ in 0..1_000 {
		let probe = random.probe();
		fingerprints.insert(probe);
		probes.push(probe);
		let before = size(&fingerprints);
		assert!(probes.iter().all(|&probe| !fingerprints.insert(probe)));
		assert_eq!(size(&fingerprints), before);
	}
}

#[test]
fn memory_never_doubles_at_once() {
	let mut random = Random(4);
	let mut fingerprints = Fingerprints::default();
	let mut allocated = 0;
	// The bytes per fingerprint just before and just after each time a shard grows.
	let mut costs = Vec::new();
	for len in 1..=50_000 {
		let before = allocated;
		fingerprints.insert(random.probe());
		allocated = size(&fingerprints);
		if allocated != before && len > 5_000 {
			costs.push((before as f64 / f64::from(len - 1), allocated as f64 / f64::from(len)));
		}
	}
	assert!(!costs.is_empty());
	for (full, grown) in costs {
		// 118 bits less the home's, and 3 of marks, at a load of 7/8, or down to 3/4 of that.
		assert!(full < 15.8, "{full} bytes each when full");
		assert!(grown < 20.8, "{grown} bytes each once grown");
	}
}
