//! Two-phase commit whose coordinator may crash, losing all but its write-ahead log.

use klaw::{Disabled, Machine, Property, Step};
use klaw_trace::Flow;

use crate::catalog::{Choice, Knob, Model, Request};
use crate::driver::{Driver, MAX_STATES, stats};

pub(crate) const MODEL: Model = Model {
	id: "two_phase",
	title: "Two-phase commit",
	about: "A coordinator commits a transaction once every participant is prepared, and crashes at the worst moment. It recovers from its write-ahead log, where no decision means abort.",
	bug: "The coordinator announces a commit it has yet to log.",
	fix: "The commit is on disk before anyone hears of it.",
	unit: "states",
	knobs: &[
		Knob {
			id: "participants",
			label: "Participants",
			options: &[Choice::new("2", "2"), Choice::new("3", "3")],
			when: &[],
		},
		Knob {
			id: "crashes",
			label: "Crashes",
			options: &[Choice::new("1", "1"), Choice::new("2", "2")],
			when: &[],
		},
	],
	run,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Coordinator {
	/// Collecting votes.
	Preparing,
	Committing,
	Aborting,
	/// Crashed, with only the log left.
	Down,
}

/// The coordinator's log on disk, which survives a crash.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Log {
	Empty,
	Committed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Participant {
	Working,
	/// Voted yes, so it must wait for the decision.
	Prepared,
	Committed,
	Aborted,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Transaction {
	fixed: bool,
	coordinator: Coordinator,
	log: Log,
	participants: Vec<Participant>,
	crashes_left: u8,
}

impl Transaction {
	fn all(&self, state: Participant) -> bool {
		self.participants.iter().all(|&participant| participant == state)
	}

	fn any(&self, state: Participant) -> bool {
		self.participants.contains(&state)
	}

	fn decided(&self) -> bool {
		!self.any(Participant::Working) && !self.any(Participant::Prepared)
	}
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Event {
	/// A participant votes yes.
	Prepare(usize),
	/// Every vote is yes, so the coordinator decides to commit.
	Decide,
	FlushLog,
	SendCommit(usize),
	/// A vote is late, so the coordinator decides to abort.
	TimeOut,
	SendAbort(usize),
	Crash,
	Recover,
}

use Event::{Crash, Decide, FlushLog, Prepare, Recover, SendAbort, SendCommit, TimeOut};

// site:start
impl Machine for Transaction {
	type Event = Event;

	fn events(&self, out: &mut Vec<Event>) {
		out.extend([Decide, FlushLog, TimeOut, Crash, Recover]);
		for p in 0..self.participants.len() {
			out.extend([Prepare(p), SendCommit(p), SendAbort(p)]);
		}
	}

	fn step(&self, event: Event, cx: &mut Step<'_, Self>) -> Result<(), Disabled> {
		use Coordinator::{Aborting, Committing, Down, Preparing};
		let logged = self.log == Log::Committed;
		match (self.coordinator, event) {
			(_, Prepare(p)) if self.participants[p] == Participant::Working => {
				cx.mutate().participants[p] = Participant::Prepared;
			}
			(Preparing, Decide) if self.all(Participant::Prepared) => {
				cx.mutate().coordinator = Committing;
			}
			(Preparing, TimeOut) => cx.mutate().coordinator = Aborting,
			(Committing, FlushLog) if !logged => {
				cx.emit(|| "fsync(Committed)");
				cx.mutate().log = Log::Committed;
			}
			// site:fix
			(Committing, SendCommit(_)) if self.fixed && !logged => return Err(Disabled),
			(Committing, SendCommit(p)) if self.participants[p] == Participant::Prepared => {
				cx.mutate().participants[p] = Participant::Committed;
			}
			(Aborting, SendAbort(p)) if self.participants[p] != Participant::Aborted => {
				cx.mutate().participants[p] = Participant::Aborted;
			}
			(Preparing | Committing | Aborting, Crash) if self.crashes_left > 0 => {
				let next = cx.mutate();
				next.crashes_left -= 1;
				next.coordinator = Down;
			}
			// All it remembers is what it logged.
			(Down, Recover) => {
				cx.mutate().coordinator = if logged { Committing } else { Aborting };
			}
			_ => return Err(Disabled),
		}
		Ok(())
	}

	fn invariant(&self) -> Result<(), &'static str> {
		if self.any(Participant::Committed) && self.any(Participant::Aborted) {
			return Err("AtomicCommit");
		}
		Ok(())
	}

	fn quiet(&self) -> Result<(), &'static str> {
		if self.decided() { Ok(()) } else { Err("Deadlock") }
	}
}

/// Rules about whole paths, which need no history in the state.
fn properties() -> [Property<'static, Transaction, klaw::Graph>; 2] {
	[
		Property::once(
			"CommitAfterAllPrepared",
			|tx: &Transaction| tx.any(Participant::Committed),
			|tx| tx.all(Participant::Prepared),
		),
		Property::recoverable("AllDecided", Transaction::decided),
	]
}
// site:end

fn flow(before: &Transaction, event: &Event, _: &Transaction) -> Vec<Flow> {
	let (coordinator, log) = ("coordinator", "log");
	let participant = |p: usize| format!("participant {}", p + 1);
	match *event {
		Prepare(p) => vec![Flow::new(participant(p), coordinator, "prepared")],
		Decide => vec![Flow::new(coordinator, coordinator, "decide: commit")],
		TimeOut => vec![Flow::new(coordinator, coordinator, "decide: abort")],
		FlushLog => vec![Flow::new(coordinator, log, "Committed")],
		SendCommit(p) => vec![Flow::new(coordinator, participant(p), "commit")],
		SendAbort(p) => vec![Flow::new(coordinator, participant(p), "abort")],
		Crash => vec![Flow::new(coordinator, coordinator, "crash").dropped()],
		Recover => vec![Flow::new(log, coordinator, format!("{:?}", before.log))],
	}
}

fn run(request: &Request, driver: &Driver<'_>) -> String {
	let participants = request.number("participants");
	let init = Transaction {
		fixed: request.fixed,
		coordinator: Coordinator::Preparing,
		log: Log::Empty,
		participants: vec![Participant::Working; participants.into()],
		crashes_left: request.number("crashes"),
	};
	let mut search = klaw::checker(init.clone())
		.max_states(MAX_STATES)
		.on_progress(driver.watch());
	if request.fixed {
		search = search
			.cover("every participant commits", |tx| tx.all(Participant::Committed))
			.cover("every participant aborts", |tx| tx.all(Participant::Aborted))
			.cover_step("a commit survives a crash", |tx, event, _| {
				*event == Recover && tx.log == Log::Committed && tx.any(Participant::Committed)
			});
	}
	if cfg!(test) {
		search = search.audit();
	}
	let result = search.properties(&properties());
	driver
		.finish(
			stats(&result, |report| report.stats),
			&result,
			"two-phase commit",
			"exact",
		)
		.actors(["log", "coordinator"])
		.actors((1..=participants).map(|p| format!("participant {p}")))
		.with_flow(flow)
		// Only two participants are few enough to draw.
		.with_graph(&init, 64)
		.to_json()
}
