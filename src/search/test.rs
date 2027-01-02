//! A search at the limit of what its record holds, which is the record's own and not the model's.

use super::*;
use crate::tests::{Boom, Chain, message};
use crate::{Check, Identity, Quotient};

const UNBOUNDED: Bounds = Bounds {
	states: None,
	depth: None,
	replay: None,
};

/// A record of two states, which no search may ask to hold a third.
struct Two;

impl<M: Machine> Record<M> for Two {
	type Table = Visited;

	const LIMIT: Option<u32> = Some(2);
	const OVERFLOW: &'static str = "more than two states";

	fn visit(&mut self, _: Fingerprint, index: u32, _: &At) {
		assert!(index < 2, "visited past the limit");
	}

	/// As a liveness search does, so that `Eq` is called.
	fn stutters(&self, state: &M, next: &M, _: &u32) -> bool {
		state == next
	}

	fn expand(&mut self, _: &M, _: &At) {}

	fn step(&mut self, _: &M, _: &M::Event, _: &M, _: u32, _: &At) {}
}

/// Search a [`Chain`] in [`Two`], returning what it covered and any bound it passed.
fn two(nodes: u8, boom: Boom, canonical: &impl Canonical<Chain>, bounds: Bounds) -> (Stats, Option<Bound>) {
	let run = Run {
		init: &Chain { at: 0, nodes, boom },
		bounds,
		canonical,
		mode: Check,
	};
	let done = run.search(
		None::<fn(&Offer<'_, Chain>, usize, u32, Option<&At>) -> bool>,
		Names::NONE,
		&mut Two,
		&mut Vec::new(),
		&mut Hook::default(),
	);
	match done {
		Search::Done(stats) => (stats, None),
		Search::Exceeded(bound, stats, ..) => (stats, Some(bound)),
		Search::Hit(..) => unreachable!("a chain breaks no rule"),
	}
}

#[test]
fn a_full_record_still_finishes() {
	// Every step out of the second state is taken with the record full.
	let (stats, bound) = two(2, Boom::Never, &Identity, UNBOUNDED);
	assert_eq!((stats.distinct, stats.generated, bound), (2, 4, None));
	// A bound is passed, rather than the limit, where both would be.
	for (states, depth, expected) in [(Some(2), None, Bound::States(2)), (None, Some(1), Bound::Depth(1))] {
		let bounds = Bounds {
			states,
			depth,
			replay: None,
		};
		let (stats, bound) = two(3, Boom::Never, &Identity, bounds);
		assert_eq!((stats.distinct, bound), (2, Some(expected)));
	}
}

#[test]
fn a_state_past_the_limit_blames_no_model_code() {
	let over = || two(3, Boom::Never, &Identity, UNBOUNDED);
	assert_eq!(message(over), "more than two states");
	let over = || two(3, Boom::Never, &Quotient(|chain: &Chain| chain.at), UNBOUNDED);
	assert_eq!(message(over), "more than two states");
}

#[test]
fn a_panic_at_the_limit_still_blames_the_model() {
	// The first of each is reached with room left, and the second with none.
	for (boom, expected) in [
		(Boom::Hash(1), "`Hash` or `Eq` panicked on 1 after events []: hash boom"),
		(
			Boom::Hash(2),
			"`Hash` or `Eq` panicked on 2 after events [1]: hash boom",
		),
		(Boom::Eq(0), "`Hash` or `Eq` panicked on 0 after events []: eq boom"),
		(Boom::Eq(1), "`Hash` or `Eq` panicked on 0 after events [1]: eq boom"),
	] {
		let text = message(|| two(3, boom, &Identity, UNBOUNDED));
		assert_eq!(text, format!("klaw: {expected}"), "{boom:?}");
	}
	for (bad, events) in [(1, "[]"), (2, "[1]")] {
		let key = Quotient(move |chain: &Chain| {
			assert!(chain.at != bad, "key boom");
			chain.at
		});
		assert_eq!(
			message(|| two(3, Boom::Never, &key, UNBOUNDED)),
			format!("klaw: the quotient key panicked on {bad} after events {events}: key boom")
		);
	}
}

#[test]
fn block_queue_preserves_fifo_order_push_front_and_reclaims_blocks() {
	let mut q = BlockQueue::<u64>::new();
	let count = BlockQueue::<u64>::CAP * 3 + 17;
	for i in 0..count as u64 {
		q.push_back(i);
	}
	assert!(q.middle.len() >= 2, "expected multiple full blocks");
	assert_eq!(q.pop_front(), Some(0));
	assert_eq!(q.pop_front(), Some(1));
	q.push_front(1);
	q.push_front(0);
	for i in 0..count as u64 {
		assert_eq!(q.pop_front(), Some(i), "mismatch at {i}");
	}
	assert_eq!(q.pop_front(), None);
	assert!(q.middle.is_empty());
	assert!(q.front.is_empty());
	assert!(q.tail.is_empty());
}
