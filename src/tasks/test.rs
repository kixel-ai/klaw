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

#[test]
fn reuse_ends_at_an_escaped_registration_even_across_threads() {
	let saved = RefCell::new(None);
	let count = Cell::new(0);
	let first = Cell::new(std::ptr::null());
	let mut tasks = Tasks::new();
	let id = tasks
		.spawn(poll_fn(|cx| {
			let n = count.get();
			count.set(n + 1);
			let waker = cx.waker();
			match n {
				0 => {
					first.set(waker.data());
					waker.wake_by_ref();
				}
				1 => {
					assert_eq!(first.get(), waker.data(), "uncloned registration was replaced");
					saved.replace(Some(waker.clone()));
				}
				2 => {
					assert_eq!(first.get(), waker.data(), "last external clone was dropped");
					saved.replace(Some(waker.clone()));
				}
				3 => {
					assert_ne!(first.get(), waker.data());
					saved.replace(Some(waker.clone()));
					return Poll::Ready(42);
				}
				_ => unreachable!(),
			}
			Poll::Pending
		}))
		.id();
	assert_eq!(tasks.poll(id), Ok(Poll::Pending));
	assert_eq!(tasks.poll(id), Ok(Poll::Pending));
	assert_eq!(tasks.orphaned(), None);
	let old = saved.take().unwrap();
	thread::spawn(move || drop(old.clone())).join().unwrap();
	assert_eq!(tasks.orphaned(), Some(id));
	assert_eq!(tasks.poll_spurious(id), Ok(Poll::Pending));
	let old = saved.take().unwrap();
	let clone = thread::scope(|scope| {
		let clone = scope.spawn(move || old.clone());
		assert_eq!(tasks.poll_spurious(id), Ok(Poll::Ready(())));
		clone.join().unwrap()
	});
	saved.take().unwrap().wake();
	assert_eq!(tasks.stale_waker(), None);
	thread::spawn(move || clone.wake()).join().unwrap();
	assert!(tasks.is_stale_waker(id));
	assert_eq!(tasks.stale_waker(), Some(id));
	assert_eq!(tasks.state(id), Some(TaskState::Done));
}

#[test]
fn a_panicking_destructor_drops_the_output_during_unwind() {
	use std::panic::{AssertUnwindSafe, catch_unwind};
	use std::rc::Rc;

	struct Panics(Rc<()>);

	impl Future for Panics {
		type Output = Rc<()>;

		fn poll(self: std::pin::Pin<&mut Self>, _: &mut std::task::Context<'_>) -> Poll<Self::Output> {
			Poll::Ready(self.0.clone())
		}
	}

	impl Drop for Panics {
		fn drop(&mut self) {
			panic!("dropping a ready future");
		}
	}

	let output = Rc::new(());
	let mut tasks = Tasks::new();
	let handle = tasks.spawn(Panics(output.clone()));
	let panic = catch_unwind(AssertUnwindSafe(|| tasks.poll(handle.id()))).unwrap_err();
	assert_eq!(panic.downcast_ref::<&str>(), Some(&"dropping a ready future"));
	assert_eq!(Rc::strong_count(&output), 1, "output survived the unwind");
	assert_eq!(tasks.state(handle.id()), Some(TaskState::Parked));
	assert!(tasks.output(handle).is_none());
	assert!(catch_unwind(AssertUnwindSafe(|| tasks.poll_spurious(handle.id()))).is_err());
	tasks.cancel(handle.id()).unwrap();
}
