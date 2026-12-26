//! Writes one page for each kind of trace: a lasso with messages and a graph, a schedule of async
//! tasks, and a passing check's witnesses.
//!
//! Run with `cargo run -p klaw-trace --example report -- DIRECTORY`, then open the pages.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::future::poll_fn;
use std::path::PathBuf;
use std::rc::Rc;
use std::task::{Poll, Waker};

use klaw::{Disabled, Fair, Fairness, History, Machine, Property, ReplayCx, Step, TaskStep, Tasks};
use klaw_trace::{Exporter, Flow, Observed, tasks};

/// A sender retrying one packet over a link that may lose it.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Link {
	in_flight: Option<Packet>,
	acked: bool,
	losses: BTreeMap<&'static str, u8>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct Packet {
	retry: bool,
}

#[derive(Clone, Debug, PartialEq)]
enum Event {
	Send { retry: bool },
	Deliver,
	Lose,
}

impl Machine for Link {
	type Event = Event;

	fn events(&self, out: &mut Vec<Event>) {
		let retry = !self.losses.is_empty();
		out.extend([Event::Send { retry }, Event::Deliver, Event::Lose]);
	}

	fn step(&self, event: Event, cx: &mut Step<'_, Self>) -> Result<(), Disabled> {
		match event {
			Event::Send { retry } if self.in_flight.is_none() && !self.acked => {
				cx.emit(|| "arm timer");
				cx.mutate().in_flight = Some(Packet { retry });
			}
			Event::Deliver if self.in_flight.is_some() => {
				let next = cx.mutate();
				next.in_flight = None;
				next.acked = true;
			}
			Event::Lose if self.in_flight.is_some() => {
				let next = cx.mutate();
				next.in_flight = None;
				// Counts to two, so that losing may go on forever.
				let losses = next.losses.entry("wifi").or_default();
				*losses = (*losses + 1).min(2);
			}
			_ => return Err(Disabled),
		}
		Ok(())
	}

	fn quiet(&self) -> Result<(), &'static str> {
		if self.acked { Ok(()) } else { Err("GaveUp") }
	}
}

impl Fair for Link {
	type Class = ();

	/// Something always happens, but nothing says the link ever delivers.
	fn fairness(&self, _: &Event, _: &Self, out: &mut Vec<Fairness>) {
		out.push(Fairness::Weak(()));
	}
}

fn flow(_: &Link, event: &Event, _: &Link) -> Vec<Flow> {
	match event {
		Event::Send { .. } => vec![Flow::new("sender", "link", "packet")],
		Event::Deliver => vec![
			Flow::new("link", "receiver", "packet"),
			Flow::new("receiver", "sender", "ack"),
		],
		Event::Lose => vec![Flow::new("link", "receiver", "packet").dropped()],
	}
}

/// Two readers of one queue that remembers only the last to wait.
struct Queue;

#[derive(Debug)]
struct Seen {
	tasks: Tasks<'static>,
	/// Whether an item is waiting.
	#[expect(dead_code, reason = "shown in the trace")]
	full: bool,
}

impl History for Queue {
	type Event = TaskStep;
	type Observation = Seen;

	fn events(&self, _: &[TaskStep], seen: &Seen, out: &mut Vec<TaskStep>) {
		seen.tasks.offer(out);
	}

	fn replay(&self, history: &[TaskStep], _: &mut ReplayCx) -> Result<Seen, Disabled> {
		#[derive(Default)]
		struct Inner {
			items: u8,
			waiter: Option<Waker>,
		}
		let inner = Rc::new(RefCell::new(Inner::default()));
		let mut tasks = Tasks::new();
		for _ in 0..2 {
			let inner = inner.clone();
			tasks.spawn(poll_fn(move |cx| {
				let mut inner = inner.borrow_mut();
				if inner.items > 0 {
					inner.items -= 1;
					return Poll::Ready(());
				}
				inner.waiter = Some(cx.waker().clone());
				Poll::Pending
			}));
		}
		let writer = inner.clone();
		tasks.spawn(async move {
			let mut inner = writer.borrow_mut();
			inner.items += 2;
			if let Some(waiter) = inner.waiter.take() {
				waiter.wake();
			}
		});
		tasks.spawn_background(std::future::pending());
		tasks.replay(history)?;
		let full = inner.borrow().items > 0;
		Ok(Seen { tasks, full })
	}

	fn invariant(&self, seen: &Seen) -> Result<(), &'static str> {
		seen.tasks.check_stuck()
	}
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
	let directory = PathBuf::from(std::env::args_os().nth(1).ok_or("usage: report DIRECTORY")?);
	std::fs::create_dir_all(&directory)?;
	let write = |name: &str, json: String| -> Result<(), Box<dyn std::error::Error>> {
		println!("{}", klaw_trace::format_diff(&json, klaw_trace::Format::Ansi)?);
		std::fs::write(
			directory.join(name).with_extension("html"),
			klaw_trace::render_html(&json)?,
		)?;
		std::fs::write(directory.join(name).with_extension("klaw-trace.json"), json)?;
		Ok(())
	};

	let init = Link {
		in_flight: None,
		acked: false,
		losses: BTreeMap::new(),
	};
	let result = klaw::checker(init.clone()).live(&[Property::eventually("Acked", |link: &Link| link.acked)]);
	let exporter = Exporter::new(&result)
		.model_name("lossy link")
		.actors(["sender", "link", "receiver"])
		.with_flow(flow)
		.with_graph(&init, 200);
	write("lasso", exporter.to_json())?;

	let result = klaw::history(Queue).max_depth(8).check();
	let seen = Observed::new(&Queue, &result);
	let exporter = Exporter::new(&seen)
		.model_name("queue")
		.with_tasks(|seen| tasks::snapshot(&seen.tasks));
	write("tasks", exporter.to_json())?;

	let result = klaw::checker(init.clone())
		.cover("acked", |link| link.acked)
		.cover("lost twice", |link| link.losses.get("wifi") == Some(&2))
		.check();
	let exporter = Exporter::new(&result)
		.model_name("lossy link")
		.matching("exact")
		.with_graph(&init, 200)
		.with_flow(flow);
	write("witnesses", exporter.to_json())?;

	let result = klaw::checker(init.clone()).check();
	write("graph", Exporter::new(&result).with_graph(&init, 200).to_json())?;

	let result = klaw::checker(init.clone()).max_states(4).check();
	write("exceeded", Exporter::new(&result).with_graph(&init, 200).to_json())
}
