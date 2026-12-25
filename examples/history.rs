//! When to check histories rather than states.
//!
//! A graph search, [`klaw::checker`], steps a `Clone + Eq + Hash` state and matches equal states,
//! so shared states are checked once and cycles end. It also checks transition rules and
//! liveness. Choose it whenever the production object can be the state.
//!
//! A history search, [`klaw::history()`], needs none of that. It replays each candidate sequence of
//! events on a fresh production object and checks what that replay observed. Choose it when the
//! object cannot be cloned or compared, such as one holding channels, tasks, or sockets, and a
//! bound on the number of events defines the model. It never merges histories, so it replays
//! every accepted sequence up to the depth. Nothing ends these histories, so `up_to` searches a
//! prefix and a pass covers only that depth; `max_depth` would instead require them all to end.
//!
//! Here the production object is a bounded standard library channel, which is neither `Clone`
//! nor `Eq`. Run with `cargo run --example history`.

use std::sync::mpsc::{TryRecvError, TrySendError, sync_channel};

use klaw::{Disabled, History, ReplayCx};

#[derive(Clone, Debug, PartialEq, Eq)]
enum Op {
	Send(u8),
	Recv,
}

/// What one replay saw: the values sent, and those received, in order.
struct Seen {
	sent: Vec<u8>,
	received: Vec<u8>,
}

/// Every history of sends and receives on a fresh channel holding `capacity` values.
struct Channel {
	capacity: usize,
}

impl History for Channel {
	type Event = Op;
	type Observation = Seen;

	fn events(&self, _: &[Op], _: &Seen, out: &mut Vec<Op>) {
		out.extend([Op::Send(1), Op::Send(2), Op::Recv]);
	}

	fn replay(&self, history: &[Op], _: &mut ReplayCx) -> Result<Seen, Disabled> {
		let (tx, rx) = sync_channel(self.capacity);
		let mut seen = Seen {
			sent: Vec::new(),
			received: Vec::new(),
		};
		for op in history {
			match *op {
				Op::Send(value) => match tx.try_send(value) {
					Ok(()) => seen.sent.push(value),
					Err(TrySendError::Full(_)) => return Err(Disabled),
					Err(TrySendError::Disconnected(_)) => unreachable!("the receiver is alive"),
				},
				Op::Recv => match rx.try_recv() {
					Ok(value) => seen.received.push(value),
					Err(TryRecvError::Empty) => return Err(Disabled),
					Err(TryRecvError::Disconnected) => unreachable!("the sender is alive"),
				},
			}
		}
		Ok(seen)
	}

	/// What was received is a prefix of what was sent: in order, with nothing invented.
	fn invariant(&self, seen: &Seen) -> Result<(), &'static str> {
		if seen.sent.starts_with(&seen.received) {
			Ok(())
		} else {
			Err("Fifo")
		}
	}
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
	let stats = klaw::history(Channel { capacity: 2 }).up_to(6).check()?;
	println!("Fifo holds on all {} histories of up to 6 operations", stats.distinct);

	// A shortest history that received a value and then filled the channel again, against the
	// model's own capacity.
	let refilled = klaw::history(Channel { capacity: 2 })
		.up_to(6)
		.find(|channel, seen, _| {
			!seen.received.is_empty() && seen.sent.len() - seen.received.len() == channel.capacity
		})?
		.expect("six operations refill the channel");
	println!("refilled after {refilled:?}");
	assert_eq!(refilled.len(), 4);
	Ok(())
}
