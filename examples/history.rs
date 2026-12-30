//! When to check histories rather than states.
//!
//! A graph search, [`klaw::checker`], steps a `Clone + Eq + Hash + Debug` state and matches equal states,
//! so shared states are checked once and cycles end. It also checks transition rules and
//! liveness. Choose it whenever the production object can be the state.
//!
//! A history search, [`klaw::history()`], needs none of that. It advances each candidate sequence of
//! events through a live production object and checks the resulting state. Choose it when the
//! object cannot be cloned or compared, such as one holding channels, tasks, or sockets, and a
//! bound on the number of events defines the model. A hashable abstract snapshot can merge
//! histories with [`Histories::key`](klaw::Histories::key), while the default search replays every
//! accepted sequence up to the depth, which means one of two things:
//!
//! - `up_to(d)` searches a prefix of a model that goes on, so a pass covers only that depth.
//! - `max_depth(d)` requires every history to end by then, so a pass covers the whole model, and
//!   checked its quiet rule wherever a history ended.
//!
//! Here the production object is a bounded standard library channel, which is neither `Clone`
//! nor `Eq`. Run with `cargo run --example history`.

use std::sync::mpsc::{Receiver, SyncSender, TryRecvError, TrySendError, sync_channel};

use klaw::{Bound, Error, History, HistoryStep, Rules, Transition, walk_history};

#[derive(Clone, Debug, PartialEq, Eq)]
enum Op {
	Send(u8),
	Recv,
}

/// What one history saw, together with the live channel it owns.
struct Seen {
	tx: SyncSender<u8>,
	rx: Receiver<u8>,
	sent: Vec<u8>,
	received: Vec<u8>,
}

/// Every history of sends and receives on a fresh channel.
struct Channel {
	/// How many values the channel is built to hold.
	buffer: usize,
	/// How many it may hold.
	capacity: usize,
	/// How many values are sent before the histories end, or `None` where they go on.
	sends: Option<usize>,
}

impl History for Channel {
	type Event = Op;
	type State = Seen;

	fn init(&self, _: &mut Rules) -> Seen {
		let (tx, rx) = sync_channel(self.buffer);
		Seen {
			tx,
			rx,
			sent: Vec::new(),
			received: Vec::new(),
		}
	}

	fn events(&self, _: &[Op], seen: &Seen, out: &mut Vec<Op>) {
		if self.sends.is_none_or(|sends| seen.sent.len() < sends) {
			out.extend([Op::Send(1), Op::Send(2)]);
		}
		out.push(Op::Recv);
	}

	fn step(&self, mut state: Seen, event: &Op, cx: HistoryStep<'_, Seen>) -> Transition {
		match *event {
			Op::Send(value) => match state.tx.try_send(value) {
				Ok(()) => state.sent.push(value),
				Err(TrySendError::Full(_)) => return cx.refuse(),
				Err(TrySendError::Disconnected(_)) => unreachable!("the receiver is alive"),
			},
			Op::Recv => match state.rx.try_recv() {
				Ok(value) => state.received.push(value),
				Err(TryRecvError::Empty) => return cx.refuse(),
				Err(TryRecvError::Disconnected) => unreachable!("the sender is alive"),
			},
		}
		let (state, mut commit) = cx.commit(state);
		commit.require(state.sent.len() - state.received.len() <= self.capacity, "Overfull");
		commit.done()
	}

	/// What was received is a prefix of what was sent: in order, with nothing invented.
	fn invariant(&self, seen: &Seen) -> Result<(), &'static str> {
		if seen.sent.starts_with(&seen.received) {
			Ok(())
		} else {
			Err("Fifo")
		}
	}

	/// Where nothing more can happen, nothing sent was lost.
	fn quiet(&self, seen: &Seen) -> Result<(), &'static str> {
		if seen.received == seen.sent {
			Ok(())
		} else {
			Err("Lost")
		}
	}
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
	let endless = || Channel {
		buffer: 2,
		capacity: 2,
		sends: None,
	};
	let stats = klaw::history(endless()).up_to(6).check()?.stats;
	assert_eq!(stats.quiet, 0, "every history was cut off, so none ended");
	println!("Fifo holds on all {} histories of up to 6 operations", stats.distinct);

	// `max_depth` instead rejects a model that goes on past it.
	let Err(Error::Exceeded(exceeded)) = klaw::history(endless()).max_depth(6).check() else {
		panic!("sends and receives go on forever");
	};
	assert_eq!(exceeded.bound, Bound::Depth(6));

	// Three sends and their receives take six events, so this covers the whole model, and
	// `cover_quiet` requires a history that ended rather than one cut off.
	let three = Channel {
		sends: Some(3),
		..endless()
	};
	let report = klaw::history(three)
		.max_depth(6)
		.audit()
		.cover_quiet("drained", |channel, seen| Some(seen.received.len()) == channel.sends)
		.check()?;
	println!(
		"nothing is lost in any of the {} histories that end, such as {:?}",
		report.stats.quiet,
		report.witness("drained").expect("`check` covers it")
	);

	// A shortest history that received a value and then filled the channel again, against the
	// model's own capacity.
	let refilled = klaw::history(endless())
		.up_to(6)
		.find(|channel, seen| !seen.received.is_empty() && seen.sent.len() - seen.received.len() == channel.capacity)?
		.expect("six operations refill the channel");
	println!("refilled after {refilled:?}");
	assert_eq!(refilled.len(), 4);

	// A buffer one too large breaks the rule `step` requires, and so does walking the trace.
	let oversized = || Channel { buffer: 3, ..endless() };
	let error = klaw::history(oversized()).up_to(6).check().unwrap_err();
	assert_eq!(error.rule(), Some("Overfull"));
	let history = error.into_violation().expect("the depth is a prefix").trace().clone();
	let mut walk = walk_history(oversized());
	let walked = match walk.run(history.clone()) {
		Ok(_) => panic!("the trace breaks Overfull"),
		Err(error) => error,
	};
	assert_eq!(walked.rule(), Some("Overfull"));
	println!("an oversized buffer is overfull after {history:?}");
	Ok(())
}
