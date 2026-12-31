//! Typed state-key storage for [`super::Histories`].

use std::fmt;
use std::hash::Hash;
use std::marker::PhantomData;
use std::sync::Mutex;

use hashbrown::HashTable;

use crate::ViolationKind;
use crate::audit::sample::Sample;
use crate::hash::Engine;
use crate::panic::{blame, context};

/// An owned projected key waiting to be admitted to the search's table.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Token(usize);

/// The result of admitting one projected key.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Admission {
	pub(super) first: bool,
	pub(super) audit_representative: Option<usize>,
	pub(super) entry: Option<usize>,
}

pub(super) enum StepObservation {
	Disabled,
	Broken(ViolationKind, &'static str),
	Accepted { key: Option<Token>, goals: Vec<bool> },
}

pub(super) struct BehaviorObservation<E> {
	pub(super) offers: Vec<E>,
	pub(super) steps: Vec<(E, StepObservation)>,
	pub(super) quiet: Option<Result<(), &'static str>>,
	pub(super) goals: Vec<bool>,
	pub(super) terminal_goals: Vec<bool>,
}

pub(super) fn step_same<E: fmt::Debug, S>(
	a: &StepObservation,
	b: &StepObservation,
	path: &[E],
	key: Option<&dyn Store<S>>,
) -> bool {
	match (a, b) {
		(StepObservation::Disabled, StepObservation::Disabled) => true,
		(StepObservation::Broken(ak, ar), StepObservation::Broken(bk, br)) => ak == bk && ar == br,
		(StepObservation::Accepted { key: ak, goals: ag }, StepObservation::Accepted { key: bk, goals: bg }) => {
			let same_key = match (ak, bk) {
				(None, None) => true,
				(Some(a), Some(b)) => {
					key.is_some_and(|key| blame(|| key.same(*a, *b), || context("history key equality", &path, None)))
				}
				_ => false,
			};
			same_key && ag == bg
		}
		_ => false,
	}
}

pub(super) trait Store<S>: Sync {
	fn project(&self, state: &S) -> Token;
	fn same(&self, first: Token, second: Token) -> bool;
	fn discard(&self, token: Token);
	fn admit(&self, token: Token, depth: usize, per_depth: bool, audit: bool, audit_merges: bool) -> Admission;
	fn set_path(&self, entry: usize, path: u32);
	fn path(&self, entry: usize) -> u32;
}

fn equal_keys<K: Eq>(first: &K, second: &K) -> bool {
	first == second
}

pub(super) fn project<'a, K, F, S>(f: F) -> Box<dyn Store<S> + 'a>
where
	K: Clone + Eq + Hash + Send + 'a,
	F: Fn(&S) -> K + Sync + 'a,
	S: 'a,
{
	Box::new(TypedStore {
		project: f,
		engine: Engine::detect(),
		inner: Mutex::new(Inner::default()),
		_marker: PhantomData,
	})
}

struct Candidate<K> {
	key: Option<K>,
	hash: u64,
}

struct Entry<K> {
	key: K,
	hash: u64,
	depth: usize,
	path: u32,
	next: Option<usize>,
}

struct Bucket {
	hash: u64,
	head: usize,
}

struct Inner<K> {
	candidates: Vec<Candidate<K>>,
	free_candidates: Vec<usize>,
	entries: Vec<Entry<K>>,
	buckets: HashTable<Bucket>,
	/// A bounded consistency sample catches equal keys that violate `Hash` even when their hashes
	/// place them in different buckets, as the audit agreement checker does for reductions.
	sample: Sample<usize>,
}

impl<K> Default for Inner<K> {
	fn default() -> Self {
		Self {
			candidates: Vec::new(),
			free_candidates: Vec::new(),
			entries: Vec::new(),
			buckets: HashTable::new(),
			sample: Sample::new(),
		}
	}
}

struct TypedStore<K, F, S> {
	project: F,
	engine: Engine,
	inner: Mutex<Inner<K>>,
	_marker: PhantomData<fn(&S) -> K>,
}

impl<K, F, S> TypedStore<K, F, S> {
	fn lock(&self) -> std::sync::MutexGuard<'_, Inner<K>> {
		self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
	}
}

impl<K, F, S> Store<S> for TypedStore<K, F, S>
where
	K: Clone + Eq + Hash + Send,
	F: Fn(&S) -> K + Sync,
{
	fn project(&self, state: &S) -> Token {
		let key = (self.project)(state);
		let hash = self.engine.digest(&key)[0];
		let mut inner = self.lock();
		let token = inner.free_candidates.pop().unwrap_or_else(|| {
			inner.candidates.push(Candidate { key: None, hash: 0 });
			inner.candidates.len() - 1
		});
		inner.candidates[token] = Candidate { key: Some(key), hash };
		Token(token)
	}

	fn same(&self, first: Token, second: Token) -> bool {
		let inner = self.lock();
		let first_value = inner.candidates[first.0]
			.key
			.as_ref()
			.unwrap_or_else(|| panic!("history key token was consumed"));
		let second_value = inner.candidates[second.0]
			.key
			.as_ref()
			.unwrap_or_else(|| panic!("history key token was consumed"));
		let equal = first_value == second_value;
		if equal {
			assert_eq!(
				inner.candidates[first.0].hash, inner.candidates[second.0].hash,
				"equal history keys hash differently"
			);
		}
		equal
	}

	fn discard(&self, token: Token) {
		let mut inner = self.lock();
		assert!(
			inner.candidates[token.0].key.take().is_some(),
			"history key token was consumed"
		);
		inner.free_candidates.push(token.0);
	}

	fn admit(&self, token: Token, depth: usize, per_depth: bool, audit: bool, audit_merges: bool) -> Admission {
		let mut inner = self.lock();
		let candidate = &mut inner.candidates[token.0];
		let key = candidate
			.key
			.take()
			.unwrap_or_else(|| panic!("history key token admitted twice"));
		let hash = candidate.hash;
		inner.free_candidates.push(token.0);
		let mut matching = None;
		let mut same_depth = None;
		let mut at = inner
			.buckets
			.find(hash, |bucket| bucket.hash == hash)
			.map(|bucket| bucket.head);
		while let Some(index) = at {
			let entry = &inner.entries[index];
			if equal_keys(&entry.key, &key) {
				assert_eq!(entry.hash, hash, "equal history keys hash differently");
				matching.get_or_insert(index);
				if entry.depth == depth {
					same_depth.get_or_insert(index);
				}
			}
			at = entry.next;
		}
		if audit {
			for &index in inner.sample.values() {
				let entry = &inner.entries[index];
				if equal_keys(&entry.key, &key) {
					assert_eq!(entry.hash, hash, "equal history keys hash differently");
				}
			}
		}
		let admission = if per_depth { same_depth } else { matching };
		let audit_representative = if audit {
			if audit_merges && per_depth {
				same_depth
			} else {
				matching
			}
		} else {
			None
		};
		if admission.is_some() {
			return Admission {
				first: false,
				audit_representative,
				entry: None,
			};
		}
		let index = inner.entries.len();
		let next = inner
			.buckets
			.find(hash, |bucket| bucket.hash == hash)
			.map(|bucket| bucket.head);
		inner.entries.push(Entry {
			key,
			hash,
			depth,
			path: 0,
			next,
		});
		match inner
			.buckets
			.entry(hash, |bucket| bucket.hash == hash, |bucket| bucket.hash)
		{
			hashbrown::hash_table::Entry::Occupied(mut bucket) => bucket.get_mut().head = index,
			hashbrown::hash_table::Entry::Vacant(bucket) => {
				bucket.insert(Bucket { hash, head: index });
			}
		}
		if audit {
			inner.sample.keep(&index, [0; 2], index);
		}
		Admission {
			first: true,
			audit_representative,
			entry: Some(index),
		}
	}

	fn set_path(&self, entry: usize, path: u32) {
		self.lock().entries[entry].path = path;
	}

	fn path(&self, entry: usize) -> u32 {
		self.lock().entries[entry].path
	}
}

/// Compact parent links for representative histories. A leaf at `up_to(d)` gets one node here
/// even though it is intentionally absent from the search's extension queue.
pub(super) struct Paths<E> {
	nodes: Vec<Option<(u32, E)>>,
}

impl<E> Default for Paths<E> {
	fn default() -> Self {
		Self { nodes: vec![None] }
	}
}

impl<E> Paths<E> {
	pub(super) fn push(&mut self, parent: u32, event: E) -> u32 {
		let index = u32::try_from(self.nodes.len()).expect("more than 2^32 keyed histories");
		self.nodes.push(Some((parent, event)));
		index
	}

	pub(super) fn write(&self, mut history: u32, path: &mut Vec<E>)
	where
		E: Clone,
	{
		path.clear();
		while history != 0 {
			let (parent, event) = self.nodes[history as usize].as_ref().expect("key path node");
			path.push(event.clone());
			history = *parent;
		}
		path.reverse();
	}
}
