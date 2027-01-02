//! What a worker asks of fairness classes while it holds the lock the others need.

use std::cell::Cell;
use std::hash::Hasher;
use std::sync::LazyLock;

use super::*;

static SHARED: LazyLock<Mutex<Shared<Class>>> = LazyLock::new(|| {
	Mutex::new(Shared {
		classes: Classes::new(),
		graph: StateGraph::new(0),
		rows: Vec::new(),
	})
});

thread_local! {
	/// How often a [`Class`] was cloned, compared and hashed, with [`SHARED`] locked and not.
	static CALLS: Cell<[[usize; 3]; 2]> = const { Cell::new([[0; 3]; 2]) };
}

#[derive(Debug, Eq)]
struct Class(u8);

fn count(call: usize) {
	let locked = SHARED.try_lock().is_err();
	let mut calls = CALLS.get();
	calls[usize::from(!locked)][call] += 1;
	CALLS.set(calls);
}

impl Clone for Class {
	fn clone(&self) -> Self {
		count(0);
		Self(self.0)
	}
}

impl PartialEq for Class {
	fn eq(&self, other: &Self) -> bool {
		count(1);
		self.0 == other.0
	}
}

impl Hash for Class {
	fn hash<H: Hasher>(&self, hasher: &mut H) {
		count(2);
		self.0.hash(hasher);
	}
}

/// Only the shared table's own lookup and insertion run under the lock, never the worker's.
#[test]
fn a_worker_adds_its_own_class_unlocked() {
	let label = |writer: &mut Writer<Class>| {
		CALLS.set([[0; 3]; 2]);
		writer.promised.push(Fairness::Weak(Class(7)));
		(writer.label(&SHARED), CALLS.get())
	};
	let (mut first, mut second) = (Writer::default(), Writer::default());
	// The shared table takes a clone, and keeps another by its hash.
	assert_eq!(label(&mut first), (1, [[2, 0, 1], [1, 0, 1]]));
	// It already has the class, so the second worker only compares it there.
	assert_eq!(label(&mut second), (1, [[0, 1, 0], [1, 0, 1]]));
	// Once a worker knows a class it needs no lock.
	assert_eq!(label(&mut first), (1, [[0; 3], [0, 1, 0]]));
}

/// `Recording::fits` stops before `graph::MOST` (`u32::MAX - 1`), so a valid state index
/// can never collide with `STUTTER` (`u32::MAX`) or overflow `Number::new`.
#[test]
fn recording_limit_excludes_stutter_and_overflow() {
	use crate::Liveness;
	use crate::coverage::Goals;
	use crate::tests::Chain;

	let goals = Goals::<Goal<'_, Chain>>::default();
	let seen = Seen::new(&goals);
	let recording = Recording::<Chain, Liveness> {
		properties: &[],
		judges: Vec::new(),
		seen: &seen,
		shared: Mutex::new(Shared {
			classes: Classes::new(),
			graph: StateGraph::new(0),
			rows: Vec::new(),
		}),
		batches: Vec::new(),
		commit_rows: Mutex::default(),
		commit_in: Mutex::new(None),
		commit_out: Vec::new(),
	};
	assert!(recording.fits(0));
	assert!(recording.fits(graph::MOST - 1));
	assert!(!recording.fits(graph::MOST));
	assert!(!recording.fits(STUTTER.index as usize));
	assert_eq!(recording.overflow(), graph::OVERFLOW);
}
