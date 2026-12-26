//! Polling real futures by hand and under a history search, through the public API.

use std::cell::{Cell, RefCell};
use std::future::poll_fn;
use std::rc::Rc;
use std::task::{Poll, Waker};

use klaw::{Disabled, History, ReplayCx, TaskId, TaskState, TaskStep, Tasks, history};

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

/// The ID of the task any pool spawns after `index` others.
fn nth(index: usize) -> TaskId {
	let mut tasks = Tasks::new();
	for _ in 0..index {
		tasks.spawn(async {});
	}
	tasks.spawn(async {})
}

#[test]
fn unspawned_task_id_has_no_state() {
	let mut tasks = Tasks::new();
	tasks.spawn(async {});
	let ghost = nth(1);
	assert_eq!(ghost.index(), 1);
	assert_eq!(ghost.to_string(), "task 1");
	assert_eq!(tasks.state(ghost), None);
	assert_eq!(tasks.output(ghost), None);
	assert!(!tasks.is_ready(ghost));
	assert!(!tasks.is_active(ghost));
	assert!(!tasks.is_background(ghost));
	assert!(!tasks.is_orphaned(ghost));
}

#[test]
#[should_panic(expected = "task 1 was not spawned in this pool")]
fn poll_panics_on_unspawned_task_id() {
	let mut tasks = Tasks::new();
	tasks.spawn(async {});
	let _ = tasks.poll(nth(1));
}

#[test]
#[should_panic(expected = "task 1 was not spawned in this pool")]
fn cancel_panics_on_unspawned_task_id() {
	let mut tasks = Tasks::new();
	tasks.spawn(async {});
	let _ = tasks.cancel(nth(1));
}

#[test]
fn schedule_helpers_offer_and_apply_steps() {
	let mut tasks = Tasks::new();
	let parked = tasks.spawn(std::future::pending::<()>());
	let ready = tasks.spawn(async {});
	let poll = TaskStep::Poll(parked);
	assert_eq!(tasks.apply(poll), Ok(()));

	let offered = |history: &[TaskStep], max_cancels| {
		let mut out = Vec::new();
		tasks.offer_with_cancels(history, max_cancels, &mut out);
		out
	};
	let polls = [TaskStep::Poll(ready)];
	let with_cancels = [TaskStep::Poll(ready), TaskStep::Cancel(parked), TaskStep::Cancel(ready)];
	let mut out = Vec::new();
	tasks.offer(&mut out);
	assert_eq!(out, polls);
	assert_eq!(offered(&[poll], 0), polls);
	assert_eq!(offered(&[poll], 1), with_cancels);
	assert_eq!(offered(&[poll, TaskStep::Cancel(parked)], 1), polls);
	assert_eq!(offered(&[poll, TaskStep::Cancel(parked)], 2), with_cancels);

	// Replay stops at the first refused step: the parked task cannot be polled again.
	assert_eq!(
		tasks.replay(&[TaskStep::Poll(ready), poll, TaskStep::Cancel(parked)]),
		Err(Disabled)
	);
	assert_eq!(tasks.state(ready), Some(TaskState::Done));
	assert_eq!(tasks.state(parked), Some(TaskState::Parked));
	assert_eq!(tasks.check_settled(), Err("Unsettled"));
	assert_eq!(tasks.replay(&[TaskStep::Cancel(parked)]), Ok(()));
	assert_eq!(tasks.check_settled(), Ok(()));
	assert_eq!(tasks.check_stuck(), Ok(()));
}

/// Which pool the orphan models below build.
#[derive(Clone, Copy)]
enum Orphan {
	/// Task 0 parks without registering its waker, beside an independent task.
	Unregistered,
	/// Task 0 registers its waker in a slot that task 1 then clears without waking it.
	DroppedByPeer,
	/// As `DroppedByPeer`, but task 1 wakes it: the correct implementation.
	WokenByPeer,
	/// A background task parks without registering its waker, beside an independent task.
	Background,
}

impl Orphan {
	fn spawn(self) -> Tasks<'static> {
		let slot: Rc<RefCell<Option<Waker>>> = Rc::default();
		let mut tasks = Tasks::new();
		match self {
			Self::Unregistered => {
				tasks.spawn(std::future::pending());
				tasks.spawn(async {});
			}
			Self::DroppedByPeer | Self::WokenByPeer => {
				let sent = Rc::new(Cell::new(false));
				let (s, done) = (Rc::clone(&slot), Rc::clone(&sent));
				tasks.spawn(poll_fn(move |cx| {
					if done.get() {
						return Poll::Ready(());
					}
					*s.borrow_mut() = Some(cx.waker().clone());
					Poll::Pending
				}));
				tasks.spawn(async move {
					sent.set(true);
					let waker = slot.borrow_mut().take();
					if let Some(waker) = waker
						&& matches!(self, Self::WokenByPeer)
					{
						waker.wake();
					}
				});
				// A bystander stays ready, so only the orphan check can fire on the drop step.
				tasks.spawn(async {});
			}
			Self::Background => {
				tasks.spawn_background(std::future::pending());
				tasks.spawn(async {});
			}
		}
		tasks
	}
}

impl History for Orphan {
	type Event = TaskStep;
	type Observation = Tasks<'static>;

	fn events(&self, history: &[TaskStep], tasks: &Tasks<'static>, out: &mut Vec<TaskStep>) {
		// Cancelling the waking peer would strand task 0 for real, so that model offers only polls.
		let max_cancels = usize::from(!matches!(self, Self::WokenByPeer));
		tasks.offer_with_cancels(history, max_cancels, out);
	}

	fn replay(&self, history: &[TaskStep], _: &mut ReplayCx) -> Result<Tasks<'static>, Disabled> {
		let mut tasks = self.spawn();
		tasks.replay(history)?;
		Ok(tasks)
	}

	fn invariant(&self, tasks: &Tasks<'static>) -> Result<(), &'static str> {
		tasks.check_stuck()
	}

	fn quiet(&self, tasks: &Tasks<'static>) -> Result<(), &'static str> {
		tasks.check_settled()
	}
}

#[test]
fn orphaned_waker_is_caught_on_the_step_that_loses_it() {
	let first = nth(0);
	let second = nth(1);
	for (model, steps) in [
		(Orphan::Unregistered, vec![TaskStep::Poll(first)]),
		(
			Orphan::DroppedByPeer,
			vec![TaskStep::Poll(first), TaskStep::Poll(second)],
		),
	] {
		// Every proper prefix is healthy and the last step loses the only waker.
		for len in 0..steps.len() {
			assert_eq!(
				model
					.replay(&steps[..len], &mut ReplayCx::default())
					.unwrap()
					.orphaned(),
				None
			);
		}
		let tasks = model.replay(&steps, &mut ReplayCx::default()).unwrap();
		assert_eq!(tasks.orphaned(), Some(first));
		assert!(tasks.is_stuck());
		assert!(tasks.ready().next().is_some(), "another task is still ready");

		// The checker reports the same shortest trace while `Cancel` is on offer.
		let err = history(model).max_depth(5).audit().check().unwrap_err();
		assert_eq!(err.rule(), Some("LostWakeup"));
		assert_eq!(err.violation().unwrap().trace(), &steps);
	}
}

#[test]
fn surviving_or_background_wakers_are_not_orphaned() {
	for model in [Orphan::WokenByPeer, Orphan::Background] {
		let covered = history(model)
			.max_depth(7)
			.audit()
			.cover("parked", |_, tasks| tasks.state(nth(0)) == Some(TaskState::Parked))
			.cover("all_done", |_, tasks| tasks.all_done())
			.check()
			.unwrap();
		assert_eq!(covered.stats.refused, 0);
	}
}

#[test]
fn history_model_catches_lost_wakeup_on_cancel() {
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
		type Event = TaskStep;
		type Observation = Tasks<'static>;

		fn events(&self, history: &[TaskStep], tasks: &Tasks<'static>, out: &mut Vec<TaskStep>) {
			tasks.offer_with_cancels(history, usize::MAX, out);
		}

		fn replay(&self, history: &[TaskStep], _: &mut ReplayCx) -> Result<Tasks<'static>, Disabled> {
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

			tasks.replay(history)?;
			Ok(tasks)
		}

		fn invariant(&self, tasks: &Tasks<'static>) -> Result<(), &'static str> {
			// No external event can wake a parked task here, so any stuck state is a lost
			// wakeup even though `Cancel` is still offered on active tasks.
			tasks.check_stuck()
		}

		fn quiet(&self, tasks: &Tasks<'static>) -> Result<(), &'static str> {
			tasks.check_settled()
		}
	}

	// Fixed implementation: every poll/cancel interleaving settles with zero lost wakeups.
	let covered = history(LockModel { wake_on_drop: true })
		.max_depth(6)
		.audit()
		.cover("both_done", |_, t| t.all_done())
		.cover("cancel_wakes_peer", |_, t| {
			t.state(nth(0)) == Some(TaskState::Cancelled) && t.state(nth(1)) == Some(TaskState::Done)
		})
		.check()
		.unwrap();
	assert!(covered.witness("both_done").is_some());
	assert!(covered.witness("cancel_wakes_peer").is_some());
	assert_eq!(covered.stats.refused, 0);

	// Negative control: forgetting to wake on drop strands the waiting task.
	let err = history(LockModel { wake_on_drop: false })
		.max_depth(6)
		.audit()
		.check()
		.unwrap_err();
	assert_eq!(err.rule(), Some("LostWakeup"));
	assert_eq!(
		err.violation().unwrap().trace(),
		&[TaskStep::Poll(nth(0)), TaskStep::Poll(nth(1)), TaskStep::Cancel(nth(0))]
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
/// definitions of `is_settled`, `all_done`, `orphaned`, and `is_stuck`.
#[test]
fn foreground_predicates_match_definition() {
	/// Task state, and whether a waker clone survives outside the pool.
	const STATES: [(TaskState, bool); 5] = [
		(TaskState::Ready, false),
		(TaskState::Parked, true),
		(TaskState::Parked, false),
		(TaskState::Done, false),
		(TaskState::Cancelled, false),
	];

	type Spec = (bool, (TaskState, bool));

	fn build(spec: &[Spec], wakers: &Rc<RefCell<Vec<Waker>>>) -> Tasks<'static> {
		let mut tasks = Tasks::new();
		for &(background, (state, registered)) in spec {
			let wakers = Rc::clone(wakers);
			let future = poll_fn(move |cx| {
				if registered {
					wakers.borrow_mut().push(cx.waker().clone());
				}
				match state {
					TaskState::Done => Poll::Ready(()),
					_ => Poll::Pending,
				}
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
		for code in 0..10usize.pow(len) {
			let spec: Vec<Spec> = (0..len)
				.map(|i| {
					let digit = code / 10usize.pow(i) % 10;
					(digit >= 5, STATES[digit % 5])
				})
				.collect();
			let wakers = Rc::default();
			let tasks = build(&spec, &wakers);
			let foreground = || {
				spec.iter()
					.filter(|(background, _)| !background)
					.map(|&(_, (state, _))| state)
			};
			let settled = foreground().all(|state| matches!(state, TaskState::Done | TaskState::Cancelled));
			let all_done = foreground().all(|state| state == TaskState::Done);
			let any_ready = spec.iter().any(|&(_, (state, _))| state == TaskState::Ready);
			let orphaned = spec
				.iter()
				.position(|&(background, state)| !background && state == (TaskState::Parked, false));
			assert_eq!(tasks.orphaned().map(TaskId::index), orphaned, "{spec:?}");
			assert_eq!(
				tasks.ids().map(TaskId::index).collect::<Vec<_>>(),
				Vec::from_iter(0..spec.len())
			);
			for (id, &(background, state)) in tasks.ids().zip(&spec) {
				assert_eq!(tasks.is_background(id), background, "{spec:?}");
				let orphaned = !background && state == (TaskState::Parked, false);
				assert_eq!(tasks.is_orphaned(id), orphaned, "{spec:?}");
			}
			assert_eq!(tasks.is_settled(), settled, "{spec:?}");
			assert_eq!(tasks.all_done(), all_done, "{spec:?}");
			assert_eq!(
				tasks.is_stuck(),
				orphaned.is_some() || (!settled && !any_ready),
				"{spec:?}"
			);
			checked += 1;
		}
	}
	assert_eq!(checked, 1 + 10 + 100 + 1000);
}

/// A consumer awaiting two sends from a producer that yields between them and wakes the stored
/// waker by reference, leaving it in the slot.
struct StaleWaker {
	/// Replace a stored waker that fails `will_wake`; otherwise only the first is ever registered.
	update: bool,
}

impl History for StaleWaker {
	type Event = TaskStep;
	type Observation = Tasks<'static>;

	fn events(&self, _: &[TaskStep], tasks: &Tasks<'static>, out: &mut Vec<TaskStep>) {
		tasks.offer(out);
	}

	fn replay(&self, history: &[TaskStep], _: &mut ReplayCx) -> Result<Tasks<'static>, Disabled> {
		let update = self.update;
		let slot: Rc<RefCell<Option<Waker>>> = Rc::default();
		let sent = Rc::new(Cell::new(0u8));
		let mut tasks = Tasks::new();
		let (s, n) = (Rc::clone(&slot), Rc::clone(&sent));
		tasks.spawn(poll_fn(move |cx| {
			if n.get() == 2 {
				return Poll::Ready(());
			}
			let mut slot = s.borrow_mut();
			if slot.as_ref().is_none_or(|waker| update && !waker.will_wake(cx.waker())) {
				*slot = Some(cx.waker().clone());
			}
			Poll::Pending
		}));
		tasks.spawn(poll_fn(move |cx| {
			sent.set(sent.get() + 1);
			if let Some(waker) = slot.borrow().as_ref() {
				waker.wake_by_ref();
			}
			if sent.get() == 2 {
				return Poll::Ready(());
			}
			cx.waker().wake_by_ref();
			Poll::Pending
		}));
		tasks.replay(history)?;
		Ok(tasks)
	}

	fn invariant(&self, tasks: &Tasks<'static>) -> Result<(), &'static str> {
		tasks.check_stuck()
	}

	fn quiet(&self, tasks: &Tasks<'static>) -> Result<(), &'static str> {
		tasks.check_settled()
	}
}

#[test]
fn stale_waker_is_caught_on_the_poll_that_keeps_it() {
	let (consumer, producer) = (nth(0), nth(1));
	let steps = [consumer, producer, consumer].map(TaskStep::Poll);

	let fixed = StaleWaker { update: true };
	let tasks = fixed.replay(&steps, &mut ReplayCx::default()).unwrap();
	assert_eq!(tasks.state(consumer), Some(TaskState::Parked));
	assert_eq!(tasks.orphaned(), None);
	let covered = history(fixed)
		.max_depth(6)
		.audit()
		.cover("all_done", |_, tasks| tasks.all_done())
		.check()
		.unwrap();
	assert_eq!(covered.stats.refused, 0);

	let buggy = StaleWaker { update: false };
	let err = history(StaleWaker { update: false })
		.max_depth(6)
		.audit()
		.check()
		.unwrap_err();
	assert_eq!(err.rule(), Some("LostWakeup"));
	assert_eq!(err.violation().unwrap().trace(), &steps);
	let mut tasks = buggy.replay(&steps, &mut ReplayCx::default()).unwrap();
	assert_eq!(tasks.orphaned(), Some(consumer));
	assert!(tasks.is_ready(producer), "caught before the pool runs dry");

	// The producer's last send fires only the stale waker, which no longer reaches the consumer.
	assert_eq!(tasks.poll(producer), Ok(Poll::Ready(&())));
	assert_eq!(tasks.state(consumer), Some(TaskState::Parked));
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SpuriousStep {
	Step(TaskStep),
	Spurious(TaskId),
}

/// A receiver awaiting one value, offered up to `max_spurious` spurious polls per history.
#[derive(Clone, Copy)]
struct SpuriousRecv {
	/// Recheck the value on every poll; otherwise any poll after the first assumes it arrived.
	guarded: bool,
	max_spurious: usize,
}

impl History for SpuriousRecv {
	type Event = SpuriousStep;
	type Observation = Tasks<'static, Option<u8>>;

	fn events(&self, history: &[SpuriousStep], tasks: &Self::Observation, out: &mut Vec<SpuriousStep>) {
		let mut steps = Vec::new();
		tasks.offer(&mut steps);
		out.extend(steps.into_iter().map(SpuriousStep::Step));
		let spurious = history
			.iter()
			.filter(|step| matches!(step, SpuriousStep::Spurious(_)))
			.count();
		if spurious < self.max_spurious {
			out.extend(tasks.active().map(SpuriousStep::Spurious));
		}
	}

	fn replay(&self, history: &[SpuriousStep], _: &mut ReplayCx) -> Result<Self::Observation, Disabled> {
		let guarded = self.guarded;
		let slot: Rc<RefCell<Option<Waker>>> = Rc::default();
		let value = Rc::new(Cell::new(None));
		let mut tasks = Tasks::new();
		let (s, v) = (Rc::clone(&slot), Rc::clone(&value));
		let mut parked = false;
		tasks.spawn(poll_fn(move |cx| {
			if v.get().is_some() || (parked && !guarded) {
				return Poll::Ready(v.get());
			}
			parked = true;
			*s.borrow_mut() = Some(cx.waker().clone());
			Poll::Pending
		}));
		tasks.spawn(async move {
			value.set(Some(7));
			if let Some(waker) = slot.borrow_mut().take() {
				waker.wake();
			}
			None
		});
		for &step in history {
			match step {
				SpuriousStep::Step(step) => tasks.apply(step)?,
				SpuriousStep::Spurious(id) => tasks.poll_spurious(id).map(|_| ())?,
			}
		}
		Ok(tasks)
	}

	fn invariant(&self, tasks: &Self::Observation) -> Result<(), &'static str> {
		tasks.check_stuck()?;
		match tasks.output(nth(0)) {
			Some(None) => Err("Garbage"),
			_ => Ok(()),
		}
	}

	fn quiet(&self, tasks: &Self::Observation) -> Result<(), &'static str> {
		tasks.check_settled()
	}
}

#[test]
fn missing_spurious_guard_is_caught_only_by_spurious_polls() {
	let receiver = nth(0);
	// Woken polls alone never expose the missing guard, and a guarded future passes either way.
	for (guarded, max_spurious) in [(false, 0), (true, 0), (true, 2)] {
		let covered = history(SpuriousRecv { guarded, max_spurious })
			.max_depth(6)
			.audit()
			.cover("received", |_, tasks| tasks.output(receiver) == Some(&Some(7)))
			.check()
			.unwrap();
		assert_eq!(covered.stats.refused, 0);
	}

	let err = history(SpuriousRecv {
		guarded: false,
		max_spurious: 1,
	})
	.max_depth(6)
	.audit()
	.check()
	.unwrap_err();
	assert_eq!(err.rule(), Some("Garbage"));
	assert_eq!(
		err.violation().unwrap().trace(),
		&[
			SpuriousStep::Step(TaskStep::Poll(receiver)),
			SpuriousStep::Spurious(receiver)
		]
	);
}

#[test]
fn poll_spurious_polls_any_active_task_once() {
	let wake = Rc::new(Cell::new(false));
	let polls = Rc::new(Cell::new(0u8));
	let mut tasks = Tasks::new();
	let (w, p) = (Rc::clone(&wake), Rc::clone(&polls));
	let id = tasks.spawn(poll_fn(move |cx| {
		p.set(p.get() + 1);
		if w.get() {
			cx.waker().wake_by_ref();
		}
		if p.get() == 4 {
			Poll::Ready(p.get())
		} else {
			Poll::Pending
		}
	}));

	// Polling a ready task consumes its wakeup, as `poll` does.
	assert_eq!(tasks.poll_spurious(id), Ok(Poll::Pending));
	assert_eq!(tasks.state(id), Some(TaskState::Parked));
	assert_eq!(tasks.poll(id), Err(Disabled));
	assert_eq!(polls.get(), 1);

	// A parked task is polled too, and stays parked unless it wakes itself.
	assert_eq!(tasks.poll_spurious(id), Ok(Poll::Pending));
	assert_eq!(tasks.state(id), Some(TaskState::Parked));
	wake.set(true);
	assert_eq!(tasks.poll_spurious(id), Ok(Poll::Pending));
	assert_eq!(tasks.state(id), Some(TaskState::Ready));

	assert_eq!(tasks.poll_spurious(id), Ok(Poll::Ready(&4)));
	assert_eq!(tasks.state(id), Some(TaskState::Done));
	assert_eq!(tasks.poll_spurious(id), Err(Disabled));

	let cancelled = tasks.spawn(std::future::pending());
	assert_eq!(tasks.cancel(cancelled), Ok(()));
	assert_eq!(tasks.poll_spurious(cancelled), Err(Disabled));
	assert_eq!(polls.get(), 4);
}

#[test]
#[should_panic(expected = "task 1 was not spawned in this pool")]
fn poll_spurious_panics_on_unspawned_task_id() {
	let mut tasks = Tasks::new();
	tasks.spawn(async {});
	let _ = tasks.poll_spurious(nth(1));
}
