use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::future::{Future, poll_fn};
use std::pin::Pin;
use std::rc::Rc;
use std::task::{Context, Poll, Waker};

/// A connection being dialed, which the network completes.
#[derive(Default)]
pub struct Dial {
	connected: Cell<bool>,
	waker: RefCell<Option<Waker>>,
}

impl Dial {
	/// The network connected, which happens outside every task.
	pub fn connect(&self) {
		self.connected.set(true);
		if let Some(waker) = self.waker.take() {
			waker.wake();
		}
	}

	async fn connected(&self) {
		poll_fn(|cx| {
			if self.connected.take() {
				return Poll::Ready(());
			}
			*self.waker.borrow_mut() = Some(cx.waker().clone());
			Poll::Pending
		})
		.await;
	}
}

#[derive(Default)]
struct Inner {
	/// Connections no request holds.
	idle: usize,
	/// Parked checkouts by ID, oldest first. Waking one removes it.
	waiters: VecDeque<(usize, Waker)>,
	next_id: usize,
}

/// Connections shared by requests, one request to each at a time.
#[derive(Clone, Default)]
pub struct Pool(Rc<RefCell<Inner>>);

impl Pool {
	/// Wait for an idle connection.
	pub fn checkout(&self) -> Checkout {
		Checkout {
			pool: self.clone(),
			id: None,
		}
	}

	fn put(&self) {
		self.0.borrow_mut().idle += 1;
		self.wake_next();
	}

	/// Wake the oldest parked checkout, if a connection is idle for it.
	fn wake_next(&self) {
		let mut inner = self.0.borrow_mut();
		if inner.idle == 0 {
			return;
		}
		let next = inner.waiters.pop_front();
		drop(inner);
		if let Some((_, waker)) = next {
			waker.wake();
		}
	}
}

/// A connection taken from its pool, which gets it back when this drops.
pub struct Connection(Pool);

impl Connection {
	/// Send a request and wait for its response, which takes one more poll.
	async fn round_trip(&self) -> u16 {
		let mut sent = false;
		poll_fn(|cx| {
			if sent {
				return Poll::Ready(200);
			}
			sent = true;
			cx.waker().wake_by_ref();
			Poll::Pending
		})
		.await
	}
}

impl Drop for Connection {
	fn drop(&mut self) {
		self.0.put();
	}
}

/// The future [`Pool::checkout`] returns.
pub struct Checkout {
	pool: Pool,
	/// Set once this parks, until it gets a connection.
	id: Option<usize>,
}

impl Future for Checkout {
	type Output = Connection;

	fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Connection> {
		let pool = self.pool.clone();
		let mut inner = pool.0.borrow_mut();
		if let Some(id) = self.id {
			inner.waiters.retain(|(waiter, _)| *waiter != id);
		}
		if inner.idle > 0 {
			inner.idle -= 1;
			self.id = None;
			return Poll::Ready(Connection(self.pool.clone()));
		}
		let id = inner.next_id;
		inner.next_id += 1;
		inner.waiters.push_back((id, cx.waker().clone()));
		self.id = Some(id);
		Poll::Pending
	}
}

impl Drop for Checkout {
	fn drop(&mut self) {
		let Some(id) = self.id else {
			return;
		};
		self.pool.0.borrow_mut().waiters.retain(|(waiter, _)| *waiter != id);
	}
}

/// Make one request, returning its status.
pub async fn request(pool: Pool) -> u16 {
	pool.checkout().await.round_trip().await
}

/// Give the pool each connection the network dials. Never returns.
pub async fn drive(pool: Pool, dial: Rc<Dial>) {
	loop {
		dial.connected().await;
		pool.put();
	}
}
