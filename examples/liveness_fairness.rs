//! Proving that something eventually happens, under the fairness its environment promises.
//!
//! A sender retries over a link that may drop any packet, numbering each try from a counter that
//! never ends. No fairness is needed to prove that nothing bad happens, but whether the packet is
//! ever acknowledged depends on what the link promises, which [`klaw::Fair`] states as TLA+ does:
//!
//! - `Weak`: a class of steps enabled in every state from some point on is taken.
//! - `Strong`: a class enabled again and again is taken, even if it is disabled in between.
//!
//! Run with `cargo run --example liveness_fairness`.

use klaw::{Fair, Fairness, Machine, Property, Step, Trace, Violation};

/// What the environment promises. Only `Promised` is enough.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Link {
	/// `WF_vars(Next) /\ SF_vars(Deliver)`
	Promised,
	/// `WF_vars(Next) /\ WF_vars(Deliver)`: deliveries are only weakly fair.
	WeakDeliver,
	/// `WF_vars(Next)`: deliveries are promised nothing of their own.
	NoDeliver,
	/// `SF_vars(Deliver)`: nothing makes the sender send.
	NoNext,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Sender {
	link: Link,
	/// Numbers the tries, without bound.
	seq: u64,
	in_flight: bool,
	acked: bool,
}

impl Sender {
	fn new(link: Link) -> Self {
		Self {
			link,
			seq: 0,
			in_flight: false,
			acked: false,
		}
	}

	/// What the steps, rules and properties read. Leaving out the sequence number merges infinitely
	/// many states into three.
	fn key(&self) -> (bool, bool) {
		(self.in_flight, self.acked)
	}
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Event {
	Send,
	/// The packet in flight reaches the peer or is lost.
	Transmit {
		lost: bool,
	},
}

impl Machine for Sender {
	type Event = Event;

	fn events(&self, out: &mut Vec<Event>) {
		out.extend([
			Event::Send,
			Event::Transmit { lost: false },
			Event::Transmit { lost: true },
		]);
	}

	fn step(&self, event: &Event, cx: Step<'_, Self>) -> klaw::Transition {
		match event {
			Event::Send if !self.in_flight && !self.acked => {
				let (next, commit) = cx.mutate();
				next.seq += 1;
				next.in_flight = true;
				commit.done()
			}
			Event::Transmit { lost } if self.in_flight => {
				let (next, commit) = cx.mutate();
				next.in_flight = false;
				next.acked = !*lost;
				commit.done()
			}
			_ => cx.refuse(),
		}
	}

	fn quiet(&self) -> Result<(), &'static str> {
		if self.acked { Ok(()) } else { Err("GaveUp") }
	}
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Class {
	/// Any step at all.
	Next,
	/// A transmission that arrives.
	Deliver,
}

impl Fair for Sender {
	type Class = Class;

	/// The classes overlap: a delivery is also a step, so it is promised both. Where it leads tells
	/// it from a loss.
	fn fairness(&self, _: &Event, next: &Self, out: &mut Vec<Fairness<Class>>) {
		if self.link != Link::NoNext {
			out.push(Fairness::Weak(Class::Next));
		}
		if next.acked {
			match self.link {
				Link::Promised | Link::NoNext => out.push(Fairness::Strong(Class::Deliver)),
				Link::WeakDeliver => out.push(Fairness::Weak(Class::Deliver)),
				Link::NoDeliver => {}
			}
		}
	}
}

fn acked() -> Property<'static, Sender, klaw::Liveness> {
	Property::eventually("Acked", |s: &Sender| s.acked)
}

/// The behavior that is never acknowledged under `link`: a way into a cycle, and the cycle.
fn starve(link: Link) -> Violation<Trace<Sender>> {
	let violation = klaw::checker(Sender::new(link))
		.quotient(Sender::key)
		.audit_limit(100)
		.property(acked().clone())
		.live()
		.expect_err("the link promises too little")
		.into_violation()
		.expect("the search is unbounded");
	assert_eq!(violation.rule, "Acked");
	assert!(violation.is_lasso());
	println!("{link:?}: {violation}\n");
	violation
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
	let report = klaw::checker(Sender::new(Link::Promised))
		.quotient(Sender::key)
		// The audit visits the states a key merges, which here never end.
		.audit_limit(100)
		.cover_step("Lost", |_, event, _| *event == Event::Transmit { lost: true })
		.property(acked())
		.property(Property::leads_to("SentIsAcked", |s: &Sender| s.in_flight, |s| s.acked))
		.property(Property::settles("Idles", |s: &Sender| !s.in_flight))
		.property(Property::steps_settle("StopsSending", |s: &Sender, next| {
			s.seq == next.seq
		}))
		// A property that reads no fairness checks over the same graph.
		.property(Property::recoverable("CanBeAcked", |s: &Sender| s.acked))
		.live()?;
	assert_eq!(report.stats.distinct, 3);
	println!("Promised: always acknowledged, though a packet may be lost\n");

	// Each loss disables the delivery until the next send, so weak fairness never owes one, and
	// the link may drop every packet.
	for link in [Link::WeakDeliver, Link::NoDeliver] {
		let violation = starve(link);
		assert_eq!(
			violation.cycle(),
			Some(&[Event::Send, Event::Transmit { lost: true }][..])
		);
	}

	// With no promise that it steps, the sender may stop before its first try: a cycle of no
	// steps, in the state the trace ends in.
	let violation = starve(Link::NoNext);
	assert!(violation.trace().events.is_empty());
	assert_eq!(violation.cycle(), Some(&[][..]));
	Ok(())
}
