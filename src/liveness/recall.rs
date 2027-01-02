//! Recalls the fingerprints of the states a lasso passes once a liveness search has freed its
//! tables, so that replaying the lasso still detects a machine that is not deterministic.

use std::collections::{BTreeSet, HashMap};

use crate::Machine;
use crate::coverage::Offer;
use crate::hash::Fingerprint;
use crate::matching::{Canonical, Number, Visited};
use crate::progress::Hook;
use crate::search::{At, Find, Names, Record, Run, Search};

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

/// Every fingerprint with its final number, the hash slots freed. Workers can choose different
/// ties on every run, so none could be recalled by searching again.
pub(super) struct Shared(Vec<Vec<(Fingerprint, Number)>>);

impl Shared {
	pub(super) fn keep(visited: Visited<Number>) -> Self {
		let mut chunks = visited.into_chunks();
		for chunk in &mut chunks {
			chunk.shrink_to_fit();
		}
		Self(chunks)
	}

	/// The fingerprint of each of `states`.
	pub(super) fn recall(self, states: impl Iterator<Item = u32>) -> HashMap<u32, Fingerprint> {
		let wanted: BTreeSet<_> = states.collect();
		self.0
			.into_iter()
			.flatten()
			.filter_map(|(print, number)| wanted.contains(&number.index).then_some((number.index, print)))
			.collect()
	}
}
