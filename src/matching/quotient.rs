//! A set of 128-bit fingerprints that stores no bit twice: a [shard](super::Shards)
//! already fixes some, and the slot a fingerprint belongs in fixes more.

use super::SHARD_BITS;

/// One shard's fingerprints, in two quotient filters rather than one, so memory never doubles
/// at once: once the first fills up it is frozen and a second takes the rest, a quarter of its
/// size and then half, until both are full and merge into one twice the first's size.
///
/// Every fingerprint kept shares the shard bits, which are not kept.
pub(crate) struct Fingerprints {
	first: Filter,
	second: Option<Filter>,
}

impl Default for Fingerprints {
	fn default() -> Self {
		Self {
			first: Filter::new(MIN_SLOT_BITS),
			second: None,
		}
	}
}

impl Fingerprints {
	/// Add `probe`, returning whether it is new.
	pub(crate) fn insert(&mut self, probe: [u64; 2]) -> bool {
		let value = Value::new(probe);
		let last = self.second.as_ref().unwrap_or(&self.first);
		let Some(vacancy) = last.vacancy(value) else {
			return false;
		};
		if self.second.is_some() && self.first.contains(value) {
			return false;
		}
		if last.len == last.capacity() {
			self.grow();
			return self.insert(probe);
		}
		self.second.as_mut().unwrap_or(&mut self.first).add(vacancy);
		true
	}

	pub(crate) fn contains(&self, probe: [u64; 2]) -> bool {
		let value = Value::new(probe);
		// The second first, as a search meets the states it found last more than others.
		self.second.as_ref().is_some_and(|second| second.contains(value)) || self.first.contains(value)
	}

	pub(crate) fn len(&self) -> usize {
		let second = self.second.as_ref().map_or(0, |second| second.len);
		self.first.len as usize + second as usize
	}

	/// Make room for another fingerprint once both filters are full.
	#[cold]
	#[inline(never)]
	fn grow(&mut self) {
		let slot_bits = self.first.slot_bits;
		self.second = match self.second.take() {
			None => Some(Filter::new(slot_bits - 2)),
			Some(second) if second.slot_bits == slot_bits - 2 => Some(Filter::merge(slot_bits - 1, &[&second])),
			Some(second) => {
				self.first = Filter::merge(slot_bits + 1, &[&self.first, &second]);
				None
			}
		};
	}
}

/// The bits of a fingerprint its shard does not fix, the [`HIGH_BITS`] choosing a slot first.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
struct Value {
	high: u64,
	low: u64,
}

/// The bits of [`Value::high`].
const HIGH_BITS: u32 = 64 - SHARD_BITS;

impl Value {
	fn new(probe: [u64; 2]) -> Self {
		Self {
			high: probe[1] & u64::MAX >> SHARD_BITS,
			low: probe[0],
		}
	}
}

/// The slots of the smallest filter, as a power of two, enough for a second a quarter its size.
const MIN_SLOT_BITS: u32 = 4;

/// The words marking each 64 slots.
const MARKS: usize = 3;
/// Whether some value's home is this slot, wherever it is kept.
const OCCUPIED: usize = 0;
/// Whether this slot's value has the same home as the one before it.
const CONTINUATION: usize = 1;
/// Whether this slot's value is kept away from its home.
const SHIFTED: usize = 2;

/// A quotient filter, after Bender et al., "Don't Thrash: How to Cache Your Hash on Flash".
///
/// The top bits of a value name its home slot, and only the rest, its remainder, is kept, in
/// the home or a slot after it, wrapping at the end. Values are kept in the order of their
/// homes, so those of one home form a run, and three marks per slot tell every value's home
/// back: no two values are ever confused. A run with no empty slot between it and the one
/// before continues a cluster, whose first value is at home.
struct Filter {
	/// The marks of every 64 slots, then the remainders, packed.
	words: Box<[u64]>,
	/// The number of slots, as a power of two.
	slot_bits: u32,
	len: u32,
}

/// Where a value not kept belongs.
struct Vacancy {
	home: usize,
	remainder: Value,
	/// Where the run of `home` starts, if it has one.
	run: Option<usize>,
}

impl Filter {
	fn new(slot_bits: u32) -> Self {
		// A slot index and `len` fit a `u32`, and a remainder spans over a word, as `shift` needs.
		assert!(slot_bits <= 32, "a shard of over 2^32 fingerprints");
		let slots = 1usize << slot_bits;
		let remainders = (slots * (64 + HIGH_BITS - slot_bits) as usize).div_ceil(64);
		// Two words past the last remainder, as each is read and written as three.
		let words = slots.div_ceil(64) * MARKS + remainders + 2;
		Self {
			words: vec![0; words].into_boxed_slice(),
			slot_bits,
			len: 0,
		}
	}

	/// A filter of every value in `filters`, which share none.
	fn merge(slot_bits: u32, filters: &[&Self]) -> Self {
		let mut merged = Self::new(slot_bits);
		for filter in filters {
			filter.for_each(|value| {
				let (home, remainder) = merged.split(value);
				let run = merged.mark(home, OCCUPIED).then(|| merged.run(home));
				merged.add(Vacancy { home, remainder, run });
			});
		}
		merged
	}

	/// How many values it takes, always leaving a slot empty, so every cluster ends.
	fn capacity(&self) -> u32 {
		// Seven eighths, as `hashbrown` fills a table.
		(7u64 << self.slot_bits >> 3) as u32
	}

	/// Where `value` belongs, or `None` if it is kept.
	fn vacancy(&self, value: Value) -> Option<Vacancy> {
		let (home, remainder) = self.split(value);
		self.fetch(home);
		let run = self.mark(home, OCCUPIED).then(|| self.run(home));
		if run.is_some_and(|run| self.run_contains(run, remainder)) {
			return None;
		}
		Some(Vacancy { home, remainder, run })
	}

	fn contains(&self, value: Value) -> bool {
		self.vacancy(value).is_none()
	}

	/// Add a value that was not kept.
	fn add(&mut self, Vacancy { home, remainder, run }: Vacancy) {
		debug_assert!(self.len < self.capacity());
		self.len += 1;
		let empty = self.is_empty(home);
		self.set_mark(home, OCCUPIED);
		if empty {
			self.set_remainder(home, remainder);
			return;
		}
		// The value starts its run, moving any already there, as a run's order is free.
		let start = run.unwrap_or_else(|| self.run(home));
		self.open(start);
		if run.is_some() {
			self.set_mark(self.after(start), CONTINUATION);
		}
		if start != home {
			self.set_mark(start, SHIFTED);
		}
		self.set_remainder(start, remainder);
	}

	/// Call `visit` with every value, in the order of their homes but for where they wrap.
	fn for_each(&self, mut visit: impl FnMut(Value)) {
		let slots = 1usize << self.slot_bits;
		// Past an empty slot, so the first value found starts a cluster.
		let empty = (0..slots).find(|&slot| self.is_empty(slot)).expect("an empty slot");
		let mut home = empty;
		for slot in (empty + 1..slots).chain(0..empty) {
			if self.is_empty(slot) {
				continue;
			}
			if !self.mark(slot, SHIFTED) {
				home = slot;
			} else if !self.mark(slot, CONTINUATION) {
				home = self.after(home);
				while !self.mark(home, OCCUPIED) {
					home = self.after(home);
				}
			}
			let mut value = self.remainder(slot);
			value.high |= (home as u64) << self.high_bits();
			visit(value);
		}
	}

	/// The home slot and remainder of `value`.
	fn split(&self, value: Value) -> (usize, Value) {
		let home = value.high >> self.high_bits();
		let remainder = Value {
			high: value.high & self.high_mask(),
			..value
		};
		(home as usize, remainder)
	}

	/// The bits of a remainder past its low word.
	fn high_bits(&self) -> u32 {
		HIGH_BITS - self.slot_bits
	}

	fn high_mask(&self) -> u64 {
		(1 << self.high_bits()) - 1
	}

	fn after(&self, slot: usize) -> usize {
		(slot + 1) & ((1 << self.slot_bits) - 1)
	}

	/// How many blocks of up to 64 slots there are, a power of two.
	fn blocks(&self) -> usize {
		(1usize << self.slot_bits).div_ceil(64)
	}

	/// The slots of a block, all 64 but in a filter smaller than that.
	fn block_slots(&self) -> u64 {
		u64::MAX >> (64 - (1u64 << self.slot_bits.min(6)))
	}

	fn is_empty(&self, slot: usize) -> bool {
		self.used(slot / 64) >> (slot % 64) & 1 == 0
	}

	/// The slots of `block` keeping a value.
	fn used(&self, block: usize) -> u64 {
		let marks = &self.words[block * MARKS..][..MARKS];
		marks[OCCUPIED] | marks[CONTINUATION] | marks[SHIFTED]
	}

	fn mark(&self, slot: usize, mark: usize) -> bool {
		self.words[slot / 64 * MARKS + mark] >> (slot % 64) & 1 == 1
	}

	fn set_mark(&mut self, slot: usize, mark: usize) {
		self.words[slot / 64 * MARKS + mark] |= 1 << (slot % 64);
	}

	/// Where the run of `home`, a slot marked occupied and in use, starts, or belongs if it has
	/// no value yet.
	fn run(&self, home: usize) -> usize {
		let blocks = self.blocks();
		// Back to the start of the cluster, counting the homes with runs from there to `home`.
		let mut runs = 0;
		let mut block = home / 64;
		let mut slots = u64::MAX >> (63 - home % 64);
		let start = loop {
			let marks = &self.words[block * MARKS..][..MARKS];
			let starts = !marks[SHIFTED] & slots;
			if starts != 0 {
				let start = starts.ilog2();
				runs += (marks[OCCUPIED] & slots & u64::MAX << start).count_ones();
				break start;
			}
			runs += (marks[OCCUPIED] & slots).count_ones();
			block = block.wrapping_sub(1) & (blocks - 1);
			slots = self.block_slots();
		};
		// Forward past as many runs, less one. The empty slot after the cluster counts as one more.
		slots = self.block_slots() & u64::MAX << start;
		loop {
			let mut heads = !self.words[block * MARKS + CONTINUATION] & slots;
			let count = heads.count_ones();
			if runs <= count {
				for _ in 1..runs {
					heads &= heads - 1;
				}
				return block * 64 + heads.trailing_zeros() as usize;
			}
			runs -= count;
			block = (block + 1) & (blocks - 1);
			slots = self.block_slots();
		}
	}

	/// Whether the run at `slot` has `remainder`.
	fn run_contains(&self, mut slot: usize, remainder: Value) -> bool {
		loop {
			if self.remainder(slot) == remainder {
				return true;
			}
			slot = self.after(slot);
			if !self.mark(slot, CONTINUATION) {
				return false;
			}
		}
	}

	/// Move the values from `slot` to the next empty one along by one, leaving `slot`'s
	/// remainder stale and it marked as starting a run at home.
	fn open(&mut self, slot: usize) {
		let last = self.block_slots().ilog2();
		let mut block = slot / 64;
		let mut from = slot % 64;
		let mut carry = 0;
		let end = loop {
			let empty = !self.used(block) & self.block_slots() & u64::MAX << from;
			let to = if empty == 0 { last } else { empty.trailing_zeros() };
			let moved = u64::MAX >> (63 - to) & u64::MAX << from;
			let marks = &mut self.words[block * MARKS..][..MARKS];
			let continuations = marks[CONTINUATION] & moved;
			marks[CONTINUATION] = marks[CONTINUATION] & !moved | (continuations << 1 | carry) & moved;
			marks[SHIFTED] |= moved;
			if empty != 0 {
				break block * 64 + to as usize;
			}
			carry = continuations >> last;
			block = (block + 1) & (self.blocks() - 1);
			from = 0;
		};
		self.words[slot / 64 * MARKS + SHIFTED] &= !(1 << (slot % 64));
		if end < slot {
			let last = (1 << self.slot_bits) - 1;
			self.shift(0, end);
			self.set_remainder(0, self.remainder(last));
			self.shift(slot, last);
		} else {
			self.shift(slot, end);
		}
	}

	/// Start loading the remainder at `home`, near where any value of that home is, before the
	/// marks that say just where: both likely miss the cache, and this way at once.
	fn fetch(&self, home: usize) {
		std::hint::black_box(self.words[self.position(home).0]);
	}

	/// The word and the bit in it where the remainder of `slot` starts.
	fn position(&self, slot: usize) -> (usize, u32) {
		let bit = slot * (64 + self.high_bits()) as usize;
		(self.blocks() * MARKS + bit / 64, (bit % 64) as u32)
	}

	fn remainder(&self, slot: usize) -> Value {
		let (word, bit) = self.position(slot);
		let words = &self.words[word..][..3];
		// Shifted left in two steps, as `bit` may be 0.
		Value {
			low: words[0] >> bit | words[1] << 1 << (63 - bit),
			high: (words[1] >> bit | words[2] << 1 << (63 - bit)) & self.high_mask(),
		}
	}

	fn set_remainder(&mut self, slot: usize, remainder: Value) {
		let (word, bit) = self.position(slot);
		let spread = |value: Value| {
			let carry = value.low >> 1 >> (63 - bit);
			let last = value.high >> 1 >> (63 - bit);
			[value.low << bit, value.high << bit | carry, last]
		};
		let clear = spread(Value {
			high: self.high_mask(),
			low: u64::MAX,
		});
		let words = &mut self.words[word..][..3];
		for ((word, clear), set) in words.iter_mut().zip(clear).zip(spread(remainder)) {
			*word = *word & !clear | set;
		}
	}

	/// Copy the remainders of slots `from..to` one slot along.
	fn shift(&mut self, from: usize, to: usize) {
		if from == to {
			return;
		}
		let high_bits = self.high_bits();
		let (first, low) = self.position(from + 1);
		let (last, high) = self.position(to + 1);
		// A remainder is over a word long and under two, so each word gets bits of the two before
		// it. `first` is past the first word of `from`, itself past the marks.
		let words = &mut self.words[first - 2..=last];
		let last = words.len() - 1;
		// The bits of the first and last words outside the slots written.
		let (below, above) = (!(u64::MAX << low), u64::MAX << high);
		let (kept_low, kept_high) = (words[2] & below, words[last] & above);
		for word in (2..=last).rev() {
			words[word] = words[word - 1] << high_bits | words[word - 2] >> (64 - high_bits);
		}
		words[2] = words[2] & !below | kept_low;
		words[last] = words[last] & !above | kept_high;
	}
}

#[cfg(test)]
mod test;
