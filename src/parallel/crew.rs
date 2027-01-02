//! The threads of a search, which take each turn together, and what they wait and lock with.

use std::ops::Deref;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering, fence};
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError, TryLockError};
use std::thread::{self, Thread};

#[cfg(test)]
mod test;

/// How often a waiting thread looks for what it waits for before it parks: tens of
/// microseconds, about what waking a parked thread costs, so a wait never costs much over twice
/// the better choice.
const SPINS: usize = if cfg!(miri) { 0 } else { 2_000 };

/// A value on cache lines of its own, so writing it does not slow threads reading its
/// neighbors. Two 64-byte lines, as some processors fetch them in pairs.
#[repr(align(128))]
#[derive(Default)]
pub(super) struct Padded<T>(pub(super) T);

impl<T> Deref for Padded<T> {
	type Target = T;

	fn deref(&self) -> &T {
		&self.0
	}
}

/// Lock `mutex`, though a thread panicked holding it: the search then stops, or reads only what
/// a panic leaves whole.
#[allow(clippy::disallowed_methods, reason = "central poison-recovering lock helper")]
pub(crate) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
	mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// As [`lock`], or `None` if another thread holds it.
pub(super) fn try_lock<T>(mutex: &Mutex<T>) -> Option<MutexGuard<'_, T>> {
	match mutex.try_lock() {
		Ok(guard) => Some(guard),
		Err(TryLockError::Poisoned(poisoned)) => Some(poisoned.into_inner()),
		Err(TryLockError::WouldBlock) => None,
	}
}

/// Wakes one thread, which spins a while before it parks.
#[derive(Default)]
pub(super) struct Bell {
	parked: AtomicBool,
	/// The thread that waits, set before it first parks.
	thread: OnceLock<Thread>,
}

impl Bell {
	/// Wait until `ready`, which whoever makes it so must [`ring`](Bell::ring) after.
	pub(super) fn wait(&self, ready: impl Fn() -> bool) {
		for _ in 0..SPINS {
			if ready() {
				return;
			}
			std::hint::spin_loop();
		}
		self.thread.get_or_init(thread::current);
		self.parked.store(true, Ordering::Release);
		loop {
			// Paired with the fence in `ring`: either this sees what made it ready, or the
			// ringer sees it parked.
			fence(Ordering::SeqCst);
			if ready() {
				break;
			}
			thread::park();
		}
		self.parked.store(false, Ordering::Relaxed);
	}

	pub(super) fn ring(&self) {
		fence(Ordering::SeqCst);
		if self.parked.load(Ordering::Acquire) {
			self.thread.get().expect("set before parking").unpark();
		}
	}
}

/// Runs turns, each on the first few of a search's threads: the first, which starts every turn,
/// and others that wait for one between.
pub(crate) struct Crew {
	posts: Vec<Padded<Post>>,
	/// The threads done with the turn.
	finished: Padded<AtomicUsize>,
	/// How many turns every thread finished.
	turns: Padded<AtomicUsize>,
	/// Whether no turn follows, set by the thread that ends the search.
	stop: Padded<AtomicBool>,
}

/// Where one thread waits.
#[derive(Default)]
struct Post {
	/// The last turn the thread was told to take, counting from 1.
	turn: AtomicUsize,
	bell: Bell,
}

impl Crew {
	pub(crate) fn new(threads: usize) -> Self {
		Self {
			posts: (0..threads).map(|_| Padded::default()).collect(),
			finished: Padded::default(),
			turns: Padded::default(),
			stop: Padded::default(),
		}
	}

	pub(crate) fn halt(&self) {
		self.stop.store(true, Ordering::Release);
		for post in &self.posts {
			post.bell.ring();
		}
	}

	pub(crate) fn stopped(&self) -> bool {
		self.stop.load(Ordering::Acquire)
	}

	/// Start the next turn on the first `active` threads, from the first thread, which takes it
	/// too and must have [`finish`](Crew::finish)ed the last.
	pub(crate) fn start(&self, active: usize) {
		let turn = self.turns.load(Ordering::Relaxed) + 1;
		for post in &self.posts[1..active] {
			post.turn.store(turn, Ordering::Release);
			post.bell.ring();
		}
	}

	/// Take each turn thread `index`, not the first, is told to until the crew halts.
	pub(crate) fn work(&self, index: usize, mut turn: impl FnMut()) {
		let post = &self.posts[index];
		let mut taken = 0;
		loop {
			post.bell
				.wait(|| self.stopped() || post.turn.load(Ordering::Acquire) != taken);
			if self.stopped() {
				return;
			}
			taken = post.turn.load(Ordering::Acquire);
			turn();
		}
	}

	/// Thread `index` is done with a turn `active` threads take. The first waits for the others,
	/// unless the crew halts.
	pub(crate) fn finish(&self, index: usize, active: usize) {
		// No turn ends before this thread is done with it.
		let turn = self.turns.load(Ordering::Relaxed);
		if self.finished.fetch_add(1, Ordering::AcqRel) + 1 == active {
			self.finished.store(0, Ordering::Relaxed);
			self.turns.store(turn + 1, Ordering::Release);
			if index != 0 {
				self.posts[0].bell.ring();
			}
		} else if index == 0 {
			self.posts[0]
				.bell
				.wait(|| self.stopped() || self.turns.load(Ordering::Acquire) != turn);
		}
	}
}

/// Halts a [`Crew`] when dropped, releasing every waiting thread.
pub(super) struct Halt<'a>(pub(super) &'a Crew);

impl Drop for Halt<'_> {
	fn drop(&mut self) {
		self.0.halt();
	}
}
