//! Stream credit as MoQ spends it. A small model shows how a late `STOP_SENDING` can mint credit,
//! and two presets run the model of moq's own send queue that the benchmarks time.

use klaw::{Checker, Disabled, Fair, Fairness, Machine, Property, Step};
use klaw_trace::Flow;

#[expect(
	clippy::enum_variant_names,
	dead_code,
	unreachable_pub,
	reason = "the benchmark's model, of which only two configs run here"
)]
#[path = "../../../../bench/compare/models/send_credit.rs"]
mod send_credit;

use send_credit::Mutant;
use send_credit::world::{Action, Group as Held, configs, quiets};

use crate::catalog::{Choice, Knob, Model, Request, Shown};
use crate::driver::{Driver, MAX_STATES, stats};

pub(crate) const MODEL: Model = Model {
	id: "moq",
	title: "MoQ stream credit",
	about: "A publisher sends each group on its own QUIC stream, and may open only as many as the subscriber grants. Either side may end a stream early, and their frames can cross.",
	bug: "A STOP_SENDING that arrives after the stream ended returns its credit again.",
	fix: "Only the frame that ends a stream returns its credit.",
	unit: "states",
	knobs: &[
		Knob {
			id: "scale",
			label: "Scale",
			options: &[
				Choice::new("small", "Small · 208 states"),
				Choice::new("live", "SendCreditLive · 41,622").shows(Shown {
					code: "make_room",
					bug: "In moq's own send queue, a group waiting for credit never resets the stream it outranks, so it may wait forever.",
					fix: "In moq's own send queue, a group waiting for credit resets the lowest-ranked stream it outranks.",
				}),
				Choice::new("streams", "SendCreditStreams · 296,373")
					.budget_ms(60_000)
					.shows(Shown {
						code: "leave",
						bug: "In moq's own send queue, the first in line leaves without waking the next, which may then sleep forever.",
						fix: "In moq's own send queue, the first in line wakes the next as it leaves.",
					}),
			],
			when: &[],
		},
		Knob {
			id: "check",
			label: "Check",
			options: &[Choice::new("safety", "Safety"), Choice::new("liveness", "Liveness")],
			when: &[("scale", "small")],
		},
		Knob {
			id: "fairness",
			label: "Delivery fairness",
			options: &[Choice::new("weak", "Weak (WF)"), Choice::new("strong", "Strong (SF)")],
			when: &[("scale", "small"), ("check", "liveness")],
		},
		Knob {
			id: "matching",
			label: "Matching",
			options: &[
				Choice::new("exact", "Exact"),
				Choice::new("fingerprint", "128-bit fingerprint"),
			],
			when: &[],
		},
	],
	run,
};

/// Streams the subscriber lets the publisher have open at once.
const MAX_STREAMS: u8 = 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct Rules {
	fixed: bool,
	/// Whether delivery is strongly fair, rather than weakly.
	strong: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Phase {
	/// Waiting for a stream.
	Waiting,
	Streaming,
	Delivered,
}

/// A `STOP_SENDING` on its way to the publisher.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Stop {
	/// For the stream that is open.
	InTime,
	/// For a stream that has ended since.
	Late,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct Group {
	phase: Phase,
	stop: Option<Stop>,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Session {
	rules: Rules,
	credit: u8,
	groups: [Group; 3],
}

impl Session {
	fn new(rules: Rules) -> Self {
		let group = Group {
			phase: Phase::Waiting,
			stop: None,
		};
		Self {
			rules,
			credit: MAX_STREAMS,
			groups: [group; 3],
		}
	}

	fn delivered(&self) -> bool {
		self.groups.iter().all(|group| group.phase == Phase::Delivered)
	}
}

/// Something that happens to a group, by its index.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Event {
	OpenStream(usize),
	Deliver(usize),
	ResetStream(usize),
	SendStop(usize),
	ReceiveStop(usize),
}

use Event::{Deliver, OpenStream, ReceiveStop, ResetStream, SendStop};
use Phase::{Delivered, Streaming, Waiting};
use Stop::{InTime, Late};

// site:start
impl Machine for Session {
	type Event = Event;

	fn events(&self, out: &mut Vec<Event>) {
		for g in 0..self.groups.len() {
			out.extend([OpenStream(g), Deliver(g), ResetStream(g)]);
			out.extend([SendStop(g), ReceiveStop(g)]);
		}
	}

	fn step(&self, event: Event, cx: &mut Step<'_, Self>) -> Result<(), Disabled> {
		let (OpenStream(g) | Deliver(g) | ResetStream(g) | SendStop(g) | ReceiveStop(g)) = event;
		let Group { phase, stop } = self.groups[g];
		match event {
			OpenStream(_) if phase == Waiting && self.credit > 0 => {
				let next = cx.mutate();
				next.credit -= 1;
				next.groups[g].phase = Streaming;
			}
			// Either ends the stream, so a STOP_SENDING on its way is late.
			Deliver(_) | ResetStream(_) if phase == Streaming => {
				let next = cx.mutate();
				next.credit += 1;
				next.groups[g] = Group {
					phase: if event == Deliver(g) { Delivered } else { Waiting },
					stop: stop.map(|_| Late),
				};
			}
			SendStop(_) if phase == Streaming && stop.is_none() => {
				cx.mutate().groups[g].stop = Some(InTime);
			}
			ReceiveStop(_) if stop.is_some() => {
				let next = cx.mutate();
				next.groups[g].stop = None;
				if stop == Some(InTime) {
					next.groups[g].phase = Waiting;
				}
				// site:fix
				if stop == Some(InTime) || !self.rules.fixed {
					next.credit += 1;
				}
			}
			_ => return Err(Disabled),
		}
		Ok(())
	}

	fn invariant(&self) -> Result<(), &'static str> {
		let open = self.groups.iter().filter(|group| group.phase == Streaming);
		if open.count() > MAX_STREAMS as usize {
			Err("WithinCredit")
		} else {
			Ok(())
		}
	}

	fn quiet(&self) -> Result<(), &'static str> {
		if self.delivered() { Ok(()) } else { Err("Deadlock") }
	}
}

impl Fair for Session {
	type Class = Option<usize>;

	fn fairness(&self, event: &Event, _: &Self, out: &mut Vec<Fairness<Option<usize>>>) {
		// Something always happens,
		out.push(Fairness::Weak(None));
		// and a group that may be delivered is, in the end.
		if let Deliver(g) = *event {
			out.push(match self.rules.strong {
				true => Fairness::Strong(Some(g)),
				false => Fairness::Weak(Some(g)),
			});
		}
	}
}

fn all_delivered() -> Property<'static, Session> {
	Property::eventually("AllDelivered", Session::delivered)
}
// site:end

fn flow(before: &Session, event: &Event, _: &Session) -> Vec<Flow> {
	let (publisher, quic, subscriber) = ("publisher", "QUIC", "subscriber");
	match *event {
		OpenStream(g) => vec![Flow::new(publisher, quic, format!("open g{g}"))],
		Deliver(g) => vec![
			Flow::new(quic, subscriber, format!("FIN g{g}")),
			Flow::new(subscriber, publisher, "MAX_STREAMS +1"),
		],
		ResetStream(g) => vec![
			Flow::new(publisher, subscriber, format!("RESET_STREAM g{g}")),
			Flow::new(subscriber, publisher, "MAX_STREAMS +1"),
		],
		SendStop(g) => vec![Flow::new(subscriber, quic, format!("STOP_SENDING g{g}"))],
		ReceiveStop(g) => {
			let late = before.groups[g].stop == Some(Late);
			let what = if late { "late STOP" } else { "STOP_SENDING" };
			vec![Flow::new(quic, publisher, format!("{what} g{g}"))]
		}
	}
}

fn run(request: &Request, driver: &Driver<'_>) -> String {
	let live = request.get("check") == "liveness";
	let matching = request.get("matching");
	if request.get("scale") != "small" {
		return scaled(request, driver, matching);
	}
	let init = Session::new(Rules {
		fixed: request.fixed,
		strong: request.get("fairness") == "strong",
	});
	let mut search = matched(klaw::checker(init), matching)
		.max_states(MAX_STATES)
		.on_progress(driver.watch());
	if request.fixed {
		search = search
			.cover_quiet("every group arrives", Session::delivered)
			.cover_step(
				"a late STOP_SENDING",
				|session, event, _| matches!(*event, ReceiveStop(g) if session.groups[g].stop == Some(Late)),
			);
	}
	// With the bug, credit grows without end past the first broken rule, where an audit goes on.
	if cfg!(test) && request.fixed {
		search = search.audit();
	}
	let result = if live {
		search.live(&[all_delivered()])
	} else {
		search.check()
	};
	driver
		.finish(
			stats(&result, |report| report.stats),
			&result,
			"MoQ stream credit",
			matching,
		)
		.actors(["publisher", "QUIC", "subscriber"])
		.with_flow(flow)
		.to_json()
}

fn matched<'a, M: Machine>(checker: Checker<'a, M>, matching: &str) -> Checker<'a, M> {
	if matching == "exact" {
		checker
	} else {
		checker.fingerprint()
	}
}

/// The model of moq's send queue that `bench/compare` times, each scale with a regression of
/// its own for a bug. It always checks liveness along with the rules, which takes hardly longer, and
/// each other way to search would add to what the page downloads.
fn scaled(request: &Request, driver: &Driver<'_>, matching: &str) -> String {
	let mutant = |mutant| (!request.fixed).then_some(mutant);
	let (name, init) = match request.get("scale") {
		"live" => ("SendCreditLive", configs::live(mutant(Mutant::NoPreemption))),
		_ => ("SendCreditStreams", configs::streams(mutant(Mutant::NoLeaveWake))),
	};
	let mut search = matched(klaw::checker(init), matching)
		.max_states(MAX_STATES)
		.on_progress(driver.watch());
	if request.fixed {
		search = search
			.cover("an open waits in line", |world| {
				world.session.subs.iter().any(|sub| sub.place.is_some())
			})
			.cover("a stream is reset to make room", |world| {
				world.groups.iter().any(|groups| groups.contains(&Held::Reset))
			})
			.cover("a group gives way", |world| {
				world.groups.iter().any(|groups| groups.contains(&Held::Given))
			});
	}
	let result = search.live(&[quiets()]);
	driver
		.finish(stats(&result, |report| report.stats), &result, name, matching)
		.actors(["subscription 1", "subscription 2", "peer"])
		.with_flow(|_, action, _| {
			let subscription = |sub: usize| format!("subscription {}", sub + 1);
			vec![match *action {
				Action::Poll { sub, pick } => {
					let label = pick.map_or("poll".into(), |group| format!("poll, group {group} cached"));
					Flow::new(subscription(sub), subscription(sub), label)
				}
				Action::Finish { sub, group } => Flow::new(subscription(sub), "peer", format!("FIN: group {group}")),
				Action::Free { sub, group } => Flow::new("peer", subscription(sub), format!("credit: group {group}")),
			}]
		})
		.to_json()
}
