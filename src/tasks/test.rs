use std::cell::{Cell, RefCell};
use std::future::poll_fn;
use std::rc::Rc;
use std::task::Poll;

use super::*;
use crate::{History, history};

#[test]
fn self_wake_keeps_task_ready() {
	let mut tasks = Tasks::new();
	let mut polls = 0u8;
	let id = tasks.spawn(poll_fn(move |cx| {
		polls += 1;
		match polls {
			1 => {
				cx.waker().wake_by_ref();
				Poll::Pending
			}
			2 => {
				#[expect(clippy::waker_clone_wake, reason = "exercises Wake::wake by value")]
				cx.waker().clone().wake();
				Poll::Pending
			}
			_ => Poll::Ready(polls),
		}
	}));

	assert_eq!(tasks.state(id), Some(TaskState::Ready));
	assert_eq!(tasks.poll(id), Ok(Poll::Pending));
	assert_eq!(tasks.state(id), Some(TaskState::Ready));
	assert_eq!(tasks.poll(id), Ok(Poll::Pending));
	assert_eq!(tasks.state(id), Some(TaskState::Ready));
	assert_eq!(tasks.poll(id), Ok(Poll::Ready(&3)));
	assert_eq!(tasks.state(id), Some(TaskState::Done));
	assert_eq!(tasks.output(id), Some(&3));
	assert_eq!(tasks.poll(id), Err(Disabled));
	assert_eq!(tasks.cancel(id), Err(Disabled));
}

#[test]
fn cross_task_wake_and_stuck_detection() {
	let waiter: Rc<RefCell<Option<Waker>>> = Rc::default();
	let ready_flag = Rc::new(Cell::new(false));

	let mut tasks = Tasks::new();
	assert!(tasks.is_empty());
	assert!(tasks.is_settled());
	assert!(!tasks.is_stuck());

	let w = Rc::clone(&waiter);
	let r = Rc::clone(&ready_flag);
	let consumer = tasks.spawn(poll_fn(move |cx| {
		if r.get() {
			Poll::Ready("done")
		} else {
			*w.borrow_mut() = Some(cx.waker().clone());
			Poll::Pending
		}
	}));

	let w = Rc::clone(&waiter);
	let r = Rc::clone(&ready_flag);
	let producer = tasks.spawn(poll_fn(move |_| {
		r.set(true);
		if let Some(waker) = w.borrow_mut().take() {
			waker.wake();
		}
		Poll::Ready("sent")
	}));

	assert_eq!(tasks.len(), 2);
	assert_eq!(tasks.ready().collect::<Vec<_>>(), [consumer, producer]);
	assert_eq!(tasks.active().collect::<Vec<_>>(), [consumer, producer]);

	// Consumer parks and cannot be re-polled until woken.
	assert_eq!(tasks.poll(consumer), Ok(Poll::Pending));
	assert_eq!(tasks.state(consumer), Some(TaskState::Parked));
	assert_eq!(tasks.poll(consumer), Err(Disabled));
	assert!(!tasks.is_stuck());

	// Producer wakes consumer and finishes.
	assert_eq!(tasks.poll(producer), Ok(Poll::Ready(&"sent")));
	assert_eq!(tasks.state(consumer), Some(TaskState::Ready));
	assert_eq!(tasks.ready().collect::<Vec<_>>(), [consumer]);

	// Consumer completes; waking a stale waker does not resurrect it.
	assert_eq!(tasks.poll(consumer), Ok(Poll::Ready(&"done")));
	assert!(tasks.all_done());
	assert!(tasks.is_settled());
	assert!(!tasks.is_stuck());
}

#[test]
fn wake_after_done_or_cancel_is_ignored() {
	let saved: Rc<RefCell<Option<Waker>>> = Rc::default();
	let mut tasks = Tasks::new();

	let s = Rc::clone(&saved);
	let done_id = tasks.spawn(poll_fn(move |cx| {
		*s.borrow_mut() = Some(cx.waker().clone());
		Poll::Ready(())
	}));
	assert_eq!(tasks.poll(done_id), Ok(Poll::Ready(&())));
	saved.borrow_mut().take().unwrap().wake();
	assert_eq!(tasks.state(done_id), Some(TaskState::Done));
	assert!(!tasks.is_ready(done_id));
	assert_eq!(tasks.poll(done_id), Err(Disabled));

	let s = Rc::clone(&saved);
	let cancel_id = tasks.spawn(poll_fn(move |cx| {
		*s.borrow_mut() = Some(cx.waker().clone());
		Poll::Pending
	}));
	assert_eq!(tasks.poll(cancel_id), Ok(Poll::Pending));
	assert!(tasks.is_stuck());
	assert_eq!(tasks.cancel(cancel_id), Ok(()));
	assert_eq!(tasks.state(cancel_id), Some(TaskState::Cancelled));
	assert!(tasks.is_settled());
	assert!(!tasks.all_done());
	assert!(!tasks.is_stuck());
	assert_eq!(tasks.cancel(cancel_id), Err(Disabled));

	saved.borrow_mut().take().unwrap().wake();
	assert_eq!(tasks.state(cancel_id), Some(TaskState::Cancelled));
	assert!(!tasks.is_ready(cancel_id));
	assert_eq!(tasks.poll(cancel_id), Err(Disabled));
}

#[test]
fn cancel_drops_future_immediately_and_can_wake_peers() {
	struct WakeOnDrop {
		dropped: Rc<Cell<bool>>,
		peer: Rc<RefCell<Option<Waker>>>,
	}
	impl Drop for WakeOnDrop {
		fn drop(&mut self) {
			self.dropped.set(true);
			if let Some(waker) = self.peer.borrow_mut().take() {
				waker.wake();
			}
		}
	}

	let dropped = Rc::new(Cell::new(false));
	let peer: Rc<RefCell<Option<Waker>>> = Rc::default();

	let mut tasks = Tasks::new();
	let guard = WakeOnDrop {
		dropped: Rc::clone(&dropped),
		peer: Rc::clone(&peer),
	};
	let holder = tasks.spawn(async move {
		let _guard = guard;
		poll_fn::<(), _>(|_| Poll::Pending).await;
	});
	let p = Rc::clone(&peer);
	let d = Rc::clone(&dropped);
	let waiter = tasks.spawn(poll_fn(move |cx| {
		if d.get() {
			Poll::Ready(())
		} else {
			*p.borrow_mut() = Some(cx.waker().clone());
			Poll::Pending
		}
	}));

	assert_eq!(tasks.poll(holder), Ok(Poll::Pending));
	assert_eq!(tasks.poll(waiter), Ok(Poll::Pending));
	assert!(tasks.is_stuck());

	assert_eq!(tasks.cancel(holder), Ok(()));
	assert!(dropped.get());
	assert_eq!(tasks.state(waiter), Some(TaskState::Ready));
	assert!(!tasks.is_stuck());
	assert_eq!(tasks.poll(waiter), Ok(Poll::Ready(&())));
	assert!(tasks.is_settled());
	assert!(!tasks.all_done());
}

#[test]
fn out_of_bounds_task_id_is_disabled() {
	let mut tasks: Tasks<'_> = Tasks::new();
	let ghost = TaskId(0);
	assert_eq!(ghost.0, 0);
	assert_eq!(ghost.to_string(), "task 0");
	assert_eq!(tasks.state(ghost), None);
	assert_eq!(tasks.output(ghost), None);
	assert!(!tasks.is_ready(ghost));
	assert!(!tasks.is_active(ghost));
	assert_eq!(tasks.poll(ghost), Err(Disabled));
	assert_eq!(tasks.cancel(ghost), Err(Disabled));
}

#[test]
fn history_model_catches_lost_wakeup_on_cancel() {
	#[derive(Clone, Copy, Debug, PartialEq, Eq)]
	enum Op {
		Poll(TaskId),
		Cancel(TaskId),
	}

	struct LockModel {
		wake_on_drop: bool,
	}

	struct Lock {
		held: bool,
		waiter: Option<Waker>,
	}

	struct Guard {
		lock: Rc<RefCell<Lock>>,
		released: bool,
		wake_on_drop: bool,
	}

	impl Guard {
		fn release(mut self) {
			self.released = true;
			let mut lock = self.lock.borrow_mut();
			lock.held = false;
			if let Some(waker) = lock.waiter.take() {
				waker.wake();
			}
		}
	}

	impl Drop for Guard {
		fn drop(&mut self) {
			if self.released {
				return;
			}
			let mut lock = self.lock.borrow_mut();
			lock.held = false;
			if self.wake_on_drop
				&& let Some(waker) = lock.waiter.take()
			{
				waker.wake();
			}
		}
	}

	impl History for LockModel {
		type Event = Op;
		type Observation = Tasks<'static>;

		fn events(&self, _: &[Op], tasks: &Tasks<'static>, out: &mut Vec<Op>) {
			for id in tasks.ready() {
				out.push(Op::Poll(id));
			}
			for id in tasks.active() {
				out.push(Op::Cancel(id));
			}
		}

		fn replay(&self, history: &[Op]) -> Result<Tasks<'static>, Disabled> {
			let lock = Rc::new(RefCell::new(Lock {
				held: false,
				waiter: None,
			}));
			let wake_on_drop = self.wake_on_drop;
			let acquire = |lock: Rc<RefCell<Lock>>| async move {
				let guard = poll_fn(|cx| {
					let mut state = lock.borrow_mut();
					if !state.held {
						state.held = true;
						Poll::Ready(Guard {
							lock: Rc::clone(&lock),
							released: false,
							wake_on_drop,
						})
					} else {
						state.waiter = Some(cx.waker().clone());
						Poll::Pending
					}
				})
				.await;
				// Yield once while holding the lock so cancellation can hit mid-critical-section.
				let mut yielded = false;
				poll_fn(|cx| {
					if yielded {
						Poll::Ready(())
					} else {
						yielded = true;
						cx.waker().wake_by_ref();
						Poll::Pending
					}
				})
				.await;
				guard.release();
			};

			let mut tasks = Tasks::new();
			tasks.spawn(acquire(Rc::clone(&lock)));
			tasks.spawn(acquire(lock));

			for &op in history {
				match op {
					Op::Poll(id) => {
						let _ = tasks.poll(id)?;
					}
					Op::Cancel(id) => tasks.cancel(id)?,
				}
			}
			Ok(tasks)
		}

		fn invariant(&self, tasks: &Tasks<'static>) -> Result<(), &'static str> {
			// No external event can wake a parked task here, so any stuck state is a lost
			// wakeup even though `Cancel` is still offered on active tasks.
			if tasks.is_stuck() { Err("LostWakeup") } else { Ok(()) }
		}

		fn quiet(&self, tasks: &Tasks<'static>) -> Result<(), &'static str> {
			if tasks.is_settled() { Ok(()) } else { Err("Unsettled") }
		}
	}

	// Fixed implementation: every poll/cancel interleaving settles with zero lost wakeups.
	let covered = history(LockModel { wake_on_drop: true }, 6)
		.audit()
		.cover("both_done", |_, t, _| t.all_done())
		.cover("cancel_wakes_peer", |_, t, _| {
			t.state(TaskId(0)) == Some(TaskState::Cancelled) && t.state(TaskId(1)) == Some(TaskState::Done)
		})
		.check()
		.unwrap();
	assert!(covered.witness("both_done").is_some());
	assert!(covered.witness("cancel_wakes_peer").is_some());
	assert_eq!(covered.stats.refused, 0);

	// Negative control: forgetting to wake on drop strands the waiting task.
	let err = history(LockModel { wake_on_drop: false }, 6)
		.audit()
		.check()
		.unwrap_err();
	assert_eq!(err.rule(), Some("LostWakeup"));
	assert_eq!(
		err.broken().unwrap().events,
		[Op::Poll(TaskId(0)), Op::Poll(TaskId(1)), Op::Cancel(TaskId(0))]
	);
}

#[test]
fn background_driver_does_not_block_settling() {
	let driver_waker: Rc<RefCell<Option<Waker>>> = Rc::default();
	let request_waker: Rc<RefCell<Option<Waker>>> = Rc::default();
	let response = Rc::new(Cell::new(false));

	let mut tasks = Tasks::new();
	let w = Rc::clone(&driver_waker);
	let rw = Rc::clone(&request_waker);
	let resp = Rc::clone(&response);
	let driver = tasks.spawn_background(poll_fn(move |cx| {
		// Deliver a response to the request when woken by I/O, then park again forever.
		if let Some(waker) = rw.borrow_mut().take() {
			resp.set(true);
			waker.wake();
		}
		*w.borrow_mut() = Some(cx.waker().clone());
		Poll::<()>::Pending
	}));
	let rw = Rc::clone(&request_waker);
	let resp = Rc::clone(&response);
	let request = tasks.spawn(poll_fn(move |cx| {
		if resp.get() {
			Poll::Ready(())
		} else {
			*rw.borrow_mut() = Some(cx.waker().clone());
			Poll::Pending
		}
	}));

	// Parked driver, ready request: not stuck, not settled.
	assert_eq!(tasks.poll(driver), Ok(Poll::Pending));
	assert_eq!(tasks.state(driver), Some(TaskState::Parked));
	assert!(!tasks.is_stuck());
	assert!(!tasks.is_settled());

	// Parked driver + parked request: stuck.
	assert_eq!(tasks.poll(request), Ok(Poll::Pending));
	assert!(tasks.is_stuck());

	// Ready driver + parked request: not stuck.
	driver_waker.borrow_mut().take().unwrap().wake();
	assert_eq!(tasks.ready().collect::<Vec<_>>(), [driver]);
	assert!(!tasks.is_stuck());

	// Driver wakes the request, then parks; the request finishes.
	assert_eq!(tasks.poll(driver), Ok(Poll::Pending));
	assert_eq!(tasks.poll(request), Ok(Poll::Ready(&())));

	// Parked driver + done request: settled, all done, not stuck.
	assert_eq!(tasks.state(driver), Some(TaskState::Parked));
	assert!(tasks.is_settled());
	assert!(tasks.all_done());
	assert!(!tasks.is_stuck());

	// Background tasks still cancel like any other.
	assert_eq!(tasks.cancel(driver), Ok(()));
	assert_eq!(tasks.state(driver), Some(TaskState::Cancelled));
	assert!(tasks.all_done());
}

/// Brute-force every role and state combination of up to three tasks against the documented
/// definitions of `is_settled`, `all_done`, and `is_stuck`.
#[test]
fn foreground_predicates_match_definition() {
	const STATES: [TaskState; 4] = [
		TaskState::Ready,
		TaskState::Parked,
		TaskState::Done,
		TaskState::Cancelled,
	];

	fn build(spec: &[(bool, TaskState)]) -> Tasks<'static> {
		let mut tasks = Tasks::new();
		for &(background, state) in spec {
			let future = poll_fn(move |_| match state {
				TaskState::Done => Poll::Ready(()),
				_ => Poll::Pending,
			});
			let id = if background {
				tasks.spawn_background(future)
			} else {
				tasks.spawn(future)
			};
			match state {
				TaskState::Ready => {}
				TaskState::Parked | TaskState::Done => {
					let _ = tasks.poll(id).unwrap();
				}
				TaskState::Cancelled => tasks.cancel(id).unwrap(),
			}
			assert_eq!(tasks.state(id), Some(state));
		}
		tasks
	}

	let mut checked = 0;
	for len in 0..=3u32 {
		for code in 0..8usize.pow(len) {
			let spec: Vec<(bool, TaskState)> = (0..len)
				.map(|i| {
					let digit = code / 8usize.pow(i) % 8;
					(digit >= 4, STATES[digit % 4])
				})
				.collect();
			let tasks = build(&spec);
			let foreground = || {
				spec.iter()
					.filter(|(background, _)| !background)
					.map(|&(_, state)| state)
			};
			let settled = foreground().all(|state| matches!(state, TaskState::Done | TaskState::Cancelled));
			let all_done = foreground().all(|state| state == TaskState::Done);
			let any_ready = spec.iter().any(|&(_, state)| state == TaskState::Ready);
			assert_eq!(tasks.is_settled(), settled, "{spec:?}");
			assert_eq!(tasks.all_done(), all_done, "{spec:?}");
			assert_eq!(tasks.is_stuck(), !settled && !any_ready, "{spec:?}");
			checked += 1;
		}
	}
	assert_eq!(checked, 1 + 8 + 64 + 512);
}
