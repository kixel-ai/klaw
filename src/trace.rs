//! A path a machine takes, and the cursor that replays it.

use std::fmt;

#[cfg(doc)]
use crate::Step;
use crate::{Machine, step};

/// A path from the initial state: the events it takes, from which [`replay`](Trace::replay)
/// recomputes each state one at a time, so a trace holds one state however long it is.
#[non_exhaustive]
#[derive(Debug)]
pub struct Trace<M: Machine> {
	/// Where the path starts.
	pub init: M,
	/// The events in the order they occurred.
	pub events: Vec<M::Event>,
}

impl<M: Machine> Clone for Trace<M> {
	fn clone(&self) -> Self {
		Self {
			init: self.init.clone(),
			events: self.events.clone(),
		}
	}
}

impl<M: Machine> PartialEq for Trace<M>
where
	M::Event: PartialEq,
{
	fn eq(&self, other: &Self) -> bool {
		self.init == other.init && self.events == other.events
	}
}

impl<M: Machine> Eq for Trace<M> where M::Event: Eq {}

impl<M: Machine> Trace<M> {
	/// A cursor stepping a copy of the initial state through the trace's events.
	pub fn replay(&self) -> Replay<'_, M> {
		Replay::new(&self.init, &self.events, &[])
	}
}

/// A cursor replaying a path one step at a time, holding the state it is at, the outputs of the
/// step that reached it, and one spare state to step into.
pub struct Replay<'a, M: Machine> {
	events: std::iter::Chain<std::slice::Iter<'a, M::Event>, std::slice::Iter<'a, M::Event>>,
	state: M,
	spare: Option<M>,
	outputs: Vec<String>,
	taken: usize,
}

impl<'a, M: Machine> Replay<'a, M> {
	pub(crate) fn new(init: &M, stem: &'a [M::Event], cycle: &'a [M::Event]) -> Self {
		Self {
			events: stem.iter().chain(cycle),
			state: init.clone(),
			spare: None,
			outputs: Vec::new(),
			taken: 0,
		}
	}

	/// Take the next step, returning its event, or `None` at the end of the path.
	///
	/// # Panics
	///
	/// If the machine refuses the event, because [`step`](Machine::step) is not deterministic.
	pub fn step(&mut self) -> Option<&'a M::Event> {
		let event = self.events.next()?;
		self.outputs.clear();
		step::advance(&mut self.state, event, &mut self.spare, Some(&mut self.outputs))
			.expect("a recorded step replays: `step` is not deterministic");
		self.taken += 1;
		Some(event)
	}

	/// The state reached, the initial state before the first step.
	pub fn state(&self) -> &M {
		&self.state
	}

	/// What the last step taken [emitted](Step::emit), formatted by `Debug`, in emission order;
	/// empty before the first.
	pub fn outputs(&self) -> &[String] {
		&self.outputs
	}

	/// The steps taken so far.
	pub fn taken(&self) -> usize {
		self.taken
	}

	/// The state reached at the end of the path, taking the steps left.
	pub fn finish(mut self) -> M {
		while self.step().is_some() {}
		self.state
	}

	/// The steps left, each with a clone of the state it reaches: memory grows with the path's
	/// length times its states' size, where [`step`](Replay::step) holds two.
	pub fn steps(mut self) -> Vec<TraceStep<M>> {
		let mut steps = Vec::new();
		while let Some(event) = self.step() {
			steps.push(TraceStep {
				event: event.clone(),
				state: self.state.clone(),
				outputs: std::mem::take(&mut self.outputs),
			});
		}
		steps
	}
}

/// One event, the state it reached, and the outputs it emitted, as
/// [`Replay::steps`] materializes them.
#[non_exhaustive]
pub struct TraceStep<M: Machine> {
	/// The event applied to the machine.
	pub event: M::Event,
	/// The machine's state after the event.
	pub state: M,
	/// What the step [emitted](Step::emit), formatted by `Debug`, in order.
	pub outputs: Vec<String>,
}

impl<M: Machine> Clone for TraceStep<M> {
	fn clone(&self) -> Self {
		Self {
			event: self.event.clone(),
			state: self.state.clone(),
			outputs: self.outputs.clone(),
		}
	}
}

impl<M: Machine + fmt::Debug> fmt::Debug for TraceStep<M> {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.debug_struct("TraceStep")
			.field("event", &self.event)
			.field("state", &self.state)
			.field("outputs", &self.outputs)
			.finish()
	}
}

impl<M: Machine> PartialEq for TraceStep<M>
where
	M::Event: PartialEq,
{
	fn eq(&self, other: &Self) -> bool {
		self.event == other.event && self.state == other.state && self.outputs == other.outputs
	}
}

impl<M: Machine> Eq for TraceStep<M> where M::Event: Eq {}

/// The steps a formatted trace shows from its start and its end; it elides those between,
/// so a long trace of growing states formats in bounded space rather than quadratic.
pub(crate) const HEAD: usize = 16;
pub(crate) const TAIL: usize = 48;

/// Write the initial state then each step of `replay`, numbered from it, eliding all but the
/// first [`HEAD`] and last [`TAIL`] of its `len` steps.
pub(crate) fn write_steps<M: Machine + fmt::Debug>(
	f: &mut fmt::Formatter<'_>,
	mut replay: Replay<'_, M>,
	len: usize,
	cycle_entry: Option<(usize, usize)>,
) -> fmt::Result {
	writeln!(f, "0: {:?}", replay.state())?;
	if let Some((stem, cycle_len)) = cycle_entry
		&& stem == 0
	{
		write_cycle_marker(f, stem, cycle_len)?;
	}
	let mut elided = None;
	while let Some(event) = replay.step() {
		let index = replay.taken();
		let boundary =
			cycle_entry.map(|(stem, cycle_len)| (index == stem && stem > 0) || (cycle_len > 0 && index == stem + 1));
		let show = boundary.unwrap_or(false) || index <= HEAD || index + TAIL > len;
		if !show {
			elided.get_or_insert(index);
			continue;
		}
		if let Some(start) = elided.take() {
			writeln!(f, "... {} steps elided; replay the trace for them ...", index - start)?;
		}
		writeln!(f, "{index}: {event:?}\n   {:?}", replay.state())?;
		if !replay.outputs().is_empty() {
			writeln!(f, "   outputs: [{}]", replay.outputs().join(", "))?;
		}
		if let Some((stem, cycle_len)) = cycle_entry
			&& index == stem
		{
			write_cycle_marker(f, stem, cycle_len)?;
		}
	}
	Ok(())
}

fn write_cycle_marker(f: &mut fmt::Formatter<'_>, stem: usize, cycle_len: usize) -> fmt::Result {
	if cycle_len == 0 {
		writeln!(f, "--- stutters forever ---")
	} else {
		writeln!(
			f,
			"--- cycle repeats from step {} to {} forever ---",
			stem + 1,
			stem + cycle_len
		)
	}
}

/// Replays every step, but shows only the first 16 and last 48 of a longer trace.
impl<M: Machine + fmt::Debug> fmt::Display for Trace<M> {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		write_steps(f, self.replay(), self.events.len(), None)
	}
}
