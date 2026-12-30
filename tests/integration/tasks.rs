//! Polling real futures by hand and under a history search, through the public API.

use std::cell::{Cell, RefCell};
use std::future::poll_fn;
use std::rc::Rc;
use std::task::{Poll, Waker};

use crate::history_common::{ReplayHistory, ReplayRules, native_history};
use klaw::{Disabled, TaskHandle, TaskId, TaskState, TaskStep, Tasks};

#[test]
fn self_wake_keeps_task_ready() {
	let mut tasks = Tasks::new();
	let mut polls = 0u8;
	let handle = tasks.spawn(poll_fn(move |cx| {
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

	let id = handle.id();
	assert_eq!(tasks.state(id), Some(TaskState::Ready));
	assert_eq!(tasks.poll_handle(handle), Ok(Poll::Pending));
	assert_eq!(tasks.state(id), Some(TaskState::Ready));
	assert_eq!(tasks.poll(id), Ok(Poll::Pending));
	assert_eq!(tasks.state(id), Some(TaskState::Ready));
	assert_eq!(tasks.poll_handle(handle), Ok(Poll::Ready(&3)));
	assert_eq!(tasks.state(id), Some(TaskState::Done));
	assert_eq!(tasks.output(handle), Some(&3));
	assert_eq!(tasks.stale_waker(), None);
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
	assert_eq!(tasks.ready().collect::<Vec<_>>(), [consumer.id(), producer.id()]);
	assert_eq!(tasks.active().collect::<Vec<_>>(), [consumer.id(), producer.id()]);

	// Consumer parks and cannot be re-polled until woken.
	assert_eq!(tasks.poll_handle(consumer), Ok(Poll::Pending));
	assert_eq!(tasks.state(consumer.id()), Some(TaskState::Parked));
	assert_eq!(tasks.poll_handle(consumer), Err(Disabled));
	assert!(!tasks.is_stuck());

	// Producer wakes consumer and finishes.
	assert_eq!(tasks.poll_handle(producer), Ok(Poll::Ready(&"sent")));
	assert_eq!(tasks.state(consumer.id()), Some(TaskState::Ready));
	assert_eq!(tasks.ready().collect::<Vec<_>>(), [consumer.id()]);

	// Consumer completes; waking a stale waker does not resurrect it.
	assert_eq!(tasks.poll_handle(consumer), Ok(Poll::Ready(&"done")));
	assert!(tasks.all_done());
	assert!(tasks.is_settled());
	assert!(!tasks.is_stuck());
}

#[test]
fn wake_after_done_or_cancel_is_ignored() {
	let saved: Rc<RefCell<Option<Waker>>> = Rc::default();
	let mut tasks = Tasks::new();

	let s = Rc::clone(&saved);
	let done = tasks.spawn(poll_fn(move |cx| {
		*s.borrow_mut() = Some(cx.waker().clone());
		Poll::Ready(())
	}));
	let done_id = done.id();
	assert_eq!(tasks.poll(done_id), Ok(Poll::Ready(())));
	saved.borrow_mut().take().unwrap().wake();
	assert_eq!(tasks.state(done_id), Some(TaskState::Done));
	assert!(!tasks.is_ready(done_id));
	assert_eq!(tasks.poll(done_id), Err(Disabled));

	let s = Rc::clone(&saved);
	let cancelled = tasks.spawn(poll_fn::<(), _>(move |cx| {
		*s.borrow_mut() = Some(cx.waker().clone());
		Poll::Pending
	}));
	let cancel_id = cancelled.id();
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
	assert_eq!(tasks.output(cancelled), None);
	assert_eq!(tasks.stale_waker(), None);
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
	let holder = tasks
		.spawn(async move {
			let _guard = guard;
			poll_fn::<(), _>(|_| Poll::Pending).await;
		})
		.id();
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
	assert_eq!(tasks.poll_handle(waiter), Ok(Poll::Pending));
	assert!(tasks.is_stuck());

	assert_eq!(tasks.cancel(holder), Ok(()));
	assert!(dropped.get());
	assert_eq!(tasks.state(waiter.id()), Some(TaskState::Ready));
	assert!(!tasks.is_stuck());
	assert_eq!(tasks.poll_handle(waiter), Ok(Poll::Ready(&())));
	assert!(tasks.is_settled());
	assert!(!tasks.all_done());
}

/// The ID of the task any pool spawns after `index` others.
fn nth(index: usize) -> TaskId {
	let mut tasks = Tasks::new();
	for _ in 0..index {
		tasks.spawn(async {});
	}
	tasks.spawn(async {}).id()
}

#[test]
fn unspawned_task_id_has_no_state() {
	let mut tasks = Tasks::new();
	tasks.spawn(async {});
	let ghost = nth(1);
	assert_eq!(ghost.index(), 1);
	assert_eq!(ghost.to_string(), "task 1");
	assert_eq!(tasks.state(ghost), None);
	assert!(!tasks.is_ready(ghost));
	assert!(!tasks.is_active(ghost));
	assert!(!tasks.is_background(ghost));
	assert!(!tasks.is_orphaned(ghost));
	assert!(!tasks.is_stale_waker(ghost));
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
	let parked = tasks.spawn(std::future::pending::<()>()).id();
	let ready = tasks.spawn(async {}).id();
	let poll = TaskStep::Poll(parked);
	assert_eq!(tasks.apply(poll), Ok(()));

	let offered = |tasks: &Tasks<'_>, max_cancels| {
		let mut out = Vec::new();
		tasks.offer_with_cancels(max_cancels, &mut out);
		out
	};
	let polls = [TaskStep::Poll(ready)];
	let with_cancels = [TaskStep::Poll(ready), TaskStep::Cancel(parked), TaskStep::Cancel(ready)];
	let mut out = Vec::new();
	tasks.offer(&mut out);
	assert_eq!(out, polls);
	assert_eq!(offered(&tasks, 0), polls);
	assert_eq!(offered(&tasks, 1), with_cancels);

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

	let next = tasks.spawn(async {}).id();
	assert_eq!(offered(&tasks, 1), [TaskStep::Poll(next)]);
	assert_eq!(offered(&tasks, 2), [TaskStep::Poll(next), TaskStep::Cancel(next)]);
}

#[test]
fn mapped_offers_count_cancellations_across_roles() {
	#[derive(Clone, Copy, Debug, PartialEq, Eq)]
	enum Mixed {
		Task(TaskStep),
		Connect,
	}

	let mut tasks = Tasks::new();
	let driver = tasks.spawn_background(async {}).id();
	let parked = tasks.spawn(std::future::pending::<()>()).id();
	let ready = tasks.spawn(async {}).id();
	tasks.cancel(driver).unwrap();
	tasks.apply(TaskStep::Poll(parked)).unwrap();
	let mut mapped = vec![Mixed::Connect];
	tasks.offer_cancels_into(2, Mixed::Task, &mut mapped);
	assert_eq!(
		mapped,
		[
			Mixed::Connect,
			Mixed::Task(TaskStep::Poll(ready)),
			Mixed::Task(TaskStep::Cancel(parked)),
			Mixed::Task(TaskStep::Cancel(ready)),
		]
	);

	tasks.apply(TaskStep::Cancel(parked)).unwrap();
	mapped.clear();
	tasks.offer_cancels_into(2, Mixed::Task, &mut mapped);
	assert_eq!(mapped, [Mixed::Task(TaskStep::Poll(ready))]);
}

#[test]
fn heterogeneous_handles_keep_outputs_typed_across_roles() {
	struct Plain(u8);
	fn assert_handle_traits<T: Clone + Copy + std::fmt::Debug + PartialEq + Eq + std::hash::Hash>() {}
	assert_handle_traits::<TaskHandle<Plain>>();

	let input = 40u8;
	let borrowed_input = String::from("borrowed");
	let mut tasks = Tasks::new();
	let plain = tasks.spawn(async { Plain(input + 2) });
	let borrowed = tasks.spawn(async { borrowed_input.len() });
	let text = tasks.spawn(async { "done" });
	let background = tasks.spawn_background(async { 9u16 });

	assert_eq!(tasks.poll_handle(plain).unwrap().map(|value| value.0), Poll::Ready(42));
	assert_eq!(tasks.poll_handle(borrowed), Ok(Poll::Ready(&8usize)));
	assert_eq!(tasks.poll_handle(text), Ok(Poll::Ready(&"done")));
	assert_eq!(tasks.poll_handle(background), Ok(Poll::Ready(&9u16)));
	assert_eq!(tasks.output(plain).map(|value| value.0), Some(42));
	assert_eq!(tasks.output(text), Some(&"done"));
	assert_eq!(tasks.output(background), Some(&9u16));
	assert!(tasks.all_done());
}

#[test]
#[should_panic(expected = "task 0 output type mismatch")]
fn output_panics_when_a_handle_type_does_not_match_the_replay() {
	let mut original = Tasks::new();
	let handle = original.spawn(async { 7u8 });
	let mut replay = Tasks::new();
	replay.spawn(async { "wrong type" });
	let _ = replay.output(handle);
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
				tasks.spawn(std::future::pending::<()>());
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
				tasks.spawn_background(std::future::pending::<()>());
				tasks.spawn(async {});
			}
		}
		tasks
	}
}

impl ReplayHistory for Orphan {
	type Event = TaskStep;
	type Observation = Tasks<'static>;

	fn events(&self, _: &[TaskStep], tasks: &Tasks<'static>, out: &mut Vec<TaskStep>) {
		// Cancelling the waking peer would strand task 0 for real, so that model offers only polls.
		let max_cancels = usize::from(!matches!(self, Self::WokenByPeer));
		tasks.offer_with_cancels(max_cancels, out);
	}

	fn replay(&self, history: &[TaskStep], _: &mut ReplayRules) -> Result<Tasks<'static>, Disabled> {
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
					.replay(&steps[..len], &mut ReplayRules::default())
					.unwrap()
					.orphaned(),
				None
			);
		}
		let tasks = model.replay(&steps, &mut ReplayRules::default()).unwrap();
		assert_eq!(tasks.orphaned(), Some(first));
		assert!(tasks.is_stuck());
		assert!(tasks.ready().next().is_some(), "another task is still ready");

		// The checker reports the same shortest trace while `Cancel` is on offer.
		let err = native_history(model).max_depth(5).audit().check().unwrap_err();
		assert_eq!(err.rule(), Some("LostWakeup"));
		assert_eq!(err.violation().unwrap().trace(), &steps);
	}
}

#[test]
fn surviving_or_background_wakers_are_not_orphaned() {
	for model in [Orphan::WokenByPeer, Orphan::Background] {
		let covered = native_history(model)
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

	impl ReplayHistory for LockModel {
		type Event = TaskStep;
		type Observation = Tasks<'static>;

		fn events(&self, _: &[TaskStep], tasks: &Tasks<'static>, out: &mut Vec<TaskStep>) {
			tasks.offer_with_cancels(usize::MAX, out);
		}

		fn replay(&self, history: &[TaskStep], _: &mut ReplayRules) -> Result<Tasks<'static>, Disabled> {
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
	let covered = native_history(LockModel { wake_on_drop: true })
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
	let err = native_history(LockModel { wake_on_drop: false })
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
	let driver = tasks
		.spawn_background(poll_fn(move |cx| {
			// Deliver a response to the request when woken by I/O, then park again forever.
			if let Some(waker) = rw.borrow_mut().take() {
				resp.set(true);
				waker.wake();
			}
			*w.borrow_mut() = Some(cx.waker().clone());
			Poll::<()>::Pending
		}))
		.id();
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
	assert_eq!(tasks.poll_handle(request), Ok(Poll::Pending));
	assert!(tasks.is_stuck());

	// Ready driver + parked request: not stuck.
	driver_waker.borrow_mut().take().unwrap().wake();
	assert_eq!(tasks.ready().collect::<Vec<_>>(), [driver]);
	assert!(!tasks.is_stuck());

	// Driver wakes the request, then parks; the request finishes.
	assert_eq!(tasks.poll(driver), Ok(Poll::Pending));
	assert_eq!(tasks.poll_handle(request), Ok(Poll::Ready(&())));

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
			}
			.id();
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

impl ReplayHistory for StaleWaker {
	type Event = TaskStep;
	type Observation = Tasks<'static>;

	fn events(&self, _: &[TaskStep], tasks: &Tasks<'static>, out: &mut Vec<TaskStep>) {
		tasks.offer(out);
	}

	fn replay(&self, history: &[TaskStep], _: &mut ReplayRules) -> Result<Tasks<'static>, Disabled> {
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
	let tasks = fixed.replay(&steps, &mut ReplayRules::default()).unwrap();
	assert_eq!(tasks.state(consumer), Some(TaskState::Parked));
	assert_eq!(tasks.orphaned(), None);
	let covered = native_history(fixed)
		.max_depth(6)
		.audit()
		.cover("all_done", |_, tasks| tasks.all_done())
		.check()
		.unwrap();
	assert_eq!(covered.stats.refused, 0);

	let buggy = StaleWaker { update: false };
	let err = native_history(StaleWaker { update: false })
		.max_depth(6)
		.audit()
		.check()
		.unwrap_err();
	assert_eq!(err.rule(), Some("LostWakeup"));
	assert_eq!(err.violation().unwrap().trace(), &steps);
	let mut tasks = buggy.replay(&steps, &mut ReplayRules::default()).unwrap();
	assert_eq!(tasks.orphaned(), Some(consumer));
	assert!(tasks.is_ready(producer), "caught before the pool runs dry");

	// The producer's last send fires only the stale waker, which no longer reaches the consumer.
	assert_eq!(tasks.stale_waker(), None);
	assert_eq!(tasks.poll(producer), Ok(Poll::Ready(())));
	assert_eq!(tasks.stale_waker(), Some(consumer));
	assert_eq!(tasks.state(consumer), Some(TaskState::Parked));
}

#[test]
fn legal_waker_list_flags_old_wake_without_sticking() {
	let wakers: Rc<RefCell<Vec<Waker>>> = Rc::default();
	let ready = Rc::new(Cell::new(false));
	let mut tasks = Tasks::new();
	let w = Rc::clone(&wakers);
	let r = Rc::clone(&ready);
	let waiter = tasks.spawn(poll_fn(move |cx| {
		w.borrow_mut().push(cx.waker().clone());
		if r.get() { Poll::Ready(()) } else { Poll::Pending }
	}));
	let w = Rc::clone(&wakers);
	let r = Rc::clone(&ready);
	let trigger = tasks.spawn(async move {
		r.set(true);
		let wakers = std::mem::take(&mut *w.borrow_mut());
		for waker in wakers {
			waker.wake();
		}
	});

	assert_eq!(tasks.poll(waiter.id()), Ok(Poll::Pending));
	assert_eq!(tasks.poll_spurious(waiter.id()), Ok(Poll::Pending));
	assert_eq!(tasks.stale_waker(), None);
	assert_eq!(tasks.poll(trigger.id()), Ok(Poll::Ready(())));
	assert_eq!(tasks.stale_waker(), Some(waiter.id()));
	assert!(tasks.is_stale_waker(waiter.id()));
	assert!(!tasks.is_stale_waker(trigger.id()));
	assert!(tasks.check_stuck().is_ok(), "the latest waker made the waiter ready");
	assert_eq!(tasks.poll_handle(waiter), Ok(Poll::Ready(&())));
	assert_eq!(tasks.stale_waker(), Some(waiter.id()));
}

struct StaleWakeInvariant;

impl ReplayHistory for StaleWakeInvariant {
	type Event = TaskStep;
	type Observation = Tasks<'static>;

	fn events(&self, _: &[TaskStep], tasks: &Tasks<'static>, out: &mut Vec<TaskStep>) {
		tasks.offer(out);
	}

	fn replay(&self, history: &[TaskStep], _: &mut ReplayRules) -> Result<Tasks<'static>, Disabled> {
		let wakers: Rc<RefCell<Vec<Waker>>> = Rc::default();
		let round = Rc::new(Cell::new(0u8));
		let mut tasks = Tasks::new();
		let w = Rc::clone(&wakers);
		let n = Rc::clone(&round);
		tasks.spawn(poll_fn(move |cx| {
			if n.get() == 2 {
				Poll::Ready(())
			} else {
				w.borrow_mut().push(cx.waker().clone());
				Poll::Pending
			}
		}));
		let w = Rc::clone(&wakers);
		let n = Rc::clone(&round);
		tasks.spawn(poll_fn(move |cx| {
			n.set(n.get() + 1);
			for waker in w.borrow().iter() {
				waker.wake_by_ref();
			}
			if n.get() < 2 {
				cx.waker().wake_by_ref();
				Poll::Pending
			} else {
				Poll::Ready(())
			}
		}));
		tasks.spawn(async {});
		tasks.replay(history)?;
		Ok(tasks)
	}

	fn invariant(&self, tasks: &Tasks<'static>) -> Result<(), &'static str> {
		tasks.check_stuck()?;
		if tasks.stale_waker().is_some() {
			Err("StaleWake")
		} else {
			Ok(())
		}
	}

	fn quiet(&self, tasks: &Tasks<'static>) -> Result<(), &'static str> {
		tasks.check_settled()
	}
}

#[test]
fn stale_waker_is_an_opt_in_history_rule() {
	let waiter = nth(0);
	let producer = nth(1);
	let trace = [waiter, producer, waiter, producer].map(TaskStep::Poll);
	for len in 0..trace.len() {
		let tasks = StaleWakeInvariant
			.replay(&trace[..len], &mut ReplayRules::default())
			.unwrap();
		assert_eq!(tasks.stale_waker(), None);
	}
	let tasks = StaleWakeInvariant.replay(&trace, &mut ReplayRules::default()).unwrap();
	assert!(tasks.is_ready(nth(2)), "the bystander remains ready");
	assert_eq!(tasks.stale_waker(), Some(waiter));
	assert_eq!(tasks.check_stuck(), Ok(()));
	let err = native_history(StaleWakeInvariant)
		.max_depth(6)
		.audit()
		.check()
		.unwrap_err();
	assert_eq!(err.rule(), Some("StaleWake"));
	assert_eq!(err.violation().unwrap().trace(), &trace);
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

impl ReplayHistory for SpuriousRecv {
	type Event = SpuriousStep;
	type Observation = (Tasks<'static>, TaskHandle<Option<u8>>);

	fn events(&self, history: &[SpuriousStep], (tasks, _): &Self::Observation, out: &mut Vec<SpuriousStep>) {
		tasks.offer_into(SpuriousStep::Step, out);
		let spurious = history
			.iter()
			.filter(|step| matches!(step, SpuriousStep::Spurious(_)))
			.count();
		if spurious < self.max_spurious {
			out.extend(tasks.active().map(SpuriousStep::Spurious));
		}
	}

	fn replay(&self, history: &[SpuriousStep], _: &mut ReplayRules) -> Result<Self::Observation, Disabled> {
		let guarded = self.guarded;
		let slot: Rc<RefCell<Option<Waker>>> = Rc::default();
		let value = Rc::new(Cell::new(None));
		let mut tasks = Tasks::new();
		let (s, v) = (Rc::clone(&slot), Rc::clone(&value));
		let mut parked = false;
		let receiver = tasks.spawn(poll_fn(move |cx| {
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
		});
		for &step in history {
			match step {
				SpuriousStep::Step(step) => tasks.apply(step)?,
				SpuriousStep::Spurious(id) => tasks.poll_spurious(id).map(|_| ())?,
			}
		}
		Ok((tasks, receiver))
	}

	fn invariant(&self, (tasks, receiver): &Self::Observation) -> Result<(), &'static str> {
		tasks.check_stuck()?;
		match tasks.output(*receiver) {
			Some(None) => Err("Garbage"),
			_ => Ok(()),
		}
	}

	fn quiet(&self, (tasks, _): &Self::Observation) -> Result<(), &'static str> {
		tasks.check_settled()
	}
}

#[test]
fn missing_spurious_guard_is_caught_only_by_spurious_polls() {
	let receiver = nth(0);
	// Woken polls alone never expose the missing guard, and a guarded future passes either way.
	for (guarded, max_spurious) in [(false, 0), (true, 0), (true, 2)] {
		let covered = native_history(SpuriousRecv { guarded, max_spurious })
			.max_depth(6)
			.audit()
			.cover("received", |_, state| {
				let (tasks, handle) = &**state;
				tasks.output(*handle) == Some(&Some(7))
			})
			.check()
			.unwrap();
		assert_eq!(covered.stats.refused, 0);
	}

	let err = native_history(SpuriousRecv {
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
	let handle = tasks.spawn(poll_fn(move |cx| {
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
	let id = handle.id();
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

	assert_eq!(tasks.poll_spurious(id), Ok(Poll::Ready(())));
	assert_eq!(tasks.output(handle), Some(&4));
	assert_eq!(tasks.state(id), Some(TaskState::Done));
	assert_eq!(tasks.poll_spurious(id), Err(Disabled));

	let cancelled = tasks.spawn(std::future::pending::<()>()).id();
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
