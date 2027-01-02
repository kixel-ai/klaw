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

/// Copy-only state space large enough to cross `SPLIT` and run `sharded_batch` in serial BFS.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Grid {
	at: u32,
	limit: u32,
	fanout: u8,
	bad_inv: u32,
	bad_trans: u32,
	bad_quiet: u32,
	panic_at: u32,
	panic_kind: u8, // 0=none, 1=events, 2=step, 3=transition, 4=invariant, 5=quiet, 6=hash
}

impl std::hash::Hash for Grid {
	fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
		assert!(self.panic_kind != 6 || self.at != self.panic_at, "grid hash boom");
		self.at.hash(state);
	}
}

impl Grid {
	fn new(limit: u32, fanout: u8) -> Self {
		Self {
			at: 0,
			limit,
			fanout,
			bad_inv: u32::MAX,
			bad_trans: u32::MAX,
			bad_quiet: u32::MAX,
			panic_at: u32::MAX,
			panic_kind: 0,
		}
	}
}

impl Machine for Grid {
	type Event = u8;

	fn events(&self, out: &mut Vec<u8>) {
		assert!(self.panic_kind != 1 || self.at != self.panic_at, "grid events boom");
		if self.at == self.bad_quiet {
			return;
		}
		// Offer a refused event (0), a stutter event (1) on even states, a duplicate target,
		// and `fanout` forward transitions so every batch mixes refused/stutter/dup/new steps.
		out.push(0);
		if self.at % 2 == 0 {
			out.push(1);
		}
		for k in 0..self.fanout {
			out.push(2 + k);
		}
		// Extra event targeting the first child again to force intra-batch duplicate fingerprints.
		out.push(2 + self.fanout);
	}

	fn step(&self, event: &u8, cx: crate::Step<'_, Self>) -> crate::Transition {
		assert!(self.panic_kind != 2 || self.at != self.panic_at, "grid step boom");
		if *event == 0 {
			return cx.refuse();
		}
		if *event == 1 {
			return cx.stay().done();
		}
		let k = if *event == 2 + self.fanout {
			0
		} else {
			u32::from(*event - 2)
		};
		// Build a wide BFS tree covering every node `0..limit` past `SPLIT`.
		let next = self.at.saturating_mul(u32::from(self.fanout)) + k + 1;
		if next >= self.limit {
			return cx.refuse();
		}
		cx.update(|s| s.at = next)
	}

	fn invariant(&self) -> Result<(), &'static str> {
		assert!(self.panic_kind != 4 || self.at != self.panic_at, "grid inv boom");
		if self.at == self.bad_inv {
			Err("grid inv")
		} else {
			Ok(())
		}
	}

	fn transition(&self, _: &u8, next: &Self) -> Result<(), &'static str> {
		assert!(self.panic_kind != 3 || next.at != self.panic_at, "grid trans boom");
		if next.at == self.bad_trans {
			Err("grid trans")
		} else {
			Ok(())
		}
	}

	fn quiet(&self) -> Result<(), &'static str> {
		assert!(self.panic_kind != 5 || self.at != self.panic_at, "grid quiet boom");
		if self.at == self.bad_quiet {
			Err("grid quiet")
		} else {
			Ok(())
		}
	}
}

impl crate::Fair for Grid {
	type Class = ();

	fn fairness(&self, _: &u8, _: &Self, out: &mut Vec<crate::Fairness>) {
		out.push(crate::Fairness::Weak(()));
	}
}

#[test]
fn sharded_batch_matches_parallel_counts_bounds_verdicts_and_blame_past_split() {
	let split = crate::matching::SPLIT as u32;
	let limit = if cfg!(miri) { split + 48 } else { split + 2_048 };
	let base = Grid::new(limit, 3);

	// 1. Differential parity: batched serial vs parallel (which does not use `sharded_batch`).
	let serial = crate::checker(base).check().unwrap().stats;
	let parallel = crate::checker(base).threads(2).check().unwrap().stats;
	assert!(serial.distinct > crate::matching::SPLIT, "must cross SPLIT");
	assert_eq!(
		Stats {
			queue: parallel.queue,
			..serial
		},
		parallel
	);

	// 2. Bounds across batch boundaries past `SPLIT`.
	for cap in [
		split as usize + 1,
		split as usize + 31,
		split as usize + 32,
		split as usize + 33,
	] {
		let err = crate::checker(base).max_states(cap).check().unwrap_err();
		match err {
			crate::Error::Exceeded(b) => {
				assert_eq!(b.bound, Bound::States(cap));
				assert_eq!(b.stats.distinct, cap);
			}
			other => panic!("expected Exceeded(Bound::States({cap})), got {other:?}"),
		}
	}
	let err = crate::checker(base).max_depth(serial.depth - 1).check().unwrap_err();
	assert!(matches!(
		err,
		crate::Error::Exceeded(b) if b.bound == Bound::Depth(serial.depth - 1)
	));

	// 3. Invariant violation in batch beats a panicking later sibling state in the same batch.
	let target_inv = split + 5;
	let inv_beats_panic = Grid {
		bad_inv: target_inv,
		panic_at: target_inv + 3,
		panic_kind: 6, // Hash panic on a later candidate in the same batch
		..base
	};
	let err = crate::checker(inv_beats_panic).check().unwrap_err();
	assert!(matches!(
		err,
		crate::Error::Violation(v) if v.rule == "grid inv" && v.kind == ViolationKind::Invariant
	));

	// 4. Transition violation in batch beats a panicking later state, while an earlier
	// invariant violation on the same parent beats a later transition violation.
	let trans_beats_panic = Grid {
		bad_trans: target_inv,
		panic_at: target_inv + 4,
		panic_kind: 6,
		..base
	};
	let err = crate::checker(trans_beats_panic).check().unwrap_err();
	assert!(matches!(
		err,
		crate::Error::Violation(v) if v.rule == "grid trans" && v.kind == ViolationKind::Transition
	));
	let inv_beats_trans = Grid {
		bad_inv: target_inv,
		bad_trans: target_inv + 1,
		..base
	};
	let err = crate::checker(inv_beats_trans).check().unwrap_err();
	assert!(matches!(
		err,
		crate::Error::Violation(v) if v.rule == "grid inv" && v.kind == ViolationKind::Invariant
	));

	// 5. Quiet violation at depth d beats an earlier `deeper` invariant violation at depth d+1.
	let parent = (split + 6) / 3;
	let quiet_parent = parent + 2;
	let quiet_beats_deeper = Grid {
		bad_inv: parent * 3 + 1,
		bad_quiet: quiet_parent,
		..base
	};
	let err = crate::checker(quiet_beats_deeper).check().unwrap_err();
	assert!(matches!(
		err,
		crate::Error::Violation(v) if v.rule == "grid quiet" && v.kind == ViolationKind::Quiet
	));

	// 6. Exact panic blame past `SPLIT` across all user callbacks (verifies Phase 1 unwind
	// restores popped states and replays unbatched with exact `At` context).
	for (kind, needle) in [
		(1, "events"),
		(2, "step"),
		(3, "transition"),
		(4, "invariant"),
		(5, "quiet"),
		(6, "`Hash` or `Eq`"),
	] {
		let mut panicking = Grid {
			panic_at: split + 7,
			panic_kind: kind,
			..base
		};
		if kind == 5 {
			panicking.bad_quiet = split + 7;
		}
		let msg = message(|| {
			let _ = crate::checker(panicking).check();
		});
		assert!(msg.contains(needle), "kind {kind}: expected {needle} in {msg}");
		assert!(msg.contains("after events"), "kind {kind}: missing trace in {msg}");
	}

	// 7. Serial liveness (`Index` + `R::RECORDS_STEPS == true`) past `SPLIT`, including a state
	// with `> SERIAL_BATCH` moving transitions so `resume_at` re-populates `events`.
	let high_fanout = Grid::new(
		if cfg!(miri) { split + 40 } else { split + 512 },
		(crate::matching::SERIAL_BATCH as u8) + 4,
	);
	let live = crate::checker(high_fanout)
		.property(crate::Property::eventually("leaf", |g: &Grid| {
			g.at * u32::from(g.fanout) + 1 >= g.limit
		}))
		.live()
		.unwrap();
	let safety = crate::checker(high_fanout).check().unwrap();
	assert_eq!(live.stats.distinct, safety.stats.distinct);
	assert!(live.stats.distinct > crate::matching::SPLIT);
}

/// A wide level past `SPLIT` where every state only takes a non-quiet stutter step (`cx.stay()`)
/// must cap `batch.states` per batch (`<= SERIAL_BATCH * 2`) while preserving exact counts and
/// panic blame.
#[test]
fn sharded_batch_caps_states_on_wide_stutter_only_level() {
	#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
	struct StutterLeaves {
		at: u32,
		limit: u32,
		panic_at: u32,
	}
	impl Machine for StutterLeaves {
		type Event = u8;
		fn events(&self, out: &mut Vec<u8>) {
			if self.at * 2 + 1 < self.limit {
				out.extend([0, 1]);
			} else {
				// Leaf states on the final wide level offer only a non-quiet stutter.
				out.push(2);
			}
		}
		fn step(&self, event: &u8, cx: crate::Step<'_, Self>) -> crate::Transition {
			assert_ne!(self.at, self.panic_at, "stutter leaf boom");
			if *event == 2 {
				return cx.stay().done();
			}
			let next = self.at * 2 + 1 + u32::from(*event);
			if next < self.limit {
				cx.update(|s| s.at = next)
			} else {
				cx.refuse()
			}
		}
		fn quiet(&self) -> Result<(), &'static str> {
			Ok(())
		}
	}

	let split = crate::matching::SPLIT as u32;
	let limit = if cfg!(miri) {
		split + (crate::matching::SERIAL_BATCH as u32) * 4
	} else {
		split + (crate::matching::SERIAL_BATCH as u32) * 16
	};
	let base = StutterLeaves {
		at: 0,
		limit,
		panic_at: u32::MAX,
	};
	let serial = crate::checker(base).check().unwrap().stats;
	let parallel = crate::checker(base).threads(2).check().unwrap().stats;
	assert_eq!(serial.distinct, limit as usize);
	assert_eq!(
		Stats {
			queue: parallel.queue,
			..serial
		},
		parallel
	);

	// A panic deep into the stutter-only level still reports exact `At` blame.
	let bad = StutterLeaves {
		panic_at: limit - 1,
		..base
	};
	let msg = message(|| {
		let _ = crate::checker(bad).check();
	});
	assert!(msg.contains("step") && msg.contains("stutter leaf boom"), "{msg}");
}
