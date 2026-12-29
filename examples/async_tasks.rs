//! Checking real Rust futures for cancel-safety and lost wakeups with [`klaw::history()`] and
//! [`klaw::tasks::Tasks`].
//!
//! Three tasks contend on a 1-permit async semaphore. When a waiter is woken and then cancelled
//! before its next poll, dropping its `Acquire` future must forward the wakeup to the next parked
//! waiter — otherwise the permit sits free while another task stays parked forever.
//!
//! Then a background driver, which never finishes, hands packets from the network to a reader. A
//! packet may always still arrive, so a parked task is no bug by itself, but one whose waker is
//! gone is.
//!
//! Run with `cargo run --example async_tasks`.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::future::{Future, poll_fn};
use std::pin::Pin;
use std::rc::Rc;
use std::task::{Context, Poll, Waker};

use klaw::{History, HistoryStep, Rules, TaskStep, Tasks, Transition, walk_history};

struct Waiter {
	id: usize,
	waker: Waker,
}

struct SemInner {
	permits: usize,
	next_waiter: usize,
	waiters: VecDeque<Waiter>,
	forwarded_on_cancel: bool,
	forward_on_drop: bool,
}

#[derive(Clone)]
struct Semaphore(Rc<RefCell<SemInner>>);

impl Semaphore {
	fn new(permits: usize, forward_on_drop: bool) -> Self {
		Self(Rc::new(RefCell::new(SemInner {
			permits,
			next_waiter: 0,
			waiters: VecDeque::new(),
			forwarded_on_cancel: false,
			forward_on_drop,
		})))
	}

	fn acquire(&self) -> Acquire {
		Acquire {
			sem: self.clone(),
			waiter_id: None,
			acquired: false,
		}
	}

	fn release(&self) {
		let waker = {
			let mut inner = self.0.borrow_mut();
			inner.permits += 1;
			inner.waiters.pop_front().map(|w| w.waker)
		};
		if let Some(waker) = waker {
			waker.wake();
		}
	}
}

struct Permit(Semaphore);

impl Drop for Permit {
	fn drop(&mut self) {
		self.0.release();
	}
}

struct Acquire {
	sem: Semaphore,
	/// `Some(id)` once this future has parked in `waiters`.
	waiter_id: Option<usize>,
	acquired: bool,
}

impl Future for Acquire {
	type Output = Permit;

	fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Permit> {
		let this = self.get_mut();
		let mut inner = this.sem.0.borrow_mut();
		if inner.permits > 0 {
			inner.permits -= 1;
			if let Some(id) = this.waiter_id.take() {
				inner.waiters.retain(|w| w.id != id);
			}
			this.acquired = true;
			return Poll::Ready(Permit(this.sem.clone()));
		}
		if let Some(id) = this.waiter_id {
			if let Some(slot) = inner.waiters.iter_mut().find(|w| w.id == id) {
				slot.waker.clone_from(cx.waker());
			} else {
				inner.waiters.push_back(Waiter {
					id,
					waker: cx.waker().clone(),
				});
			}
		} else {
			let id = inner.next_waiter;
			inner.next_waiter += 1;
			this.waiter_id = Some(id);
			inner.waiters.push_back(Waiter {
				id,
				waker: cx.waker().clone(),
			});
		}
		Poll::Pending
	}
}

impl Drop for Acquire {
	fn drop(&mut self) {
		if self.acquired {
			return;
		}
		let Some(id) = self.waiter_id.take() else {
			return;
		};
		let next = {
			let mut inner = self.sem.0.borrow_mut();
			let before = inner.waiters.len();
			inner.waiters.retain(|w| w.id != id);
			let was_popped = inner.waiters.len() == before;
			// If we were already popped and woken (and never took the permit), pass the wakeup on.
			let next = if was_popped && inner.forward_on_drop && inner.permits > 0 {
				inner.waiters.pop_front().map(|w| w.waker)
			} else {
				None
			};
			if next.is_some() {
				inner.forwarded_on_cancel = true;
			}
			next
		};
		if let Some(waker) = next {
			waker.wake();
		}
	}
}

async fn yield_once() {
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
}

struct Observed {
	sem: Semaphore,
	tasks: Tasks<'static>,
	permits: usize,
	forwarded_on_cancel: bool,
}

struct Model {
	forward_on_drop: bool,
}

impl History for Model {
	type Event = TaskStep;
	type State = Observed;

	fn init(&self, _: &mut Rules) -> Observed {
		let sem = Semaphore::new(1, self.forward_on_drop);
		let mut tasks = Tasks::new();
		for _ in 0..3 {
			let sem = sem.clone();
			tasks.spawn(async move {
				let _permit = sem.acquire().await;
				yield_once().await;
			});
		}
		Observed {
			sem,
			tasks,
			permits: 1,
			forwarded_on_cancel: false,
		}
	}

	fn events(&self, history: &[TaskStep], obs: &Observed, out: &mut Vec<TaskStep>) {
		// Allow at most one cancellation per history so depth stays small while hitting every
		// cancel point, including cancelling a waiter right after it is woken.
		obs.tasks.offer_with_cancels(history, 1, out);
	}

	fn step(&self, mut state: Observed, event: &TaskStep, cx: HistoryStep<'_, Observed>) -> Transition {
		if state.tasks.apply(*event).is_err() {
			return cx.refuse();
		}
		let (permits, forwarded_on_cancel) = {
			let inner = state.sem.0.borrow();
			(inner.permits, inner.forwarded_on_cancel)
		};
		state.permits = permits;
		state.forwarded_on_cancel = forwarded_on_cancel;
		cx.accept(state)
	}

	fn invariant(&self, obs: &Observed) -> Result<(), &'static str> {
		if obs.permits > 1 {
			return Err("PermitOverflow");
		}
		// No external event can wake a parked task here, so a stuck pool is a lost wakeup.
		obs.tasks.check_stuck()
	}

	fn quiet(&self, obs: &Observed) -> Result<(), &'static str> {
		obs.tasks.check_settled()?;
		if obs.permits != 1 {
			return Err("LeakedPermit");
		}
		Ok(())
	}
}

fn check_semaphore() -> Result<(), Box<dyn std::error::Error>> {
	// Fixed implementation: prove no lost wakeups or permit leaks through every terminal history
	// (including quiet checks on the 7-step forwarding witness and 8-step cancellations).
	let covered = klaw::history(Model { forward_on_drop: true })
		.max_depth(9)
		.audit()
		.cover("all_done", |_, obs| obs.tasks.all_done())
		.cover("forwarded_on_cancel", |_, obs| {
			obs.forwarded_on_cancel && obs.tasks.is_settled()
		})
		.check()?;
	assert_eq!(covered.stats.refused, 0);
	println!(
		"Fixed semaphore passed {} histories (0 refused); forwarded-on-cancel witness: {:?}",
		covered.stats.distinct,
		covered.witness("forwarded_on_cancel").unwrap()
	);

	// Negative control: omitting wakeup forwarding strands the next queued waiter.
	let err = klaw::history(Model { forward_on_drop: false })
		.max_depth(9)
		.audit()
		.check()
		.unwrap_err();
	assert_eq!(err.rule(), Some("LostWakeup"));
	let broken = err.violation().unwrap();
	println!(
		"Buggy semaphore caught {} in {} steps: {:?}",
		broken.rule,
		broken.trace().len(),
		broken.trace()
	);
	assert_eq!(broken.trace().len(), 5);

	// The walk restores the last accepted prefix after reporting the broken invariant. The
	// counterexample itself already identifies the cancellation that strands the waiter.
	let mut walk = walk_history(Model { forward_on_drop: false });
	let walk_error = match walk.run(broken.trace().iter().copied()) {
		Ok(_) => panic!("the walk must report LostWakeup"),
		Err(error) => error,
	};
	assert_eq!(walk_error.rule(), Some("LostWakeup"));
	let Some(&TaskStep::Cancel(cancelled)) = broken.trace().last() else {
		panic!("the lost wakeup must follow a cancellation");
	};
	assert_eq!(cancelled.index(), 1);
	Ok(())
}

/// Counts packets for one task to receive, waking it for each.
struct Mailbox {
	packets: Cell<usize>,
	waker: RefCell<Option<Waker>>,
	/// Whether to register each poll's waker, rather than only the first.
	refresh_waker: bool,
}

impl Mailbox {
	fn new(refresh_waker: bool) -> Rc<Self> {
		Rc::new(Self {
			packets: Cell::new(0),
			waker: RefCell::new(None),
			refresh_waker,
		})
	}

	fn push(&self) {
		self.packets.set(self.packets.get() + 1);
		if let Some(waker) = &*self.waker.borrow() {
			waker.wake_by_ref();
		}
	}

	async fn recv(&self) {
		poll_fn(|cx| {
			if let Some(left) = self.packets.get().checked_sub(1) {
				self.packets.set(left);
				return Poll::Ready(());
			}
			let mut waker = self.waker.borrow_mut();
			if self.refresh_waker || waker.is_none() {
				*waker = Some(cx.waker().clone());
			}
			Poll::Pending
		})
		.await;
	}
}

/// A schedule choice, or something that happens outside every task.
#[derive(Clone, Debug, PartialEq, Eq)]
enum IoEvent {
	Task(TaskStep),
	Packet,
}

fn packets(history: &[IoEvent]) -> usize {
	history.iter().filter(|event| **event == IoEvent::Packet).count()
}

/// A background driver moving [`Reader::PACKETS`] packets from a socket to the task reading them.
struct Reader {
	refresh_waker: bool,
}

impl Reader {
	const PACKETS: usize = 2;
}

struct ReaderState {
	socket: Rc<Mailbox>,
	tasks: Tasks<'static>,
}

impl History for Reader {
	type Event = IoEvent;
	type State = ReaderState;

	fn init(&self, _: &mut Rules) -> ReaderState {
		let socket = Mailbox::new(true);
		let queue = Mailbox::new(self.refresh_waker);
		let mut tasks = Tasks::new();
		tasks.spawn_background({
			let (socket, queue) = (socket.clone(), queue.clone());
			async move {
				loop {
					socket.recv().await;
					queue.push();
				}
			}
		});
		tasks.spawn(async move {
			for _ in 0..Self::PACKETS {
				queue.recv().await;
			}
		});
		ReaderState { socket, tasks }
	}

	fn events(&self, history: &[IoEvent], state: &ReaderState, out: &mut Vec<IoEvent>) {
		state.tasks.offer_into(out, IoEvent::Task);
		if packets(history) < Self::PACKETS {
			out.push(IoEvent::Packet);
		}
	}

	fn step(&self, mut state: ReaderState, event: &IoEvent, cx: HistoryStep<'_, ReaderState>) -> Transition {
		let result = match event {
			IoEvent::Task(step) => state.tasks.apply(*step),
			IoEvent::Packet => {
				state.socket.push();
				Ok(())
			}
		};
		if result.is_err() {
			return cx.refuse();
		}
		cx.accept(state)
	}

	fn invariant(&self, state: &ReaderState) -> Result<(), &'static str> {
		// Not `check_stuck`: every task may be parked until the next packet.
		match state.tasks.orphaned() {
			Some(_) => Err("Orphaned"),
			None => Ok(()),
		}
	}

	/// Once every packet has arrived, the reader is done. The driver may stay parked.
	fn quiet(&self, state: &ReaderState) -> Result<(), &'static str> {
		state.tasks.check_settled()
	}
}

fn check_reader() -> Result<(), Box<dyn std::error::Error>> {
	// Two packets, and at most three polls of each task.
	let report = klaw::history(Reader { refresh_waker: true })
		.max_depth(8)
		.audit()
		.cover_quiet("driver_outlives_reader", |_, state| {
			state.tasks.all_done() && state.tasks.active().count() == 1
		})
		.check()?;
	println!("Reader passed {} histories", report.stats.distinct);

	// Negative control: the second poll leaves the first one's dead waker registered.
	let error = klaw::history(Reader { refresh_waker: false })
		.max_depth(8)
		.audit()
		.check()
		.unwrap_err();
	assert_eq!(error.rule(), Some("Orphaned"));
	let stale = error.violation().unwrap().trace();
	println!("Stale waker orphaned the reader after {stale:?}");
	let mut walk = walk_history(Reader { refresh_waker: false });
	let error = match walk.run(stale.iter().cloned()) {
		Ok(_) => panic!("stale trace unexpectedly passed"),
		Err(error) => error,
	};
	assert_eq!(error.rule(), Some("Orphaned"));
	assert_eq!(
		packets(stale),
		1,
		"another packet may still arrive, yet could wake nobody"
	);
	Ok(())
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
	check_semaphore()?;
	check_reader()
}
