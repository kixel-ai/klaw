//! Typed state-key storage for [`super::Histories`].

use std::any::Any;
use std::cell::Cell;
use std::fmt;
use std::hash::Hash;
use std::marker::PhantomData;
use std::sync::{Mutex, MutexGuard};

use hashbrown::{HashTable, hash_table};

use crate::ViolationKind;
use crate::audit::sample::Sample;
use crate::hash::Engine;
use crate::panic::{blame, context};
use crate::parallel::lock;

/// One typed vector per worker, moved with the verdicts to the ordered search.
/// The vector owns speculative keys until admitted or the batch is discarded.
#[derive(Default)]
pub(super) struct Candidates(Option<Box<dyn Any + Send>>);

impl Candidates {
	fn entries<K: Send + 'static>(&mut self) -> &mut Vec<Candidate<K>> {
		self.0
			.get_or_insert_with(|| Box::new(Vec::<Candidate<K>>::new()))
			.downcast_mut()
			.expect("one key type per search")
	}

	fn get<K: 'static>(&self, token: &Token) -> &Candidate<K> {
		&self
			.0
			.as_ref()
			.and_then(|v| v.downcast_ref::<Vec<Candidate<K>>>())
			.expect("projected history keys")[token.0]
	}
}

/// An index into the batch that evaluated the child.
pub(super) struct Token(usize);

/// An accepted history's key.
pub(super) enum Projected {
	/// Still to be admitted, in the order of the search.
	Waiting(Token),
	/// At the cap the table is frozen. Keep the key for replay and the matching path, if any.
	Capped(Token, Option<u32>),
	/// Admitted by [`Store::project_and_admit`], which returned this.
	Admitted(bool),
}

/// The result of admitting one projected key.
pub(super) struct Admission {
	/// Path of the representative to compare in an audit, even across depths in a full audit.
	pub(super) audit_representative: Option<u32>,
	/// Index of the new entry, absent for a duplicate.
	pub(super) entry: Option<u32>,
}

pub(super) enum StepObservation {
	Disabled,
	Broken(ViolationKind, &'static str),
	Accepted {
		key: Option<Token>,
		goals: Vec<bool>,
		/// The history is inside both bounds and may be extended.
		within: bool,
	},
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
	keys: &Candidates,
) -> bool {
	match (a, b) {
		(StepObservation::Disabled, StepObservation::Disabled) => true,
		(StepObservation::Broken(ak, ar), StepObservation::Broken(bk, br)) => ak == bk && ar == br,
		(
			StepObservation::Accepted {
				key: ak,
				goals: ag,
				within: a,
			},
			StepObservation::Accepted {
				key: bk,
				goals: bg,
				within: b,
			},
		) => {
			let same_key = match (ak, bk) {
				(None, None) => true,
				(Some(a), Some(b)) => key
					.is_some_and(|key| blame(|| key.same(keys, a, b), || context("history key equality", &path, None))),
				_ => false,
			};
			same_key && ag == bg && a == b
		}
		_ => false,
	}
}

pub(super) trait Store<S>: Sync {
	/// A non-audited parallel search partitions by hash before its first admission.
	fn split(&mut self, workers: usize);
	fn project(&self, keys: &mut Candidates, state: &S) -> Token;
	fn clear(&self, keys: &mut Candidates);
	fn discard(&self, keys: &mut Candidates, token: Token);
	/// [`project`](Store::project) then [`admit`](Store::admit) without an audit, locking once, for
	/// a search that reaches each history as it evaluates it. Returns whether the key is new, and
	/// blames a panic on `path`.
	fn project_and_admit(&self, state: &S, depth: usize, per_depth: bool, path: &dyn fmt::Debug) -> bool;
	fn same(&self, keys: &Candidates, first: &Token, second: &Token) -> bool;
	/// The matching path, or zero for any match outside an audit.
	fn seen(&self, keys: &Candidates, token: &Token, depth: usize, per_depth: bool, audit: bool) -> Option<u32>;
	/// Report a table limit separately so only a callback panic is blamed on the model.
	fn admit(
		&self,
		keys: &mut Candidates,
		token: Token,
		depth: usize,
		per_depth: bool,
		audit: bool,
		audit_merges: bool,
	) -> Result<Admission, &'static str>;
	fn set_path(&self, entry: u32, path: u32);
}

pub(super) fn project<'a, K, F, S>(f: F) -> Box<dyn Store<S> + 'a>
where
	K: Eq + Hash + Send + 'static,
	F: Fn(&S) -> K + Sync + 'a,
	S: 'a,
{
	Box::new(TypedStore {
		project: f,
		engine: Engine::detect(),
		inner: Mutex::new(Table::default()),
		shards: Vec::new(),
		_marker: PhantomData,
	})
}

struct Candidate<K> {
	key: Option<K>,
	hash: u64,
}

impl<K> Candidate<K> {
	fn key(&self) -> &K {
		self.key.as_ref().expect("history key token was consumed")
	}
}

struct Entry<K> {
	key: K,
	hash: u64,
	depth: u32,
}

impl<K: Eq> Entry<K> {
	fn matches(&self, candidate: &Candidate<K>) -> bool {
		self.hash == candidate.hash && self.key == *candidate.key()
	}
}

struct Table<K> {
	entries: Vec<Entry<K>>,
	/// Only audits need a path for each representative.
	paths: Vec<u32>,
	buckets: HashTable<u32>,
	/// Catch equal keys with different hashes even when they probe different buckets.
	sample: Sample<u32>,
}

impl<K> Default for Table<K> {
	fn default() -> Self {
		Self {
			entries: Vec::new(),
			paths: Vec::new(),
			buckets: HashTable::new(),
			sample: Sample::new(),
		}
	}
}

struct TypedStore<K, F, S> {
	project: F,
	engine: Engine,
	inner: Mutex<Table<K>>,
	// The caller alone commits each batch. At the cap workers look up keys
	// concurrently, and K is Send but need not be Sync. Audits keep a single
	// sample spanning all hashes to detect Eq/Hash disagreements.
	shards: Vec<Mutex<Table<K>>>,
	_marker: PhantomData<fn(&S) -> K>,
}

impl<K, F, S> TypedStore<K, F, S> {
	fn lock(&self, hash: u64) -> MutexGuard<'_, Table<K>> {
		if self.shards.is_empty() {
			return lock(&self.inner);
		}
		// Leave hashbrown's seven high tag bits independent within each shard.
		let index = ((u128::from(hash << 7) * self.shards.len() as u128) >> 64) as usize;
		lock(&self.shards[index])
	}
}

impl<K: Eq> Table<K> {
	fn check_sample(&self, candidate: &Candidate<K>) {
		for &index in self.sample.values() {
			let entry = &self.entries[index as usize];
			if entry.key == *candidate.key() {
				assert_eq!(entry.hash, candidate.hash, "equal history keys hash differently");
			}
		}
	}

	fn seen(&self, candidate: &Candidate<K>, depth: usize, per_depth: bool, audit: bool) -> Option<u32> {
		if audit {
			self.check_sample(candidate);
		}
		let index = self.buckets.find(candidate.hash, |&index| {
			let entry = &self.entries[index as usize];
			(!per_depth || entry.depth as usize == depth) && entry.matches(candidate)
		})?;
		Some(if audit { self.paths[*index as usize] } else { 0 })
	}

	fn admit(
		&mut self,
		candidate: &mut Candidate<K>,
		depth: usize,
		per_depth: bool,
		audit: bool,
		audit_merges: bool,
	) -> Result<Admission, &'static str> {
		let depth = u32::try_from(depth).map_err(|_| "history key depth exceeds u32")?;
		if audit {
			self.check_sample(candidate);
		}
		let hash = candidate.hash;
		let full = audit && !audit_merges;
		let mut representative = None;
		let matches = |&index: &u32| {
			let entry = &self.entries[index as usize];
			let eligible = !per_depth || entry.depth == depth;
			if !(eligible || full) || !entry.matches(candidate) {
				return false;
			}
			// A full audit compares against the latest earlier depth when there is
			// no match at this one. Probe order can change as the table grows.
			if !eligible {
				representative = representative.max(Some(index));
			}
			eligible
		};
		let rehash = |&index: &u32| self.entries[index as usize].hash;
		// HashTable::entry reserves before comparing. At capacity, check for a match
		// first so a duplicate or panicking Eq cannot even resize the table. Only
		// a confirmed miss needs a new slot after growth, with no more user calls.
		let slot = if self.buckets.len() == self.buckets.capacity() {
			match self.buckets.find_entry(hash, matches) {
				Ok(slot) => hash_table::Entry::Occupied(slot),
				Err(absent) => absent.into_table().entry(hash, |_| false, rehash),
			}
		} else {
			self.buckets.entry(hash, matches, rehash)
		};
		// No user code from here until the entry and its index are both published.
		let entry = match slot {
			hash_table::Entry::Occupied(slot) => {
				representative = audit.then(|| *slot.get());
				None
			}
			hash_table::Entry::Vacant(slot) => {
				let index = u32::try_from(self.entries.len()).map_err(|_| "more than 2^32 history keys")?;
				self.entries.reserve(1);
				self.entries.push(Entry {
					key: candidate.key.take().expect("history key token was consumed"),
					hash,
					depth,
				});
				slot.insert(index);
				if audit {
					self.paths.push(0);
					self.sample.keep(&index, [0; 2], index as usize);
				}
				Some(index)
			}
		};
		Ok(Admission {
			entry,
			audit_representative: representative.map(|i| self.paths[i as usize]),
		})
	}
}

impl<K, F, S> Store<S> for TypedStore<K, F, S>
where
	K: Eq + Hash + Send + 'static,
	F: Fn(&S) -> K + Sync,
{
	fn split(&mut self, workers: usize) {
		if workers > 1 {
			self.shards.resize_with(workers, Mutex::default);
		}
	}

	fn project(&self, keys: &mut Candidates, state: &S) -> Token {
		let key = (self.project)(state);
		let hash = self.engine.digest(&key)[0];
		let entries = keys.entries::<K>();
		let token = Token(entries.len());
		entries.push(Candidate { key: Some(key), hash });
		token
	}

	fn discard(&self, keys: &mut Candidates, token: Token) {
		let entries = keys.entries::<K>();
		if token.0 + 1 == entries.len() {
			entries.pop();
		} else {
			entries[token.0].key.take();
		}
	}

	fn clear(&self, keys: &mut Candidates) {
		if keys.0.is_some() {
			keys.entries::<K>().clear();
		}
	}

	fn project_and_admit(&self, state: &S, depth: usize, per_depth: bool, path: &dyn fmt::Debug) -> bool {
		let calling = Cell::new("`key`");
		blame(
			|| {
				let key = (self.project)(state);
				let hash = self.engine.digest(&key)[0];
				calling.set("history key equality");
				let mut candidate = Candidate { key: Some(key), hash };
				// Drop the guard before a duplicate key.
				let mut inner = self.lock(hash);
				inner.admit(&mut candidate, depth, per_depth, false, false)
			},
			|| context(calling.get(), path, None),
		)
		.unwrap_or_else(|limit| panic!("{limit}"))
		.entry
		.is_some()
	}

	fn same(&self, keys: &Candidates, first: &Token, second: &Token) -> bool {
		let (a, b) = (keys.get::<K>(first), keys.get::<K>(second));
		let equal = a.key() == b.key();
		if equal {
			assert_eq!(a.hash, b.hash, "equal history keys hash differently");
		}
		equal
	}

	fn seen(&self, keys: &Candidates, token: &Token, depth: usize, per_depth: bool, audit: bool) -> Option<u32> {
		let candidate = keys.get::<K>(token);
		self.lock(candidate.hash).seen(candidate, depth, per_depth, audit)
	}

	fn admit(
		&self,
		keys: &mut Candidates,
		token: Token,
		depth: usize,
		per_depth: bool,
		audit: bool,
		audit_merges: bool,
	) -> Result<Admission, &'static str> {
		let slot = &mut keys.entries::<K>()[token.0];
		// Take ownership before locking so unwinding also releases the guard first.
		let mut candidate = Candidate {
			key: slot.key.take(),
			hash: slot.hash,
		};
		let mut table = self.lock(candidate.hash);
		table.admit(&mut candidate, depth, per_depth, audit, audit_merges)
	}

	fn set_path(&self, entry: u32, path: u32) {
		self.lock(0).paths[entry as usize] = path;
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

#[cfg(test)]
mod test;
