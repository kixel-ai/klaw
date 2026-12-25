use std::sync::mpsc::{Receiver, Sender, channel};

/// A frame of `size` bytes, numbered in the order sent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Frame {
	pub number: usize,
	pub size: usize,
}

/// The window has no room for the frame yet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Full;

/// Queues frames for the network, holding at most a window of bytes at once.
pub struct Outbox {
	window: usize,
	/// Bytes queued.
	in_flight: usize,
	sent: usize,
	tx: Sender<Frame>,
	rx: Receiver<Frame>,
}

impl Outbox {
	pub fn new(window: usize) -> Self {
		let (tx, rx) = channel();
		Self {
			window,
			in_flight: 0,
			sent: 0,
			tx,
			rx,
		}
	}

	/// Queue a frame of `size` bytes, or refuse it and change nothing.
	pub fn send(&mut self, size: usize) -> Result<(), Full> {
		if self.in_flight >= self.window {
			return Err(Full);
		}
		self.in_flight += size;
		let number = self.sent;
		self.sent += 1;
		self.tx.send(Frame { number, size }).expect("the receiver is held here");
		Ok(())
	}

	/// Take the oldest queued frame, freeing its bytes.
	pub fn deliver(&mut self) -> Option<Frame> {
		let frame = self.rx.try_recv().ok()?;
		self.in_flight -= frame.size;
		Some(frame)
	}

	/// Bytes queued now.
	pub fn in_flight(&self) -> usize {
		self.in_flight
	}
}
