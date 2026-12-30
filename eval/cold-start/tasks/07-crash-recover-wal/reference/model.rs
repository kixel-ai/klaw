use klaw::{History, HistoryStep, Rules, Transition};

use crate::wal::Store;

pub struct Model;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
	Put,
	Commit,
	Flush,
	Crash,
	Recover,
}

#[derive(Debug)]
pub struct Seen {
	store: Store,
	wrote: bool,
	pending: bool,
	crashed: bool,
	recovered: bool,
}

impl History for Model {
	type Event = Event;
	type State = Seen;

	fn init(&self, _: &mut Rules) -> Seen {
		Seen {
			store: Store::new(),
			wrote: false,
			pending: false,
			crashed: false,
			recovered: false,
		}
	}

	fn events(&self, _: &[Event], seen: &Seen, out: &mut Vec<Event>) {
		if !seen.wrote && !seen.crashed {
			out.push(Event::Put);
		}
		if seen.pending && !seen.crashed {
			out.push(Event::Commit);
		}
		if seen.store.records() > seen.store.durable() && !seen.crashed {
			out.push(Event::Flush);
		}
		if seen.store.records() > 0 && !seen.crashed {
			out.push(Event::Crash);
		}
		if seen.crashed && !seen.recovered {
			out.push(Event::Recover);
		}
	}

	fn step(&self, mut state: Seen, event: &Event, cx: HistoryStep<'_, Seen>) -> Transition {
		match event {
			Event::Put => {
				if state.wrote || state.crashed {
					return cx.refuse();
				}
				state.store.put(0, 7);
				state.wrote = true;
				state.pending = true;
			}
			Event::Commit => {
				if !state.pending || state.crashed || !state.store.commit() {
					return cx.refuse();
				}
				state.pending = false;
			}
			Event::Flush => {
				if state.crashed || state.store.records() == state.store.durable() {
					return cx.refuse();
				}
				state.store.flush();
			}
			Event::Crash => {
				if state.crashed || state.store.records() == 0 {
					return cx.refuse();
				}
				state.store.crash();
				state.crashed = true;
			}
			Event::Recover => {
				if !state.crashed || state.recovered {
					return cx.refuse();
				}
				state.store.recover();
				state.recovered = true;
			}
		}
		let (state, mut commit) = cx.commit(state);
		commit.require(
			!(state.recovered && state.pending && state.store.value(0).is_some()),
			"UncommittedVisible",
		);
		commit.done()
	}

	fn invariant(&self, seen: &Seen) -> Result<(), &'static str> {
		if seen.recovered && seen.pending && seen.store.value(0).is_some() {
			Err("UncommittedVisible")
		} else {
			Ok(())
		}
	}

	fn quiet(&self, seen: &Seen) -> Result<(), &'static str> {
		if seen.recovered { Ok(()) } else { Err("NeedsRecovery") }
	}
}

pub fn check() -> Result<klaw::Report<Vec<Event>>, klaw::Error<Vec<Event>>> {
	klaw::history(Model)
		.max_depth(5)
		.audit()
		.cover_quiet("lost", |_, seen| seen.recovered && seen.store.value(0).is_none())
		.cover_quiet("durable_lost", |_, seen| {
			seen.recovered && seen.store.durable() > 0 && seen.store.value(0).is_none()
		})
		.check()
}

#[test]
fn recovery_discards_uncommitted_data() {
	check().unwrap();
}

#[test]
fn uncommitted_sequence_is_regression() {
	let mut walk = klaw::walk_history(Model);
	assert!(
		walk.run([Event::Put, Event::Flush, Event::Crash, Event::Recover])
			.is_ok()
	);
}
