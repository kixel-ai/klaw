use std::collections::HashMap;

use super::{Compact, Note, Number, SHARDS, SPLIT, Visited, part};
use crate::hash::{Engine, Fingerprint};

/// A note that names `id`, where notes are kept.
fn note<N: Note>(id: u64) -> N {
	N::new(0, !id as u32 as usize)
}

/// A fingerprint sharing its slot hash with three others, and its shard with more.
fn colliding(id: u64) -> Fingerprint {
	let mixed = |id: u64| id.wrapping_mul(0x9e37_79b9_7f4a_7c15);
	[mixed(id / 4), mixed(id / 64) ^ (id % 4)]
}

fn hashed(id: u64) -> Fingerprint {
	Engine::detect().digest(&id)
}

/// Insert a stream with repeats running well past the move into shards, checking every answer
/// against a plain map before and after it.
fn matches_a_map<N: Note + PartialEq + std::fmt::Debug>(print: fn(u64) -> Fingerprint) {
	let mut visited = Visited::<N>::new();
	let mut map = HashMap::new();
	let mut seed = 0x9e37_79b9_7f4a_7c15u64;
	for turn in 0..4 * SPLIT as u64 {
		seed ^= seed << 13;
		seed ^= seed >> 7;
		seed ^= seed << 17;
		// Drawn from three times the states kept at the move, so about a third repeat.
		let id = seed % (3 * SPLIT as u64);
		let known = map.get(&id).copied();
		assert_eq!(visited.find(print(id)), known, "{id}");
		assert_eq!(visited.note(print(id), note(turn)).err(), known, "{id}");
		let kept = *map.entry(id).or_insert_with(|| note(turn));
		assert_eq!(visited.find(print(id)), Some(kept), "{id}");
	}
	assert_eq!(visited.0.tables.len(), SHARDS);
	for id in 0..3 * SPLIT as u64 {
		assert_eq!(visited.find(print(id)), map.get(&id).copied(), "{id}");
	}
}

#[test]
fn visited_matches_a_map() {
	matches_a_map::<()>(hashed);
	matches_a_map::<()>(colliding);
}

#[test]
fn numbered_matches_a_map() {
	matches_a_map::<Number>(hashed);
	matches_a_map::<Number>(colliding);
}

/// Each state keeps the first number given it, however the tables split and join.
#[test]
fn numbers_stay_with_their_states() {
	for print in [hashed, colliding] {
		let mut visited = Visited::<Number>::new();
		for (round, count) in [1, 3, SHARDS / 16, SHARDS, 7].into_iter().enumerate() {
			let mut parts = visited.split(count);
			for id in 0..(round as u64 + 1) * (SPLIT as u64 / 2) {
				let print = print(id);
				let part = &mut parts[part(print, count)];
				let number = note::<Number>(id);
				let known = (id < round as u64 * (SPLIT as u64 / 2)).then_some(number);
				assert_eq!(part.find(print), known);
				let offer = if known.is_some() { Number::default() } else { number };
				assert_eq!(part.note(print, offer).err(), known);
				assert_eq!(part.find(print), Some(number));
			}
			visited = Visited::join(parts);
		}
		let kept: HashMap<_, _> = visited.into_chunks().into_iter().flatten().collect();
		let expected: HashMap<_, _> = (0..5 * (SPLIT as u64 / 2)).map(|id| (print(id), note(id))).collect();
		assert_eq!(kept, expected);
	}
}

#[test]
fn every_bit_of_a_fingerprint_counts() {
	fn counts<N: Note>() {
		// Exercise both shard selection and comparisons within a shard, from both
		// a non-zero base fingerprint and the out-of-band `[0, 0]` sentinel.
		for base in [[0x0123_4567_89ab_cdef, 0xfedc_ba98_7654_3210], super::EMPTY] {
			let mut seen = Visited::<N>::new();
			assert!(seen.note(base, N::default()).is_ok());
			assert!(seen.note(base, N::default()).is_err());
			for bit in 0..64 {
				for word in 0..2 {
					let mut other = base;
					other[word] ^= 1 << bit;
					assert!(seen.find(other).is_none(), "base {base:?} bit {bit} of word {word}");
					assert!(
						seen.note(other, N::default()).is_ok(),
						"base {base:?} bit {bit} of word {word}"
					);
				}
			}
			assert!(seen.find(base).is_some());
		}
	}
	counts::<()>();
	counts::<Number>();

	for base in [[0x0123_4567_89ab_cdef, 0xfedc_ba98_7654_3210], super::EMPTY] {
		let mut index = super::Index::new();
		assert_eq!(index.insert(base), Ok(0));
		assert_eq!(index.insert(base), Err(0));
		let mut next = 1u32;
		for bit in 0..64 {
			for word in 0..2 {
				let mut other = base;
				other[word] ^= 1 << bit;
				assert_eq!(index.find(other), None, "index bit {bit} of word {word}");
				assert_eq!(index.insert(other), Ok(next), "index bit {bit} of word {word}");
				next += 1;
			}
		}
		assert_eq!(index.find(base), Some(0));
	}
}

/// Split into any number of parts, whether or not it was sharded yet, each part answers for
/// the states it holds, takes new ones, and joins back into every state.
fn splits_and_joins<N: Note>(print: fn(u64) -> Fingerprint) {
	for states in [10, 2 * SPLIT as u64] {
		let mut visited = Visited::<N>::new();
		for id in 0..states {
			assert!(visited.note(print(id), N::default()).is_ok());
		}
		for (round, count) in [1, 2, 3, SHARDS / 16, SHARDS * 125 / 128, SHARDS, 5, 1]
			.into_iter()
			.enumerate()
		{
			let mut parts = visited.split(count);
			assert_eq!(parts.len(), count);
			let added = states + round as u64;
			for id in 0..=added {
				let print = print(id);
				let held = &mut parts[part(print, count)];
				assert_eq!(held.find(print).is_some(), id != added, "{id} of {count}");
				assert_eq!(held.note(print, N::default()).is_ok(), id == added, "{id} of {count}");
			}
			visited = Visited::join(parts);
		}
		for id in 0..states + 20 {
			assert_eq!(visited.find(print(id)).is_some(), id < states + 8, "{id}");
		}
	}
}

#[test]
fn visited_splits_and_joins() {
	splits_and_joins::<()>(hashed);
	splits_and_joins::<()>(colliding);
	splits_and_joins::<Number>(hashed);
	splits_and_joins::<Number>(colliding);
}

fn root() -> (usize, crate::search::Node, &'static ()) {
	(0, crate::search::Node { parent: 0, event: 0 }, &())
}

fn no_replay<K>(_: u32, _: u32, _: &(), _: &[(u32, u32)]) -> K {
	panic!("a shallow key needs no replay")
}

#[test]
fn exact_prefix_migrates_every_index_and_checks_every_bit() {
	use super::{Index, Prefix, Probe};
	use std::borrow::Cow;

	let engine = Engine::detect();
	let full = || {
		let mut prefix = Prefix::new();
		for id in 0..SPLIT {
			let key = Cow::Borrowed(&id);
			let print = engine.digest(&id);
			assert!(matches!(
				prefix.probe(key, print, engine, true, None, root, no_replay),
				Probe::New
			));
		}
		prefix
	};
	let mut prefix = full();
	// Same filter bits as an existing slot, different full fingerprint.
	let mut print = engine.digest(&0usize);
	print[1] ^= 1;
	assert!(matches!(
		prefix.probe(Cow::Owned(SPLIT), print, engine, true, None, root, no_replay),
		Probe::Miss
	));
	let plain = full().split::<Visited>(engine, |_, _| {});
	let numbered = full().split::<Visited<Number>>(engine, |_, _| {});
	let dense = full().split::<Index>(engine, |_, _| {});
	for id in (0..SPLIT).rev() {
		let print = engine.digest(&id);
		assert!(
			matches!(prefix.probe(Cow::Borrowed(&id), print, engine, false, None, root, no_replay), Probe::Hit(i) if i as usize == id)
		);
		assert_eq!(plain.find(print), Some(()));
		assert_eq!(numbered.find(print), Some(Number::new(0, id)));
		assert_eq!(dense.find(print), Some(id as u32));
	}
}

#[test]
fn exact_prefix_survives_unwinding_user_code() {
	use super::{Prefix, Probe};
	use crate::tests::message;
	use std::borrow::Cow;
	use std::cell::Cell;
	use std::hash::{Hash, Hasher};

	struct Key<'a>(u8, &'a Cell<&'static str>);
	impl Key<'_> {
		fn call(&self, what: &str) {
			assert_ne!(self.1.get(), what, "panic in {what}");
		}
	}
	impl Clone for Key<'_> {
		fn clone(&self) -> Self {
			self.call("clone");
			Self(self.0, self.1)
		}
	}
	impl Eq for Key<'_> {}
	impl PartialEq for Key<'_> {
		fn eq(&self, other: &Self) -> bool {
			self.call("eq");
			self.0 == other.0
		}
	}
	impl Hash for Key<'_> {
		fn hash<H: Hasher>(&self, h: &mut H) {
			self.call("hash");
			self.0.hash(h);
		}
	}
	impl Drop for Key<'_> {
		fn drop(&mut self) {
			self.call("drop");
		}
	}

	let fault = Cell::new("");
	let engine = Engine::detect();
	let mut prefix = Prefix::new();
	let key = Key(1, &fault);
	let other = Key(2, &fault);
	let a = engine.digest(&key);
	let b = engine.digest(&other);
	assert!(matches!(
		prefix.probe(Cow::Borrowed(&key), a, engine, true, None, root, no_replay),
		Probe::New
	));
	for what in ["clone", "hash", "eq", "drop"] {
		fault.set(what);
		let text = message(|| match what {
			"clone" => {
				let _ = prefix.probe(Cow::Borrowed(&other), b, engine, true, None, root, no_replay);
			}
			"hash" => {
				let _ = prefix.probe(Cow::Borrowed(&other), a, engine, false, None, root, no_replay);
			}
			"eq" => {
				let _ = prefix.probe(Cow::Borrowed(&key), a, engine, false, None, root, no_replay);
			}
			_ => {
				let _ = prefix.probe(Cow::Owned(key.clone()), a, engine, true, None, root, no_replay);
			}
		});
		fault.set("");
		assert!(text.contains(&format!("panic in {what}")), "{text}");
		assert_eq!(prefix.len(), 1);
		assert!(matches!(
			prefix.probe(Cow::Borrowed(&key), a, engine, false, None, root, no_replay),
			Probe::Hit(0)
		));
		assert!(matches!(
			prefix.probe(Cow::Borrowed(&other), b, engine, false, None, root, no_replay),
			Probe::Miss
		));
	}
	assert!(matches!(
		prefix.probe(Cow::Borrowed(&other), b, engine, true, None, root, no_replay),
		Probe::New
	));
	assert_eq!(
		prefix.split::<Visited<Number>>(engine, |_, _| {}).find(b),
		Some(Number::new(0, 1))
	);
}

#[test]
fn exact_prefix_handles_tag_collisions_without_false_hits() {
	use super::{Prefix, Probe};
	use crate::tests::message;
	use std::borrow::Cow;

	let engine = Engine::detect();
	let mut prefix = Prefix::<usize, ()>::new();
	// Same low word (identical 50-bit tag), distinct high word.
	let tag = engine.digest(&0usize)[0];
	let prints: Vec<Fingerprint> = (0..5usize).map(|i| [tag, i as u64 + 1]).collect();
	for (id, &print) in prints.iter().enumerate() {
		assert!(matches!(
			prefix.probe(Cow::Borrowed(&id), print, engine, true, None, root, no_replay),
			Probe::New
		));
	}
	for (id, &print) in prints.iter().enumerate() {
		assert!(
			matches!(prefix.probe(Cow::Borrowed(&id), print, engine, false, None, root, no_replay), Probe::Hit(i) if i as usize == id)
		);
	}
	// An unseen key sharing the tag misses without colliding.
	assert!(matches!(
		prefix.probe(Cow::Owned(99), [tag, 99], engine, false, None, root, no_replay),
		Probe::Miss
	));
	// A key whose real 128-bit fingerprint collides with an existing unequal key panics.
	let real = engine.digest(&0usize);
	let mut prefix = Prefix::<usize, ()>::new();
	assert!(matches!(
		prefix.probe(Cow::Owned(0), real, engine, true, None, root, no_replay),
		Probe::New
	));
	let text = message(|| {
		let _ = prefix.probe(Cow::Owned(1), real, engine, false, None, root, no_replay);
	});
	assert!(text.contains("Hash collision"), "{text}");
}

#[test]
fn exact_prefix_splits_with_deep_frames() {
	use super::{Index, Prefix, Probe};
	use crate::search::Node;
	use std::borrow::Cow;

	let engine = Engine::detect();
	let build = || {
		let mut prefix = Prefix::<Box<usize>, usize>::new();
		for id in 0..SPLIT {
			let key = Box::new(id);
			let print = engine.digest(&key);
			let via = Node {
				parent: id.saturating_sub(1) as u32,
				event: 0,
			};
			assert!(matches!(
				prefix.probe(
					Cow::Owned(key),
					print,
					engine,
					true,
					None,
					|| (id, via, &id),
					|_, cp, start, steps| Box::new(*start + steps.len() + usize::from(cp == u32::MAX)),
				),
				Probe::New
			));
		}
		assert!(!prefix.is_shallow(), "expected deep frames before split");
		prefix
	};

	let plain = build().split::<Visited>(engine, |_, _| {});
	let numbered = build().split::<Visited<Number>>(engine, |_, _| {});
	let dense = build().split::<Index>(engine, |_, _| {});
	for id in 0..SPLIT {
		let print = engine.digest(&Box::new(id));
		assert_eq!(plain.find(print), Some(()), "plain {id}");
		assert_eq!(numbered.find(print), Some(Number::new(0, id)), "numbered {id}");
		assert_eq!(dense.find(print), Some(id as u32), "dense {id}");
	}
}

#[test]
fn exact_prefix_caches_restored_deep_keys_and_checks_hash_on_replay() {
	use super::{Prefix, Probe};
	use crate::search::Node;
	use crate::tests::message;
	use std::borrow::Cow;
	use std::cell::Cell;

	let engine = Engine::detect();
	let mut prefix = Prefix::<Box<usize>, usize>::new();
	for id in 0..SPLIT {
		let key = Box::new(id);
		let print = engine.digest(&key);
		let via = Node {
			parent: id.saturating_sub(1) as u32,
			event: 0,
		};
		assert!(matches!(
			prefix.probe(
				Cow::Owned(key),
				print,
				engine,
				true,
				None,
				|| (id, via, &id),
				|_, _, _, _| unreachable!("unique insertions need no replay"),
			),
			Probe::New
		));
	}
	assert!(!prefix.is_shallow());
	// Target a deep index outside `recent`.
	let target = SPLIT.isqrt() / 2 + 1;
	let key = Box::new(target);
	let print = engine.digest(&key);
	let replays = Cell::new(0usize);
	for _ in 0..32 {
		assert!(matches!(
			prefix.probe(Cow::Borrowed(&key), print, engine, false, None, || unreachable!(), |_, _, start, steps| {
				replays.set(replays.get() + 1);
				Box::new(*start + steps.len())
			}),
			Probe::Hit(i) if i as usize == target
		));
	}
	assert_eq!(
		replays.get(),
		1,
		"restored deep key must be cached across repeated hits"
	);

	// A replay that returns a key with a changed hash still panics.
	let other = target + 1;
	let other_key = Box::new(other);
	let other_print = engine.digest(&other_key);
	let text = message(|| {
		let _ = prefix.probe(
			Cow::Borrowed(&other_key),
			other_print,
			engine,
			false,
			None,
			|| unreachable!(),
			|_, _, _, _| Box::new(other + 999),
		);
	});
	assert!(text.contains("Hash changed on prefix replay"), "{text}");
}

#[test]
fn bucket_sizing_stays_strictly_below_capacity_and_monotonic() {
	let mut cur = 0usize;
	for _ in 0..24 {
		let next = super::next_buckets(cur);
		assert!(next > cur, "growth must be monotonic: {cur} -> {next}");
		let l3 = super::bucket_limit::<3>(next) as usize;
		let l4 = super::bucket_limit::<4>(next) as usize;
		assert!(l3 > 0 && l3 < next * 3, "limit<3>({next}) = {l3}");
		assert!(l4 > 0 && l4 < next * 4, "limit<4>({next}) = {l4}");
		cur = next;
	}
	for entries in [1usize, 16, 250, 4096, 10_712, 127_360] {
		let b3 = super::buckets_for::<3>(entries);
		let b4 = super::buckets_for::<4>(entries);
		assert!(super::bucket_limit::<3>(b3) as usize >= entries, "3-slot {entries}");
		assert!(super::bucket_limit::<4>(b4) as usize >= entries, "4-slot {entries}");
	}
}

#[test]
fn note_bin_and_serial_batch_handle_zero_duplicates_growth_and_split_parts() {
	// Test `Visited::note_bin` across split partitions (non-zero `first`), `[0, 0]` sentinel,
	// intra-bin duplicates, and mid-bin shard growth.
	let parts_count = 4usize;
	let mut plain_parts = Visited::<()>::new().split(parts_count);
	let mut num_parts = Visited::<Number>::new().split(parts_count);
	let mut map = HashMap::<Fingerprint, Number>::new();
	let mut next_id = 0usize;

	let mut by_part: Vec<Vec<Fingerprint>> = vec![Vec::new(); parts_count];
	let total = if cfg!(miri) { 96u64 } else { 4_096u64 };
	// Put `[0, 0]` twice in its partition's first bin to exercise sentinel + intra-bin duplicate.
	by_part[part(super::EMPTY, parts_count)].push(super::EMPTY);
	by_part[part(super::EMPTY, parts_count)].push(super::EMPTY);
	for i in 0..total {
		let fp = if i % 5 == 0 { colliding(i / 5) } else { hashed(i) };
		let p = part(fp, parts_count);
		by_part[p].push(fp);
		if i % 7 == 0 {
			// Intra-bin duplicate right next to the first occurrence.
			by_part[p].push(fp);
		}
	}

	for (p, prints) in by_part.into_iter().enumerate() {
		for chunk in prints.chunks(64) {
			plain_parts[p].touch_bin(chunk);
			num_parts[p].touch_bin(chunk);
			let plain_mask = plain_parts[p].note_bin(chunk, p, next_id, &mut []);
			let mut edges = vec![(0usize, Number::default()); chunk.len()];
			let num_mask = num_parts[p].note_bin(chunk, p, next_id, &mut edges);
			assert_eq!(plain_mask, num_mask, "plain vs numbered mask in part {p}");
			for (i, &fp) in chunk.iter().enumerate() {
				let was_new = (num_mask >> i) & 1 != 0;
				match map.get(&fp).copied() {
					Some(existing) => {
						assert!(!was_new, "duplicate {fp:?} marked new");
						assert_eq!(edges[i].1, existing);
					}
					None => {
						assert!(was_new, "new {fp:?} marked duplicate");
						let assigned = Number::new(p, next_id);
						assert_eq!(edges[i].1, assigned);
						map.insert(fp, assigned);
						next_id += 1;
					}
				}
			}
		}
	}

	let plain = Visited::join(plain_parts);
	let num = Visited::join(num_parts);
	for (&fp, &expected) in &map {
		assert_eq!(plain.find(fp), Some(()));
		assert_eq!(num.find(fp), Some(expected));
	}

	// Test `Compact::note_serial_batch` on `Visited<()>`, `Visited<Number>`, and `Index`.
	let mut serial_plain = Visited::<()>::with_expected(0);
	let mut serial_num = Visited::<Number>::with_expected(0);
	let mut serial_idx = super::Index::with_expected(0);
	let mut ref_map = HashMap::<Fingerprint, u32>::new();
	let mut seq = 0u32;
	let mut stream = vec![super::EMPTY, super::EMPTY];
	for i in 0..(if cfg!(miri) { 64u64 } else { 512u64 }) {
		stream.push(hashed(i));
		if i % 3 == 0 {
			stream.push(hashed(i));
		}
	}
	for chunk in stream.chunks(super::SERIAL_BATCH) {
		let mut ids_num = [u32::MAX; super::SERIAL_BATCH];
		let mut ids_idx = [u32::MAX; super::SERIAL_BATCH];
		let m_plain = serial_plain.note_serial_batch(chunk, seq, &mut []);
		let m_num = serial_num.note_serial_batch(chunk, seq, &mut ids_num[..chunk.len()]);
		let m_idx =
			<super::Index as Compact>::note_serial_batch(&mut serial_idx, chunk, seq, &mut ids_idx[..chunk.len()]);
		assert_eq!(m_plain, m_num);
		assert_eq!(m_plain, m_idx);
		for (i, &fp) in chunk.iter().enumerate() {
			let is_new = (m_plain >> i) & 1 != 0;
			match ref_map.get(&fp).copied() {
				Some(existing) => {
					assert!(!is_new);
					assert_eq!(ids_num[i], existing);
					assert_eq!(ids_idx[i], existing);
				}
				None => {
					assert!(is_new);
					assert_eq!(ids_num[i], seq);
					assert_eq!(ids_idx[i], seq);
					ref_map.insert(fp, seq);
					seq += 1;
				}
			}
		}
	}
}
