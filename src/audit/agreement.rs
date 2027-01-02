//! Check that equality, hashes, matching keys and fingerprints agree, even
//! for steps that the bounds keep out of the queue.

use super::*;

pub(super) struct Key<K> {
	pub(super) value: K,
	pub(super) hash: Fingerprint,
}

pub(super) struct Source<'a, M, K> {
	state: &'a M,
	hash: Fingerprint,
	own: Option<Key<K>>,
}

#[derive(Clone, Copy)]
pub(super) struct Seen {
	hash: Fingerprint,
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
	/// The state behind each fingerprint. `seen` tells whether another is equal to it.
	prints: HashMap<Fingerprint, usize>,
	/// The key behind each fingerprint, under a reduction, which has no `seen` of its own.
	keys: HashMap<Fingerprint, (C::Key, usize)>,
}

impl<'a, M: Machine, C: Canonical<M>> Agreement<'a, M, C> {
	pub(super) fn new(canonical: &'a C, engine: Engine, init: &M) -> (Self, Key<C::Key>) {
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
			prints: HashMap::new(),
			keys: HashMap::new(),
		};
		let root = || path::<M::Event>(&[], 0, None);
		let hash = guard(MATCHING, root, None, || engine.digest(init));
		let initial = audit.key(init, hash, root, None);
		let key = guard(&audit.keying, root, None, || Key {
			value: initial.value.clone(),
			hash: initial.hash,
		});
		audit.remember(init, hash, key, 0, 0, root, None);
		(audit, initial)
	}

	fn key(
		&self,
		state: &M,
		state_hash: Fingerprint,
		here: impl Fn() -> String,
		event: Option<&dyn fmt::Debug>,
	) -> Key<C::Key> {
		let key = guard(&self.keying, &here, event, || {
			let kind = self.kind;
			let first = self.canonical.key(state).into_owned();
			let hash = self.engine.digest(&first);
			if C::REDUCED {
				let cloned = first.clone();
				assert!(
					cloned == first,
					"{kind} key is unequal to its clone: `Clone` must keep all that `Eq` compares"
				);
				assert!(
					hash == self.engine.digest(&cloned),
					"{kind} key and its clone are equal but of unequal `Hash`"
				);
				let second = self.canonical.key(state);
				assert!(
					first == *second,
					"{kind} is not deterministic: it returned unequal keys for one state"
				);
				assert!(
					hash == self.engine.digest(&*second),
					"{kind} returned equal keys of unequal `Hash`"
				);
			}
			Key { value: first, hash }
		});
		guard(MATCHING, here, event, || {
			let (equal, clone_hash) = if C::REDUCED {
				let clone = state.clone();
				(clone == *state, self.engine.digest(&clone))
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
		let hash = guard(MATCHING, here, None, || self.engine.digest(state));
		let own = C::REDUCED.then(|| self.key(state, hash, here, None));
		Source { state, hash, own }
	}

	pub(super) fn target(
		&self,
		source: &Source<'_, M, C::Key>,
		edge: &Edge<'_, M::Event>,
		next: &M,
		hash: Fingerprint,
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
			let same = guard(&self.keying, || edge.here(), Some(event), || key.value == own.value);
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
		if let Some((prior, at)) = self.keys.get(&key.hash) {
			let same = guard(&self.keying, || edge.here(), Some(event), || *prior == key.value);
			assert!(same, "{}", self.collision(&format!("{} keys", self.kind), *at, edge));
		}
		let (known, prior) = guard(
			MATCHING,
			|| edge.here(),
			Some(event),
			|| {
				let known = self.seen.get(next).copied();
				let prior = match known {
					Some(seen) => (seen.hash != hash).then_some(seen.index),
					None => self.sampled.conflict(next, hash),
				};
				(known, prior)
			},
		);
		if let Some(at) = prior {
			let prior = path(edge.links, at, None);
			panic!(
				"equal states of unequal `Hash` after {prior} and {}: {next:?}",
				edge.reached()
			);
		}
		// Even under a reduction, whose search never hashes a state: one without it would.
		if known.is_none()
			&& let Some(&at) = self.prints.get(&hash)
		{
			panic!("{}", self.collision("states", at, edge));
		}
		Target { key, stutter, known }
	}

	/// Check a rule-breaking target without asking a reduced key closure to inspect it.
	pub(super) fn broken(
		&self,
		source: &Source<'_, M, C::Key>,
		edge: &Edge<'_, M::Event>,
		next: &M,
		hash: Fingerprint,
	) {
		let event = edge.event;
		let (equal, clone_hash) = guard(
			MATCHING,
			|| edge.here(),
			Some(event),
			|| {
				let clone = next.clone();
				(next == &clone, self.engine.digest(&clone))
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
		let prior = guard(
			MATCHING,
			|| edge.here(),
			Some(event),
			|| match self.seen.get(next) {
				Some(seen) => (seen.hash != hash).then_some(seen.index),
				None => self.sampled.conflict(next, hash),
			},
		);
		if let Some(at) = prior {
			panic!(
				"equal states of unequal `Hash` after {} and {}: {next:?}",
				path(edge.links, at, None),
				edge.reached()
			);
		}
	}

	fn collision(&self, what: &str, prior: usize, edge: &Edge<'_, M::Event>) -> String {
		format!(
			"Hash collision for unequal {what} after {} and {}: `Hash` must feed every field `Eq` compares, and the length of each collection",
			path(edge.links, prior, None),
			edge.reached()
		)
	}

	pub(super) fn len(&self) -> usize {
		self.seen.len()
	}

	#[expect(clippy::too_many_arguments, reason = "state metadata plus panic-blame context")]
	pub(super) fn remember(
		&mut self,
		state: &M,
		hash: Fingerprint,
		key: Key<C::Key>,
		index: usize,
		group: usize,
		here: impl Fn() -> String,
		event: Option<&dyn fmt::Debug>,
	) {
		guard(MATCHING, &here, event, || {
			self.sampled.keep(state, hash, index);
			self.seen.insert(state.clone(), Seen { hash, index, group });
		});
		self.prints.insert(hash, index);
		if C::REDUCED {
			guard(&self.keying, here, event, || {
				self.keys.entry(key.hash).or_insert((key.value, index));
			});
		}
	}
}
