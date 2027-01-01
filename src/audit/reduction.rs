//! Number keys for comparing successors, admit them within the search bounds,
//! and compare each concrete state's behavior with its key's representative.

use std::collections::HashSet;
use std::collections::hash_map::Entry;

use super::agreement::{Key, Target};
use super::*;

pub(super) struct Reduction<K, E> {
	kind: &'static str,
	bisimilar: bool,
	merges: bool,
	keys: HashMap<K, (usize, Fingerprint)>,
	sampled: Sample<K>,
	/// The first step to each key, even when its target never enters the queue.
	firsts: Vec<(usize, Option<E>)>,
	admitted: HashSet<usize>,
	representatives: HashMap<usize, (usize, Behavior<E>)>,
}

impl<K: Clone + Eq + Hash, E: Clone + fmt::Debug> Reduction<K, E> {
	pub(super) fn new(initial: Key<K>, kind: &'static str, bisimilar: bool, merges: bool) -> Self {
		let mut sampled = Sample::new();
		sampled.keep(&initial.value, initial.hash, 0);
		Self {
			kind,
			bisimilar,
			merges,
			keys: HashMap::from([(initial.value, (0, initial.hash))]),
			sampled,
			firsts: vec![(0, None)],
			admitted: HashSet::from([0]),
			representatives: HashMap::new(),
		}
	}

	fn first(&self, links: &[(usize, E)], id: usize) -> String {
		let (at, by) = &self.firsts[id];
		path(links, *at, by.as_ref())
	}

	/// Numbering a key for a behavior comparison does not itself admit it.
	pub(super) fn number(&mut self, target: &Target<K>, edge: &Edge<'_, E>) -> usize {
		let kind = self.kind;
		let Key { value, hash } = &target.key;
		let count = self.keys.len();
		let (id, conflict) = match self.keys.entry(value.clone()) {
			Entry::Occupied(entry) => {
				let (id, prior) = *entry.get();
				(id, (prior != *hash).then_some(id))
			}
			Entry::Vacant(entry) => {
				let conflict = self.sampled.conflict(value, *hash);
				self.sampled.keep(value, *hash, count);
				entry.insert((count, *hash));
				self.firsts.push((edge.index, Some(edge.event.clone())));
				(count, conflict)
			}
		};
		if let Some(at) = conflict {
			let prior = self.first(edge.links, at);
			panic!(
				"{kind} returned equal keys of unequal `Hash` after {prior} and {}",
				edge.reached()
			);
		}
		if let Some(known) = target.known {
			assert!(
				id == known.group,
				"{kind} returned keys that tell equal states apart after {} and {}",
				path(edge.links, known.index, None),
				edge.reached()
			);
		}
		id
	}

	/// Whether to queue this target and whether it can in turn queue children.
	/// Even at max_depth the search merges steps into visited keys.
	pub(super) fn admit(&mut self, id: usize, eligible: bool, past: bool, bounds: Bounds) -> (bool, bool) {
		let merge = self.admitted.contains(&id);
		let allowed = if merge {
			self.merges || !past
		} else {
			!past && bounds.full(self.admitted.len()).is_none()
		};
		let within = eligible && allowed;
		if within && !merge {
			self.admitted.insert(id);
		}
		(within, !self.merges || !merge)
	}

	pub(super) fn record(&self, behavior: &mut Behavior<E>, event: &E, stutter: bool, step: Successor) {
		// A bisimulation lets one state stutter where another refuses, so long as no rule
		// breaks and no goal holds of it, but not where another steps within the key.
		let idle = stutter && step.verdict.is_ok() && !step.goals.contains(&true);
		if self.bisimilar && idle {
			return;
		}
		let (alike, _) = behavior.successors.entry(step).or_insert_with(|| (0, event.clone()));
		*alike = if self.bisimilar { 1 } else { *alike + 1 };
	}

	pub(super) fn compare<M: Machine<Event = E>, P: ?Sized>(
		&mut self,
		visit: &Visit<M>,
		links: &[(usize, E)],
		behavior: Behavior<E>,
		live: Option<&dyn Temporal<M>>,
		goals: &[(Cow<'static, str>, Box<P>)],
	) {
		let group = visit.group;
		let Some((at, first)) = self.representatives.get(&group) else {
			debug_assert!(visit.expand, "a merge target must follow its representative");
			self.representatives.insert(group, (visit.index, behavior));
			return;
		};
		if *first != behavior {
			let kind = self.kind;
			let at = [path(links, *at, None), path(links, visit.index, None)];
			let names = Names {
				at: [&at[0], &at[1]],
				properties: live.map_or_else(Vec::new, |live| live.names()),
				goals: goals.iter().map(|(name, _)| name.as_ref()).collect(),
				counts: !self.bisimilar,
				key: &|key| self.first(links, key),
			};
			panic!(
				"{kind} key {group} disagrees after {} and {}: {}",
				at[0],
				at[1],
				names.explain(first, &behavior)
			);
		}
	}
}
