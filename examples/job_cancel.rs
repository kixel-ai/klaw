//! Check a job that can complete after it was canceled, then the same job with the fix.
//!
//! Without JavaScript, <https://klaw.kixel.me> shows the code between the `site:start` and
//! `site:end` markers, with the line below `site:fix` marked, and draws the states it reaches from
//! `tests/site_graph.rs`.
//!
//! Run with `cargo run --example job_cancel`.

use klaw::{Disabled, Error, Machine, Report, Step, Trace, checker};

use Event::{Complete, ConfirmCancel, RequestCancel, Start};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
	Start,
	RequestCancel,
	ConfirmCancel,
	Complete,
}

// site:start
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct Job<const FIXED: bool> {
	pub running: bool,
	pub cancel_req: bool,
	pub canceled: bool,
	pub completed: bool,
}

impl<const FIXED: bool> Job<FIXED> {
	pub fn ended(&self) -> bool {
		self.completed || self.canceled
	}

	pub fn next(&self, event: Event) -> Result<Self, Disabled> {
		let mut job = self.clone();
		match event {
			Start if !job.running && !job.ended() => job.running = true,
			RequestCancel if !job.cancel_req => job.cancel_req = true,
			ConfirmCancel if job.cancel_req && !job.ended() => job.canceled = true,
			Complete if job.running => {
				job.running = false;
				// The fix skips this for a canceled job.
				// site:fix
				if !FIXED || !job.canceled {
					job.completed = true;
				}
			}
			_ => return Err(Disabled),
		}
		Ok(job)
	}
}

impl<const FIXED: bool> Machine for Job<FIXED> {
	type Event = Event;

	fn events(&self, out: &mut Vec<Event>) {
		out.extend([Start, RequestCancel, ConfirmCancel, Complete]);
	}

	fn step(&self, event: &Event, cx: Step<'_, Self>) -> klaw::Transition {
		let Some(next) = self.next(*event).ok() else {
			return cx.refuse();
		};
		let canceled = next.canceled;
		let completed = next.completed;
		let mut commit = cx.replace(next);
		commit.require(canceled || !self.canceled, "CancelIsFinal");
		if completed && !self.completed {
			commit.emit(|| "publish the result");
		}
		commit.done()
	}

	fn invariant(&self) -> Result<(), &'static str> {
		if self.completed && self.canceled {
			return Err("CompletedAfterCancel");
		}
		Ok(())
	}

	fn quiet(&self) -> Result<(), &'static str> {
		if self.running || !self.ended() {
			return Err("Deadlock");
		}
		Ok(())
	}
}

pub fn check<const FIXED: bool>() -> Result<Report<Trace<Job<FIXED>>>, Error<Trace<Job<FIXED>>>> {
	checker(Job::default())
		.audit()
		.cover_step("LateComplete", |job, event, _| job.canceled && *event == Complete)
		.check()
}
// site:end

fn main() -> Result<(), Box<dyn std::error::Error>> {
	// Without the fix, klaw returns a shortest trace to a job both canceled and completed.
	let error = check::<false>().expect_err("the job completes after it was canceled");
	println!("broken: {error}");
	let violation = error.into_violation().expect("the search is unbounded");
	assert_eq!(violation.rule, "CompletedAfterCancel");
	let schedule = [Start, RequestCancel, ConfirmCancel, Complete];
	assert_eq!(violation.trace().events, schedule);

	// With the fix, every order of the events passes. The witness shows that a canceled job still
	// gets to complete, so the rule was put to the test.
	let report = check::<true>()?;
	println!("fixed: every rule holds in all {} states", report.stats.distinct);
	let late = report.witness("LateComplete").expect("`check` covers it");
	assert_eq!(late.events, schedule);
	println!("the fix handles a late completion:\n{late}");

	// Keep the trace as a regression test, which walks that one schedule under the same rules.
	let broken = klaw::walk(Job::<false>::default()).run(schedule).unwrap_err().rule();
	assert_eq!(broken, Some("CompletedAfterCancel"));
	let mut walk = klaw::walk(Job::<true>::default());
	let job = walk.run(schedule)?;
	assert!(job.canceled && !job.completed);
	assert!(walk.outputs().is_empty(), "a canceled job publishes nothing");
	walk.check_quiet()?;
	Ok(())
}
