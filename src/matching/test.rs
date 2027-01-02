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
		// Exercise both shard selection and comparisons within a shard.
		let mut seen = Visited::<N>::new();
		let print = [0x0123_4567_89ab_cdef, 0xfedc_ba98_7654_3210];
		assert!(seen.note(print, N::default()).is_ok());
		for bit in 0..64 {
			for word in 0..2 {
				let mut other = print;
				other[word] ^= 1 << bit;
				assert!(seen.find(other).is_none(), "bit {bit} of word {word}");
				assert!(seen.note(other, N::default()).is_ok(), "bit {bit} of word {word}");
			}
		}
		assert!(seen.find(print).is_some());
	}
	counts::<()>();
	counts::<Number>();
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
