use std::rc::Rc;

use klaw::{Disabled, History, ReplayCx, TaskId, TaskState, TaskStep, Tasks};

use crate::pool::{Dial, Pool, drive, request};

pub struct Model;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
	Task(TaskStep),
	Connect,
}

pub struct Seen {
	tasks: Tasks<'static>,
	requests: [TaskId; 2],
	connected: bool,
}

impl Seen {
	fn count(&self, state: TaskState) -> usize {
		self.requests
			.iter()
			.filter(|id| self.tasks.state(**id) == Some(state))
			.count()
	}
}

impl History for Model {
	type Event = Event;
	type Observation = Seen;

	fn events(&self, _: &[Event], seen: &Seen, out: &mut Vec<Event>) {
		out.extend(seen.tasks.ready().map(|id| Event::Task(TaskStep::Poll(id))));
		if seen.count(TaskState::Cancelled) == 0 {
			let active = seen.requests.into_iter().filter(|id| seen.tasks.is_active(*id));
			out.extend(active.map(|id| Event::Task(TaskStep::Cancel(id))));
		}
		if !seen.connected {
			out.push(Event::Connect);
		}
	}

	fn replay(&self, history: &[Event], _: &mut ReplayCx) -> Result<Seen, Disabled> {
		let pool = Pool::default();
		let dial = Rc::new(Dial::default());
		let mut tasks = Tasks::new();
		let requests = [(); 2].map(|()| {
			let pool = pool.clone();
			// The driver returns nothing, and every task returns the same type.
			tasks.spawn(async move { assert_eq!(request(pool).await, 200) })
		});
		tasks.spawn_background(drive(pool, dial.clone()));

		let mut connected = false;
		for event in history {
			match event {
				Event::Task(step) => tasks.apply(*step)?,
				Event::Connect if connected => return Err(Disabled),
				Event::Connect => {
					connected = true;
					dial.connect();
				}
			}
		}
		Ok(Seen {
			tasks,
			requests,
			connected,
		})
	}

	fn invariant(&self, seen: &Seen) -> Result<(), &'static str> {
		if seen.connected {
			seen.tasks.check_stuck()
		} else if seen.tasks.orphaned().is_some() {
			Err("Orphaned")
		} else {
			Ok(())
		}
	}

	fn quiet(&self, seen: &Seen) -> Result<(), &'static str> {
		seen.tasks.check_settled()
	}
}

pub fn check() -> Result<klaw::history::Report<Event>, klaw::Error<Vec<Event>>> {
	klaw::history(Model)
		.max_depth(16)
		.audit()
		.cover_quiet("both", |_, seen| seen.count(TaskState::Done) == 2)
		.cover_quiet("survivor", |_, seen| {
			seen.count(TaskState::Done) == 1 && seen.count(TaskState::Cancelled) == 1
		})
		.check()
}

#[test]
fn no_request_waits_forever() {
	let report = check().unwrap();
	assert!(report.witness("survivor").is_some());
}
