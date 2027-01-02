//! Recalls the fingerprints of the states a lasso passes once a liveness search has freed its
//! tables, so that replaying the lasso still detects a machine that is not deterministic.

use std::collections::{BTreeSet, HashMap};

use crate::Machine;
use crate::coverage::Offer;
use crate::hash::{Engine, Fingerprint};
use crate::matching::{Canonical, Number, Visited, fingerprint};
use crate::progress::Hook;
use crate::search::{At, Find, Names, Node, Record, Run, Search};
use crate::step::Taken;

pub(super) use crate::hash::Digest;

impl Digest {
	/// The fingerprint of each of the visited `states`, by repeating the search `run`, which must
	/// visit the same.
	pub(super) fn recall<M: Machine, C: Canonical<M>, D>(
		self,
		run: Run<'_, M, C, D>,
		states: impl Iterator<Item = u32>,
	) -> HashMap<u32, Fingerprint> {
		let mut again = Again {
			digest: Self::default(),
			wanted: states.collect(),
			found: HashMap::new(),
		};
		// Every rule held of these states already.
		let run = Run {
			init: run.init,
			bounds: run.bounds,
			canonical: run.canonical,
			mode: Find,
		};
		let done = run.search(
			Some(|_: &Offer<'_, M>, _, _, _: Option<&At>| false),
			Names::NONE,
			&mut again,
			&mut (),
			&mut Hook::default(),
		);
		assert!(
			matches!(done, Search::Done(_)) && again.digest == self,
			"a second search visited different states: `events` or `step` is not deterministic"
		);
		again.found
	}
}

/// The record of a second search, keeping the fingerprints wanted.
struct Again {
	digest: Digest,
	wanted: BTreeSet<u32>,
	found: HashMap<u32, Fingerprint>,
}

impl<M: Machine> Record<M> for Again {
	type Table = Visited;

	fn visit(&mut self, print: Fingerprint, index: u32, _: &At) {
		self.digest.add(print);
		if self.wanted.contains(&index) {
			self.found.insert(index, print);
		}
	}

	fn expand(&mut self, _: &M, _: &At) {}

	fn step(&mut self, _: &M, _: &M::Event, _: &M, _: u32, _: &At) {}
}

/// Order-independent 128-bit digest binding every visited state's final index to its fingerprint.
///
/// Parallel workers can break ties differently on a second BFS, so a parallel search cannot repeat
/// BFS to recover the same numbering. Instead, it drops the visited tables immediately after
/// recording this 16-byte commitment (`0 B/state` across graph analysis). Only if a property fails
/// does [`recall`](Self::recall) replay the recorded spanning tree `nodes` level by level, check
/// that every `(index, fingerprint)` pair reproduces this digest, and return the fingerprints of
/// the counterexample states.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Shared(u128);

impl Shared {
	/// Bijectively mix `(index, print)` into 128 bits and accumulate modulo `2^128`.
	///
	/// Two 64-bit odd multiplications with a cross-half swap form a bijection on `u128` for any
	/// fixed `index` (using native 64-bit multiplies instead of software 128x128 multiplies), so
	/// changing any single state's fingerprint is guaranteed to change the digest, while swapping
	/// two indices collides only with probability `2^-128`.
	#[inline]
	fn add(&mut self, index: u32, print: Fingerprint) {
		const A: u64 = 0x9e37_79b9_7f4a_7c15;
		const B: u64 = 0xbf58_476d_1ce4_e5b9;
		let idx = u64::from(index).wrapping_mul(B);
		let lo = (print[0] ^ idx).wrapping_add(1).wrapping_mul(A);
		let hi = (print[1] ^ lo.rotate_left(32)).wrapping_add(1).wrapping_mul(B);
		let mixed = u128::from(hi) << 64 | u128::from(lo ^ hi.rotate_left(32));
		self.0 = self.0.wrapping_add(mixed);
	}

	/// Fold every `(Fingerprint, Number)` pair into a 16-byte commitment and immediately free the
	/// visited tables.
	pub(super) fn keep(visited: Visited<Number>, threads: usize) -> Self {
		let chunks = visited.into_chunks();
		let fold = |chunk: &[(Fingerprint, Number)]| {
			let mut acc = Self::default();
			for &(print, number) in chunk {
				debug_assert_eq!(number.worker, 0, "visited entries must be resolved before digest");
				acc.add(number.index, print);
			}
			acc.0
		};
		let entries: usize = chunks.iter().map(Vec::len).sum();
		if threads <= 1 || chunks.len() <= 1 || entries < (1 << 20) {
			let mut sum = 0u128;
			for chunk in chunks {
				sum = sum.wrapping_add(fold(&chunk));
			}
			return Self(sum);
		}
		let partials = crate::chunks::collect(threads, chunks.len(), |i| fold(&chunks[i]));
		let sum = partials.into_iter().fold(0u128, u128::wrapping_add);
		Self(sum)
	}

	/// Replay the recorded BFS spanning tree `nodes` level by level from `run.init`, verifying
	/// that every `(index, fingerprint)` reproduces this commitment and returning the fingerprints
	/// of `states`.
	pub(super) fn recall<M: Machine, C: Canonical<M>, D>(
		self,
		run: Run<'_, M, C, D>,
		nodes: &[Node],
		states: impl Iterator<Item = u32>,
	) -> HashMap<u32, Fingerprint> {
		const DRIFT: &str = "a second search visited different states: `events` or `step` is not deterministic";
		let wanted: BTreeSet<u32> = states.collect();
		let mut found = HashMap::with_capacity(wanted.len());
		if nodes.is_empty() {
			assert_eq!(self, Self::default(), "{DRIFT}");
			return found;
		}
		let engine = Engine::detect();
		let mut digest = Self::default();
		let init_print = fingerprint(run.canonical, engine, run.init);
		digest.add(0, init_print);
		if wanted.contains(&0) {
			found.insert(0, init_print);
		}
		let mut cur_start = 0usize;
		let mut cur_states = vec![run.init.clone()];
		let mut offered = Vec::new();
		let mut spare = None;
		while cur_start + cur_states.len() < nodes.len() {
			let cur_end = cur_start + cur_states.len();
			let mut next_end = cur_end;
			while next_end < nodes.len() && (nodes[next_end].parent as usize) < cur_end {
				next_end += 1;
			}
			assert!(next_end > cur_end, "{DRIFT}");
			let mut next_states = Vec::with_capacity(next_end - cur_end);
			let mut last_parent = None;
			for (offset, node) in nodes[cur_end..next_end].iter().enumerate() {
				let index = (cur_end + offset) as u32;
				let parent = node.parent as usize;
				debug_assert!(parent >= cur_start && parent < cur_end);
				let from = &cur_states[parent - cur_start];
				if last_parent != Some(parent) {
					offered.clear();
					from.events(&mut offered);
					last_parent = Some(parent);
				}
				let Some(event) = offered.get(node.event as usize) else {
					panic!("{DRIFT}");
				};
				let Ok(Taken { next: Some(_), .. }) = Taken::new(from, event, &mut spare, None) else {
					panic!("{DRIFT}");
				};
				let next = spare.take().expect("stepped");
				let print = fingerprint(run.canonical, engine, &next);
				digest.add(index, print);
				if wanted.contains(&index) {
					found.insert(index, print);
				}
				next_states.push(next);
			}
			cur_start = cur_end;
			cur_states = next_states;
		}
		assert_eq!(digest, self, "{DRIFT}");
		found
	}
}
