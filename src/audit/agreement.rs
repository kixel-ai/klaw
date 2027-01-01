//! Check that equality, hashes, matching keys and fingerprints agree, even
//! for steps that the bounds keep out of the queue.

use super::*;

pub(super) struct Key<K> {
	pub(super) value: K,
	pub(super) hash: Digest,
}

pub(super) struct Source<'a, M, K> {
	state: &'a M,
	hash: Digest,
	own: Option<Key<K>>,
}

#[derive(Clone, Copy)]
pub(super) struct Seen {
	hash: Digest,
	pub(super) index: usize,
	pub(super) group: usize,
}

pub(super) struct Target<K> {
	pub(super) key: Key<K>,
	pub(super) stutter: bool,
	pub(super) known: Option<Seen>,
}

pub(super) struct Agreement<'a, M, C: Canonical<M>> {
	canonical: &'a C,
	engine: Engine,
	pub(super) kind: &'static str,
	keying: String,
	seen: HashMap<M, Seen>,
	sampled: Sample<M>,
	fingerprints: Option<HashMap<Digest, (C::Key, usize)>>,
}

impl<'a, M: Machine, C: Canonical<M>> Agreement<'a, M, C> {
	pub(super) fn new(canonical: &'a C, engine: Engine, init: &M, fingerprint: bool) -> (Self, Key<C::Key>) {
		let kind = match (C::REDUCED, C::BISIMILAR) {
			(true, true) => "quotient",
			(true, false) => "canonical",
			(false, _) => "identity",
		};
		let mut audit = Self {
			canonical,
			engine,
			kind,
			keying: if C::REDUCED {
				format!("the {kind} key")
			} else {
				MATCHING.to_owned()
			},
			seen: HashMap::new(),
			sampled: Sample::new(),
			fingerprints: fingerprint.then(HashMap::new),
		};
		let root = || path::<M::Event>(&[], 0, None);
		let hash = guard(MATCHING, root, None, || Wide::probe(engine, init));
		let initial = audit.key(init, hash, root, None);
		audit.sampled.keep(init, hash, 0);
		if let Some(fingerprints) = &mut audit.fingerprints {
			fingerprints.insert(initial.hash, (initial.value.clone(), 0));
		}
		audit.seen.insert(
			init.clone(),
			Seen {
				hash,
				index: 0,
				group: 0,
			},
		);
		(audit, initial)
	}

	fn key(
		&self,
		state: &M,
		state_hash: Digest,
		here: impl Fn() -> String,
		event: Option<&dyn fmt::Debug>,
	) -> Key<C::Key> {
		let key = guard(&self.keying, &here, event, || {
			let kind = self.kind;
			let first = self.canonical.key(state).into_owned();
			let hash = Wide::probe(self.engine, &first);
			if C::REDUCED {
				let cloned = first.clone();
				assert!(
					cloned == first,
					"{kind} key is unequal to its clone: `Clone` must keep all that `Eq` compares"
				);
				assert!(
					hash == Wide::probe(self.engine, &cloned),
					"{kind} key and its clone are equal but of unequal `Hash`"
				);
				let second = self.canonical.key(state);
				assert!(
					first == *second,
					"{kind} is not deterministic: it returned unequal keys for one state"
				);
				assert!(
					hash == Wide::probe(self.engine, &*second),
					"{kind} returned equal keys of unequal `Hash`"
				);
			}
			Key { value: first, hash }
		});
		guard(MATCHING, here, event, || {
			let (equal, clone_hash) = if C::REDUCED {
				let clone = state.clone();
				(clone == *state, Wide::probe(self.engine, &clone))
			} else {
				// The identity key already owns a clone of the concrete state.
				(key.value == *self.canonical.key(state), key.hash)
			};
			assert!(
				equal,
				"a state is unequal to its clone: it must equal itself, and `Clone` must keep all that `Eq` compares"
			);
			assert!(
				state_hash == clone_hash,
				"a state and its clone are equal but of unequal `Hash`"
			);
		});
		key
	}

	pub(super) fn source<'s>(&self, state: &'s M, here: &dyn Fn() -> String) -> Source<'s, M, C::Key> {
		let hash = guard(MATCHING, here, None, || Wide::probe(self.engine, state));
		let own = C::REDUCED.then(|| self.key(state, hash, here, None));
		Source { state, hash, own }
	}

	pub(super) fn target(
		&self,
		source: &Source<'_, M, C::Key>,
		edge: &Edge<'_, M::Event>,
		next: &M,
		hash: Digest,
	) -> Target<C::Key> {
		let event = edge.event;
		let kind = self.kind;
		let key = self.key(next, hash, || edge.here(), Some(event));
		let stutter = guard(MATCHING, || edge.here(), Some(event), || next == source.state);
		assert!(
			!stutter || hash == source.hash,
			"step for {event:?} after {} led back to an equal state of unequal `Hash`: {next:?}",
			edge.here()
		);
		if let Some(own) = &source.own {
			let same = key.value == own.value;
			assert!(
				!same || key.hash == own.hash,
				"step for {event:?} after {} led to an equal {kind} key of unequal `Hash`: {next:?}",
				edge.here()
			);
			assert!(
				!stutter || same,
				"step for {event:?} after {} led back to an equal state of an unequal {kind} key: {next:?}",
				edge.here()
			);
		}
		self.check_fingerprint(&key, edge);
		let known = self.seen.get(next).copied();
		let prior = match known {
			Some(seen) => (seen.hash != hash).then_some(seen.index),
			None => self.sampled.conflict(next, hash),
		};
		if let Some(at) = prior {
			let prior = path(edge.links, at, None);
			panic!(
				"equal states of unequal `Hash` after {prior} and {}: {next:?}",
				edge.reached()
			);
		}
		Target { key, stutter, known }
	}

	/// Check a rule-breaking target without asking a reduced key closure to inspect it.
	pub(super) fn broken(&self, source: &Source<'_, M, C::Key>, edge: &Edge<'_, M::Event>, next: &M, hash: Digest) {
		let event = edge.event;
		let (equal, clone_hash) = guard(
			MATCHING,
			|| edge.reached(),
			Some(event),
			|| {
				let clone = next.clone();
				(next == &clone, Wide::probe(self.engine, &clone))
			},
		);
		assert!(
			equal,
			"a state is unequal to its clone: it must equal itself, and `Clone` must keep all that `Eq` compares"
		);
		assert!(
			hash == clone_hash,
			"a state and its clone are equal but of unequal `Hash`"
		);
		let stutter = guard(MATCHING, || edge.here(), Some(event), || next == source.state);
		assert!(
			!stutter || hash == source.hash,
			"step for {event:?} after {} led back to an equal state of unequal `Hash`: {next:?}",
			edge.here()
		);
		let prior = self
			.seen
			.get(next)
			.and_then(|seen| (seen.hash != hash).then_some(seen.index))
			.or_else(|| self.sampled.conflict(next, hash));
		if let Some(at) = prior {
			panic!(
				"equal states of unequal `Hash` after {} and {}: {next:?}",
				path(edge.links, at, None),
				edge.reached()
			);
		}
	}

	fn check_fingerprint(&self, key: &Key<C::Key>, edge: &Edge<'_, M::Event>) {
		if let Some(fingerprints) = &self.fingerprints
			&& let Some((prior, at)) = fingerprints.get(&key.hash)
		{
			assert!(
				*prior == key.value,
				"Hash collision for unequal {} after {} and {}: `Hash` must feed every field `Eq` compares",
				if C::REDUCED {
					format!("{} keys", self.kind)
				} else {
					"states".to_owned()
				},
				path(edge.links, *at, None),
				edge.reached()
			);
		}
	}

	pub(super) fn len(&self) -> usize {
		self.seen.len()
	}

	pub(super) fn remember(&mut self, state: &M, hash: Digest, key: Key<C::Key>, index: usize, group: usize) {
		self.sampled.keep(state, hash, index);
		self.seen.insert(state.clone(), Seen { hash, index, group });
		if let Some(fingerprints) = &mut self.fingerprints {
			fingerprints.entry(key.hash).or_insert((key.value, index));
		}
	}
}
