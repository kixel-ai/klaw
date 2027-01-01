use std::cell::{Cell, RefCell};
use std::future::poll_fn;
use std::task::Poll;
use std::thread;

use super::{Disabled, TaskState, Tasks};

#[test]
fn only_the_latest_registration_can_wake_a_task() {
	let registration = RefCell::new(None);
	let mut tasks = Tasks::new();
	let id = tasks
		.spawn(poll_fn(|cx| {
			registration.replace(Some(cx.waker().clone()));
			Poll::<()>::Pending
		}))
		.id();
	assert_eq!(tasks.poll(id), Ok(Poll::Pending));
	let old = registration.take().unwrap();
	assert_eq!(tasks.poll(id), Err(Disabled));
	assert_eq!(tasks.poll_spurious(id), Ok(Poll::Pending));
	let latest = registration.take().unwrap();
	assert!(!old.will_wake(&latest));
	assert_eq!(tasks.orphaned(), None);
	thread::spawn(move || old.wake()).join().unwrap();
	assert_eq!(tasks.stale_waker(), Some(id));
	assert_eq!(tasks.state(id), Some(TaskState::Parked));
	thread::scope(|scope| {
		scope.spawn(|| latest.wake_by_ref());
		latest.wake_by_ref();
	});
	assert_eq!(tasks.poll(id), Ok(Poll::Pending));
	assert_eq!(tasks.poll(id), Err(Disabled));
	drop(registration.take());
	assert_eq!(tasks.orphaned(), Some(id));
	assert_eq!(tasks.cancel(id), Ok(()));
	assert_eq!(tasks.stale_waker(), Some(id));
}

struct Dropped<'a>(&'a Cell<bool>);

impl Drop for Dropped<'_> {
	fn drop(&mut self) {
		assert!(!self.0.replace(true));
	}
}

#[test]
fn cancellation_drops_the_future_even_with_an_outstanding_waker() {
	let dropped = Cell::new(false);
	let registration = RefCell::new(None);
	let mut tasks = Tasks::new();
	let id = tasks
		.spawn(async {
			let _guard = Dropped(&dropped);
			poll_fn(|cx| {
				registration.replace(Some(cx.waker().clone()));
				Poll::<()>::Pending
			})
			.await;
		})
		.id();
	assert_eq!(tasks.poll(id), Ok(Poll::Pending));
	assert!(!dropped.get());
	let waker = registration.take().unwrap();
	tasks.cancel(id).unwrap();
	assert!(dropped.get());
	waker.wake_by_ref();
	assert_eq!(tasks.state(id), Some(TaskState::Cancelled));
	assert_eq!(tasks.poll_spurious(id), Err(Disabled));
	assert_eq!(tasks.cancel(id), Err(Disabled));
	assert_eq!(tasks.stale_waker(), None);
	drop(tasks);
	waker.wake();
}
