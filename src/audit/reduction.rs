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
	representatives: HashMap<usize, usize>,
	behaviors: HashMap<usize, Behavior<E>>,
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
			behaviors: HashMap::new(),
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

	/// Even at max_depth the search can merge a step into an admitted key.
	pub(super) fn admit(&mut self, id: usize, from: &Reach<E>, past: bool, bounds: Bounds) -> Option<Reach<E>> {
		if !matches!(from, Reach::Expand) {
			return None;
		}
		if self.admitted.contains(&id) {
			return if self.merges {
				Some(Reach::Merge)
			} else {
				(!past).then_some(Reach::Expand)
			};
		}
		if past || bounds.full(self.admitted.len()).is_some() {
			return None;
		}
		self.admitted.insert(id);
		Some(Reach::Expand)
	}

	/// A matching step is required, even out of a merge. Its target has already
	/// been checked (or queued) against its own key's representative. Thus every
	/// matching choice agrees if the direct checks pass, even with renamed events,
	/// repeated target keys or different multiplicities. Never admit a probe key.
	pub(super) fn child(&self, group: usize, step: &Successor) -> Option<Reach<E>> {
		if !self.admitted.contains(&step.key) {
			return None;
		}
		let source = self.representatives[&group];
		let example = self.behaviors[&source].successors.get(step)?;
		Some(Reach::Child {
			source,
			event: example.event.clone(),
			target: example.target.expect("an admitted successor of a representative"),
		})
	}

	pub(super) fn record(
		&self,
		behavior: &mut Behavior<E>,
		event: &E,
		stutter: bool,
		step: Successor,
		target: Option<usize>,
	) {
		// A bisimulation lets one state stutter where another refuses, so long as no rule
		// breaks and no goal holds of it, but not where another steps within the key.
		let idle = stutter && step.verdict.is_ok() && !step.goals.contains(&true);
		if self.bisimilar && idle {
			return;
		}
		let example = behavior.successors.entry(step).or_insert_with(|| Example {
			count: 0,
			event: event.clone(),
			target,
		});
		example.count = if self.bisimilar { 1 } else { example.count + 1 };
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
		let Some(&at) = self.representatives.get(&group) else {
			debug_assert!(
				matches!(visit.reach, Reach::Expand),
				"a merge target must follow its representative"
			);
			self.representatives.insert(group, visit.index);
			self.behaviors.insert(visit.index, behavior);
			return;
		};
		let first = &self.behaviors[&match visit.reach {
			Reach::Child { target, .. } => target,
			_ => at,
		}];
		if *first != behavior {
			let kind = self.kind;
			let prior = match &visit.reach {
				Reach::Child { source, event, .. } => path(links, *source, Some(event)),
				_ => path(links, at, None),
			};
			let at = [prior, path(links, visit.index, None)];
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
		if matches!(visit.reach, Reach::Merge) {
			self.behaviors.insert(visit.index, behavior);
		}
	}
}
