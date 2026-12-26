//! An exhaustive, breadth-first model checker for pure state machines.
//!
//! A [`Machine`] is a value advanced one event at a time by [`Machine::step`], which acts
//! through a [`Step`] and never blocks, sleeps, or reads a clock, closed by an abstract
//! environment that lists [every event it may offer](Machine::events). A [`checker`] from an
//! initial state then searches every state reachable from it, and returns a shortest trace to the
//! first rule broken.
//!
//! ## Quick start
//!
//! ```
//! use klaw::{Checker, Disabled, Machine, Step};
//!
//! /// A counter that a reset sends back to zero.
//! #[derive(Clone, Debug, PartialEq, Eq, Hash)]
//! struct Counter {
//!     n: u8,
//!     cap: u8,
//! }
//!
//! #[derive(Clone, Debug)]
//! enum Event {
//!     Inc,
//!     Reset,
//! }
//!
//! impl Machine for Counter {
//!     type Event = Event;
//!
//!     fn events(&self, out: &mut Vec<Event>) {
//!         out.extend([Event::Inc, Event::Reset]);
//!     }
//!
//!     fn step(&self, event: Event, cx: &mut Step<'_, Self>) -> Result<(), Disabled> {
//!         match event {
//!             Event::Inc if self.n == self.cap => return Err(Disabled),
//!             Event::Inc => cx.mutate().n += 1,
//!             Event::Reset => cx.mutate().n = 0,
//!         }
//!         Ok(())
//!     }
//!
//!     fn invariant(&self) -> Result<(), &'static str> {
//!         if self.n > 3 { Err("AtMostThree") } else { Ok(()) }
//!     }
//! }
//!
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! let report = klaw::checker(Counter { n: 0, cap: 3 }).check()?;
//! assert_eq!(report.stats.distinct, 4);
//!
//! // While developing the model, panic on a broken contract rather than pass.
//! klaw::checker(Counter { n: 0, cap: 3 }).audit().check()?;
//!
//! // Require goals too, so the rules are known to have been put to the test.
//! fn search(target: &u8) -> Checker<'_, Counter> {
//!     klaw::checker(Counter { n: 0, cap: 3 }).cover("target", move |s| s.n == *target)
//! }
//! let target = 3;
//! let report = search(&target)
//!     .cover_step("reset at the cap", |before, event, _| matches!(event, Event::Reset) && before.n == 3)
//!     .check()?;
//! assert_eq!(report.witness("target").unwrap().events.len(), 3);
//! assert_eq!(report.witness("reset at the cap").unwrap().events.len(), 4);
//!
//! let Err(klaw::Error::Violation(violation)) = klaw::checker(Counter { n: 0, cap: 5 }).check() else {
//!     panic!("expected a broken invariant");
//! };
//! assert_eq!(violation.rule, "AtMostThree");
//! assert_eq!(violation.trace().events.len(), 4);
//! assert!(violation.to_string().starts_with("AtMostThree broken after 4 steps:\n"));
//! # Ok(())
//! # }
//! ```
//!
//! [`examples/`](https://github.com/kixel-ai/klaw/tree/main/examples) has a runnable model of each
//! mode below.
//!
//! ## Choosing a mode
//!
//! | To check | Implement | Run |
//! | :--- | :--- | :--- |
//! | Rules and deadlocks in every reachable state | [`Machine`] | [`checker`] and [`Checker::check`] |
//! | That something eventually happens, under fairness | [`Machine`] and [`Fair`] | [`checker`] and [`Checker::live`] |
//! | Recovery, step deadlines, or what came before, with no fairness | [`Machine`] | [`checker`] and [`Checker::properties`] |
//! | Code that cannot be cloned, compared, or hashed | [`History`] | [`history()`] and [`Histories::check`] |
//! | Real futures, polled and canceled in every order | [`History`] over [`Tasks`] | [`history()`] and [`Histories::check`] |
//! | One schedule a test chooses | [`Machine`] | [`walk()`] |
//!
//! The checker needs only `Clone + Eq + Hash` state, so the state production keeps, with
//! `Vec`, `BTreeMap`, and `u64` fields, checks as it is, stepped by the methods production calls.
//!
//! [`walk()`] takes a machine through chosen events under the same rules, such as to keep a
//! counterexample as a regression test or to assert that a state refuses an event.
//!
//! A model whose state is the events it accepted, such as production code replayed from
//! scratch that cannot be cloned or hashed, implements [`History`] instead, and
//! [`history()`] checks every such history up to a depth, exactly, with no state matching.
//! [`Histories::max_depth`] fails if any history goes on past it, and [`Histories::up_to`] leaves
//! longer ones out. A history that no event extends is a deadlock unless [`History::quiet`] accepts
//! it, and [`Histories::cover`] requires named witnesses as [`Checker::cover`] does. Pair
//! [`history()`] with [`Tasks`] to poll and cancel real Rust futures with coalescing wakers and no
//! async runtime.
//!
//! ### Core types and markers
//!
//! A model names the traits [`Machine`], [`Fair`], and [`History`], and the types they take:
//! [`Step`], [`Disabled`], [`Fairness`], and [`ReplayCx`]. A test runs a [`checker`] or
//! [`history()`], passing any [`Property`], and reads the [`Report`] or [`Error`] that comes back,
//! or steps a [`walk()`], which returns the state reached or a [`WalkError`].
//!
//! The rest of a builder's type is markers, which the builder's methods choose and which decide
//! what compiles next. Name them only to store a builder or return one from a function:
//!
//! - [`Checker`]`<'a, M, S, C>`: `S` is [`Full`] on one thread or [`Parallel`] on several, and `C`
//!   is [`Identity`], [`Symmetry`] after [`canonical`](Checker::canonical), or [`Quotient`] after
//!   [`quotient`](Checker::quotient).
//! - [`Property`]`<'a, M, F>`: `F` is [`Graph`] for one [`properties`](Checker::properties) can
//!   check without fairness, or [`Liveness`] for any [`live`](Checker::live) checks. The
//!   constructors that work with either infer it from the call.
//! - [`Histories`]`<'a, H, D>`: `D` is [`history::Unset`] until a depth is set, then
//!   [`history::DepthPolicy`].
//!
//! Two types are called `Report`. [`klaw::Report`](Report) is what a [`Checker`] returns: each
//! [`witness`](Report::witness) is a [`Trace`] of the machine, replayed when first asked for.
//! [`klaw::history::Report`](history::Report) is what [`Histories::check`] returns: each
//! [`witness`](history::Report::witness) is the history's events, with no state to replay.
//!
//! ## Rules, witnesses, and properties
//!
//! [`Checker::check`] checks the machine's [invariant](Machine::invariant), the rules each step
//! [requires](Step::require) or its [step rule](Machine::transition) names, and its
//! [quiet-state rule](Machine::quiet), and returns the shortest trace to the first rule broken. As
//! in TLC, a state where no event is enabled is a deadlock unless the machine says what such a
//! state may look like.
//!
//! [`Checker::find`] returns the shortest trace to a state a goal holds in instead, a witness that
//! the search reaches the behavior a rule is about, and [`Checker::cover`] registers named goals
//! that `check` requires while it checks the rules, whose shortest witnesses its [`Report`] replays
//! if asked. [`cover_quiet`](Checker::cover_quiet) and [`cover_step`](Checker::cover_step) do so for
//! a state where no event is enabled and for a step, as [`find_quiet`](Checker::find_quiet) and
//! [`find_step`](Checker::find_step) do.
//!
//! [`Checker::live`] checks the rules too, then temporal [properties](Property) of whole behaviors,
//! such as "every behavior eventually settles", under the weak and strong fairness a [`Fair`]
//! machine promises its events, and returns a lasso, a stem and a cycle repeated forever, for the
//! first one broken.
//!
//! [`Checker::properties`] needs no fairness, and checks the rules and what the state graph alone
//! answers:
//!
//! - That some path always leads [back to a good state](Property::recoverable), possibly
//!   [within a number of steps](Property::recoverable_within). It returns a shortest trace to the
//!   first state with none.
//! - That every path meets [a deadline counted in steps](Property::eventually_within). It returns a
//!   shortest trace that misses it.
//! - What came before a state, with no witness of the past in the machine to multiply its states:
//!   that a connection closes only after it [once](Property::once) drained, that something held
//!   [in every state so far](Property::historically), or that it held
//!   [since another did](Property::since).
//!
//! `live` checks all of these too, in the same search.
//!
//! ## Scaling and reduction
//!
//! The environment bounds the search: offer events that keep the reachable states finite, such as a
//! cap on arrivals, or the search never ends. [`max_states`](Checker::max_states) and
//! [`max_depth`](Checker::max_depth) stop a search that outgrows what it was meant to cover with a
//! trace into the excess and the states admitted at each depth, rather than letting it exhaust
//! memory.
//!
//! - **Threads.** [`parallel`](Checker::parallel) and [`threads`](Checker::threads) run `check`,
//!   `find`, `live`, and `properties` on several threads for the same verdict and trace, given a
//!   `Send + Sync` machine, and [`Histories::threads`] runs a history `check` on several where each
//!   replay takes milliseconds.
//! - **Symmetry.** [`canonical`](Checker::canonical) matches states by a key, visiting one state of
//!   each set sharing it, so a machine with interchangeable parts checks one arrangement of each.
//! - **Quotients.** [`quotient`](Checker::quotient) matches by a key that drops what no behavior
//!   reads, such as how far a clock is past its last deadline, and [`live`](Checker::live) and
//!   [`properties`](Checker::properties) take it too.
//! - **Fingerprints.** [`fingerprint`](Checker::fingerprint) keeps 128 bits of each visited state
//!   rather than a clone, which on moq's largest model took 1.8 to 2.7 times less memory in about
//!   the same time.
//!
//! ## Soundness and auditing
//!
//! By default the checker keeps a clone of every visited state, or its key, and tells them apart by
//! `Eq`, so it never mistakes a new state for a visited one, even where `Hash` skips a field `Eq` compares.
//! It expands states level by level, so the first trace it finds to a broken rule is a shortest
//! one. A check that stops searches again to where it stopped, keeping each
//! state's parent and which of its events led there, and replays the trace from the initial
//! state, as TLC re-explores.
//!
//! Under [`fingerprint`](Checker::fingerprint), as in TLC, "every reachable state" holds up to
//! collisions, because the checker expands only the first state with a given fingerprint. For `n`
//! states the chance of any collision
//! is about `n² / 2¹²⁹`, about 10⁻²³ at 100 M states, where TLC's 64 bits give about 1 in
//! 3,700. Fingerprints use a fixed-key 128-bit hash, four rounds of AES a block where the CPU
//! has instructions for it, so a run is reproducible. It is not cryptographic: the estimate
//! assumes states that nobody chose to collide, and a `Hash` that feeds it all of each.
//!
//! **Under `fingerprint`, `Hash` must feed the hasher every field that `Eq` compares**, as the
//! estimate assumes. States that differ only in a field it skips share a fingerprint however
//! wide, so all but the first go unchecked. In either mode `Eq` must compare every field that
//! steps or rules read: neither can tell apart states the machine calls equal.
//!
//! [`audit`](Checker::audit) checks the model's side of the bargain before the
//! search: it repeats `events`, `step`, rules, goals, fairness and properties, and panics where
//! they disagree, where unequal states share a fingerprint, where it finds equal states that
//! `Hash` tells apart, or where states sharing a
//! [`canonical`](Checker::canonical) or [`quotient`](Checker::quotient) key behave differently. It keeps every concrete state, so run it on a
//! small instance while developing the model, or cap it with [`audit_limit`](Checker::audit_limit).
//! [`Histories::audit`] instead repeats `events` and `replay`
//! during the search and panics where acceptance or a rule or goal result differs. Neither can prove
//! purity.
//!
//! ## WebAssembly
//!
//! klaw builds for `wasm32-unknown-unknown` and visits states in the same order there, for the
//! same verdicts and traces. What differs:
//!
//! - Without the `atomics` target feature there are no threads, so [`parallel`](Checker::parallel)
//!   searches on one, and [`threads`](Checker::threads) panics if asked for more.
//! - [`fingerprint`](Checker::fingerprint) hashes with SipHash-1-3-128 rather than AES, and a
//!   `usize` feeds it four bytes rather than eight, so fingerprints differ from another target's.
//! - A panic aborts by default, so one in the model, or from [`audit`](Checker::audit), traps
//!   rather than unwinding, before klaw can name the events that led to it. A broken rule, an
//!   exceeded bound, or an uncovered goal still returns its [`Error`].

#![doc(
	html_logo_url = "https://klaw.kixel.me/klaw.svg",
	html_favicon_url = "https://klaw.kixel.me/crab.svg"
)]
#![doc(test(attr(deny(warnings))))]
#![warn(missing_docs)]

mod audit;
mod coverage;
mod hash;
pub mod history;
mod liveness;
mod matching;
#[cfg(test)]
mod oracle;
mod panic;
mod parallel;
mod progress;
mod step;
pub mod tasks;
mod walk;

/// The Markdown agents read, whose Rust blocks `cargo test --doc` runs against this version.
#[cfg(doctest)]
mod docs {
	#[doc = include_str!("../README.md")]
	mod readme {}
	#[doc = include_str!("../skills/klaw/SKILL.md")]
	mod skill {}
	#[doc = include_str!("../llms.txt")]
	mod llms {}
}

pub use coverage::{Reached, Report, Uncovered, Witness};
pub use history::{Histories, History, ReplayCx, history};
pub use liveness::{Fair, Fairness, Graph, Liveness, Property};
pub use progress::{Progress, SearchPhase};
pub use step::Step;
pub use tasks::{TaskId, TaskState, TaskStep, Tasks};
pub use walk::{NotQuiet, Refusal, Walk, WalkError, walk};

use std::cell::Cell;
use std::collections::VecDeque;
use std::fmt;
use std::hash::Hash;
use std::num::NonZeroUsize;
use std::ops::ControlFlow;
use std::panic::AssertUnwindSafe;

use coverage::{Goals, Local, Offer, Shared, quiet, state, step};
use hash::Engine;
use matching::{Canonical, Matching, Visited, Wide, matching};
use parallel::Pass;
use progress::Hook;
use step::Taken;

/// A pure state machine, a value advanced one event at a time, with the environment offering its
/// events, so the checker can enumerate every step.
///
/// Its `Eq` must compare every field that steps or rules read. Its `Hash` must feed equal states
/// alike, but may skip some fields, at the cost of slower lookups, unless the checker matches by [`fingerprint`](Checker::fingerprint),
/// which takes states that hash the same input to be equal.
pub trait Machine: Clone + Eq + Hash {
	/// What the environment tells the machine.
	type Event: Clone + fmt::Debug;

	/// Push every event that may be enabled here; [`step`](Machine::step) refuses the rest. A
	/// refusal costs a step attempt and no clone, so offering a superset is cheap where refusing
	/// is. Equal states must push the same events in the same order: a trace replays each step by
	/// its event's position here, and the checker panics where a replay goes another way.
	fn events(&self, out: &mut Vec<Self::Event>);

	/// Take `event` by changing the next state through `cx`, or refuse it where it cannot happen.
	///
	/// Refuse before acting: the checker panics where a step returns [`Disabled`] after
	/// [changing](Step::mutate) the machine, breaking a [rule](Step::rule), or
	/// [emitting](Step::emit) an output. Where only taking the event tells whether it can happen,
	/// take it on a clone and [`replace`](Step::replace) the machine with that.
	///
	/// Only klaw makes a [`Step`]. A test takes chosen events with [`walk()`]; production code, or a
	/// test of typed outputs, should share an inherent method that this calls.
	fn step(&self, event: Self::Event, cx: &mut Step<'_, Self>) -> Result<(), Disabled>;

	/// Check the rules every reachable state keeps, naming the first one broken.
	fn invariant(&self) -> Result<(), &'static str> {
		Ok(())
	}

	/// Check a rule about an enabled `event` and the state it reaches, once
	/// [`step`](Machine::step) broke none itself.
	fn transition(&self, _event: &Self::Event, _next: &Self) -> Result<(), &'static str> {
		Ok(())
	}

	/// Check a rule about a state where no event is enabled, such as what it may leave undone.
	/// By default every such state is a `"Deadlock"`, as in TLC; a machine meant to stop
	/// overrides this to accept the states it may stop in.
	///
	/// An event accepted without changing the machine is still enabled, so a state whose every
	/// step leads back to itself is not quiet and this never asks about it, though
	/// [`live`](Checker::live) and the step deadlines treat it as having no way on. Refuse such an
	/// event with [`Disabled`] unless it must be accepted, and where the machine is meant to stop,
	/// check that [`Stats::quiet`] is not zero or require a
	/// [`cover_quiet`](Checker::cover_quiet) goal.
	fn quiet(&self) -> Result<(), &'static str> {
		Err("Deadlock")
	}
}

/// An event that cannot happen in the state it was offered to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Disabled;

/// What a complete search covered.
#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stats {
	/// States visited, each once.
	pub distinct: usize,
	/// Steps taken, counting each step into an already visited state.
	pub generated: usize,
	/// The longest of the shortest paths to a state, in steps.
	pub depth: usize,
	/// The most states waiting to be expanded at once; for a search on
	/// [several threads](Checker::threads) that passes, the most states in one level.
	pub queue: usize,
	/// Offered events refused: each [`step`](Machine::step), or for a
	/// [history search](mod@crate::history) each [`replay`](crate::History::replay), that returned
	/// [`Disabled`].
	pub refused: usize,
	/// Quiet states reached, each with no enabled event, on which a check runs the
	/// [quiet rule](Machine::quiet); for a [history search](mod@crate::history), the terminal
	/// histories, never one at an [`up_to`](Histories::up_to) depth, which a check runs
	/// [`History::quiet`] on.
	/// A `find` counts them too, though it checks no rule. Zero where no state is quiet, so the
	/// quiet rule was never checked.
	pub quiet: usize,
}

impl Stats {
	/// The initial state alone, not yet expanded.
	const START: Self = Self {
		distinct: 1,
		generated: 0,
		depth: 0,
		queue: 1,
		refused: 0,
		quiet: 0,
	};
}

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
	fn new(init: &M, stem: &'a [M::Event], cycle: &'a [M::Event]) -> Self {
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

/// The steps a formatted trace shows from its start and its end; it elides those between,
/// so a long trace of growing states formats in bounded space rather than quadratic.
const HEAD: usize = 16;
const TAIL: usize = 48;

/// Write the initial state then each step of `replay`, numbered from it, eliding all but the
/// first [`HEAD`] and last [`TAIL`] of its `len` steps.
fn write_steps<M: Machine + fmt::Debug>(
	f: &mut fmt::Formatter<'_>,
	mut replay: Replay<'_, M>,
	len: usize,
) -> fmt::Result {
	writeln!(f, "0: {:?}", replay.state())?;
	while let Some(event) = replay.step() {
		let index = replay.taken();
		if index > HEAD && index + TAIL <= len {
			if index == HEAD + 1 {
				let elided = len - HEAD - TAIL;
				writeln!(f, "... {elided} steps elided; replay the trace for them ...")?;
			}
			continue;
		}
		writeln!(f, "{index}: {event:?}\n   {:?}", replay.state())?;
		if !replay.outputs().is_empty() {
			writeln!(f, "   outputs: [{}]", replay.outputs().join(", "))?;
		}
	}
	Ok(())
}

/// Replays every step, but shows only the first 16 and last 48 of a longer trace.
impl<M: Machine + fmt::Debug> fmt::Display for Trace<M> {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		write_steps(f, self.replay(), self.events.len())
	}
}

/// A path that breaks a rule or property, `P` being a [`Trace`] for a [`Checker`] and the
/// events for a [history search](mod@crate::history).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Counterexample<P> {
	/// The path to a broken rule; for a step rule its last step is the one that breaks it. Or the
	/// path that breaks a [property](Property) of the state graph: to a state that breaks
	/// [`recoverable`](Property::recoverable), or past a deadline such as
	/// [`eventually_within`](Property::eventually_within).
	Trace(P),
	/// A behavior that breaks a [property](Property) of fair behaviors, which only
	/// [`live`](Checker::live) reports.
	Lasso {
		/// The path to where the cycle starts.
		stem: P,
		/// The path from the stem's last state back to it, or under
		/// [`quotient`](Checker::quotient) to one sharing its key, which the behavior repeats
		/// forever; no events where it stops stepping (stutters) there.
		cycle: P,
	},
}

/// What kind of rule or [property](Property) a [`Violation`] breaks.
#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ViolationKind {
	/// [`Machine::invariant`] or [`History::invariant`].
	Invariant,
	/// A rule a step itself names, by [`Step::rule`] or [`Step::require`], or a history's replay
	/// does, by [`ReplayCx::rule`] or [`ReplayCx::require`].
	StepRule,
	/// [`Machine::transition`].
	Transition,
	/// [`Machine::quiet`] or [`History::quiet`], which a deadlock breaks by default.
	Quiet,
	/// A property of fair behaviors, broken by a lasso, such as
	/// [`eventually`](Property::eventually).
	Liveness,
	/// [`Property::recoverable`] and its variants.
	Recoverability,
	/// [`Property::eventually_within`] or [`Property::leads_to_within`].
	Deadline,
	/// A property of what came before, such as [`Property::once`].
	Past,
}

/// A rule broken, before its path is known.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Breach {
	rule: &'static str,
	kind: ViolationKind,
}

impl Breach {
	fn violation<P>(self, path: P, stats: Option<Stats>) -> Violation<P> {
		Violation {
			rule: self.rule,
			kind: self.kind,
			path: Counterexample::Trace(path),
			stats,
		}
	}
}

/// A broken rule or property, and a shortest path that breaks it.
#[non_exhaustive]
#[derive(Clone, PartialEq, Eq)]
pub struct Violation<P> {
	/// The rule's or [property's](Property) name.
	pub rule: &'static str,
	/// What kind of rule or property it is.
	pub kind: ViolationKind,
	/// The path that breaks it.
	pub path: Counterexample<P>,
	/// What the search covered: for a rule, until it stopped there, and for a property, every
	/// state. `None` for a [`Walk`], which searches nothing. [`Stats::depth`] is the depth a
	/// [`Checker`] was expanding, so the last step of a trace may be one deeper.
	pub stats: Option<Stats>,
}

impl<P> Violation<P> {
	/// The path to the broken rule or state, or the stem of a lasso.
	pub fn trace(&self) -> &P {
		match &self.path {
			Counterexample::Trace(trace) => trace,
			Counterexample::Lasso { stem, .. } => stem,
		}
	}

	/// Whether a [property](Property) is broken by a lasso, rather than a rule or property by a
	/// trace.
	pub fn is_lasso(&self) -> bool {
		matches!(self.path, Counterexample::Lasso { .. })
	}
}

impl<M: Machine> Violation<Trace<M>> {
	/// The events a lasso repeats forever, empty where it stutters, or `None` for a trace.
	pub fn cycle(&self) -> Option<&[M::Event]> {
		match &self.path {
			Counterexample::Trace(_) => None,
			Counterexample::Lasso { cycle, .. } => Some(&cycle.events),
		}
	}

	/// A cursor replaying the trace, then a lasso's cycle once.
	pub fn replay(&self) -> Replay<'_, M> {
		let trace = self.trace();
		Replay::new(&trace.init, &trace.events, self.cycle().unwrap_or_default())
	}
}

/// Shows only the first 16 and last 48 steps of a longer lasso or trace, as [`Trace`]'s
/// `Display` does.
impl<M: Machine + fmt::Debug> fmt::Display for Violation<Trace<M>> {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		let trace = self.trace();
		let stem = trace.events.len();
		let Some(cycle) = self.cycle() else {
			return write!(f, "{} broken after {stem} steps:\n{trace}", self.rule);
		};
		write!(f, "{} broken by a lasso of {stem} steps", self.rule)?;
		if cycle.is_empty() {
			writeln!(f, " that then stutters forever:")?;
		} else {
			writeln!(
				f,
				" that then repeats steps {} to {} forever:",
				stem + 1,
				stem + cycle.len()
			)?;
		}
		write_steps(f, self.replay(), stem + cycle.len())
	}
}

/// The same text as `Display`.
impl<P> fmt::Debug for Violation<P>
where
	Self: fmt::Display,
{
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		fmt::Display::fmt(self, f)
	}
}

impl<P> std::error::Error for Violation<P> where Self: fmt::Display {}

/// Why a check gave no pass, `P` being what it reports paths as: a [`Trace`] for
/// [`check`](Checker::check), [`live`](Checker::live) and
/// [`properties`](Checker::properties), and the events for a
/// [history check](Histories::check). Each payload is boxed, so a `Result` holding one stays
/// small however large the machine.
#[non_exhaustive]
#[derive(Clone, PartialEq, Eq)]
pub enum Error<P> {
	/// A rule or property is broken.
	Violation(Box<Violation<P>>),
	/// The search outgrew a bound before reaching a verdict.
	Exceeded(Box<Exceeded<P>>),
	/// A complete pass missed named goals.
	Uncovered(Box<Uncovered>),
}

impl<P> Error<P> {
	/// The broken rule or property, or `None` if the search exceeded a bound or missed goals.
	pub fn violation(&self) -> Option<&Violation<P>> {
		match self {
			Self::Violation(violation) => Some(violation),
			Self::Exceeded(_) | Self::Uncovered(_) => None,
		}
	}

	/// Consume the error into its broken rule or property, or `None` if it exceeded a bound or
	/// missed goals.
	pub fn into_violation(self) -> Option<Violation<P>> {
		match self {
			Self::Violation(violation) => Some(*violation),
			Self::Exceeded(_) | Self::Uncovered(_) => None,
		}
	}

	/// The broken rule's or [property's](Property) name, or `None` if the search exceeded a
	/// bound or missed goals.
	pub fn rule(&self) -> Option<&'static str> {
		self.violation().map(|violation| violation.rule)
	}
}

impl<P> fmt::Display for Error<P>
where
	Violation<P>: fmt::Display,
	Exceeded<P>: fmt::Display,
{
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		match self {
			Self::Violation(violation) => fmt::Display::fmt(violation, f),
			Self::Exceeded(exceeded) => fmt::Display::fmt(exceeded, f),
			Self::Uncovered(uncovered) => fmt::Display::fmt(uncovered, f),
		}
	}
}

/// The same text as `Display`.
impl<P> fmt::Debug for Error<P>
where
	Self: fmt::Display,
{
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		fmt::Display::fmt(self, f)
	}
}

impl<P> std::error::Error for Error<P> where Self: fmt::Display {}

/// A search bound, as set on the [`Checker`] or [`Histories`]. A step past a depth and a count at
/// once reports the count, [`States`](Bound::States) or [`Histories`](Bound::Histories).
#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Bound {
	/// [`max_states`](Checker::max_states): this many distinct states.
	States(usize),
	/// [`Checker::max_depth`]: this many steps from the initial state, or
	/// [`Histories::max_depth`]: this many events.
	Depth(usize),
	/// The callback of [`Checker::on_progress`] or [`Histories::on_progress`] broke off the
	/// search.
	Stopped,
	/// [`Histories::max_histories`]: this many distinct histories.
	Histories(usize),
}

/// A search that reached past a bound, without a verdict: it admitted no state past it, but
/// checked every state it admitted.
///
/// - [`find`](Checker::find) and [`find_quiet`](Checker::find_quiet) ran their goal on every
///   admitted state, and no rules. [`find_step`](Checker::find_step) ran its goal on the steps
///   a check runs `transition` on.
/// - [`check`](Checker::check), [`live`](Checker::live) and
///   [`properties`](Checker::properties) ran the invariant on every admitted state,
///   [`quiet`](Machine::quiet) on every admitted state with no enabled event, and
///   the step rules, [`transition`](Machine::transition) and [`Step::rule`], on every step out of
///   the level whose step first reached past the bound, including steps into states left out. They
///   ran them on no step out of a deeper level, even between two admitted states: a state
///   left out could break a rule with a shorter trace, so they cannot tell whether such a
///   violation is a shortest one. A violation the unbounded search reports may therefore not
///   appear here. `live` and `properties` reached no verdict on any property, though they may
///   have evaluated property predicates.
/// - A [history search](mod@crate::history) under [`max_depth`](Histories::max_depth) checked every
///   history up to the depth, and none longer. Under [`max_histories`](Histories::max_histories)
///   it checked every history it admitted.
/// - [`Bound::Stopped`] differs: the search halts where its callback broke, so the states still
///   queued were admitted and keep the invariant, but neither their quiet rule nor any step out of
///   them was checked, and the last level of histories admitted was not asked its quiet rule.
#[non_exhaustive]
#[derive(Clone, PartialEq, Eq)]
pub struct Exceeded<P> {
	/// The bound passed.
	pub bound: Bound,
	/// What the search covered, the states past the bound excluded. For a history search
	/// [`Stats::generated`] also counts one for each history that a history past the bound extends.
	pub stats: Stats,
	/// The states admitted at each depth from the initial state's, through
	/// [`stats.depth`](Stats::depth), which shows where the search grew. Under a
	/// [`States`](Bound::States) bound the deepest count stops at the bound, so that level may be
	/// wider than it shows, and under [`Stopped`](Bound::Stopped) the states already found a level
	/// deeper are only in [`stats.distinct`](Stats::distinct).
	pub levels: Vec<usize>,
	/// A shortest path to the first state past the bound, which shows what keeps the search
	/// growing. Under [`Stopped`](Bound::Stopped), to the state it would have expanded next, or
	/// once every state was visited, the last of them.
	pub trace: P,
}

impl<P> Exceeded<P> {
	/// Write what the search of `what` covered, up to the path.
	fn summary(&self, f: &mut fmt::Formatter<'_>, what: &str) -> fmt::Result {
		match self.bound {
			Bound::Stopped => write!(f, "stopped by `on_progress`")?,
			bound => write!(f, "{bound:?} exceeded")?,
		}
		write!(f, " after {} distinct {what}, per depth [", self.stats.distinct)?;
		// The first levels and the last, which show the growth that hit the bound.
		const HEAD: usize = 4;
		const TAIL: usize = 6;
		let elided = self.levels.len() > HEAD + TAIL + 1;
		for (i, level) in self.levels.iter().enumerate() {
			if elided && (HEAD..self.levels.len() - TAIL).contains(&i) {
				if i == HEAD {
					write!(f, ", ...")?;
				}
				continue;
			}
			if i > 0 {
				write!(f, ", ")?;
			}
			write!(f, "{level}")?;
		}
		write!(f, "]")?;
		if self.stats.refused > 0 {
			write!(f, ", {} offered events refused", self.stats.refused)?;
		}
		Ok(())
	}
}

impl<M: Machine + fmt::Debug> fmt::Display for Exceeded<Trace<M>> {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		self.summary(f, "states")?;
		write!(f, ", reaching:\n{}", self.trace)
	}
}

/// The same text as `Display`.
impl<P> fmt::Debug for Exceeded<P>
where
	Self: fmt::Display,
{
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		fmt::Display::fmt(self, f)
	}
}

impl<P> std::error::Error for Exceeded<P> where Self: fmt::Display {}

/// A search from `init`, matching visited states exactly, by `Eq`, until told
/// [`fingerprint`](Checker::fingerprint), and unbounded until told [`max_states`](Checker::max_states) or
/// [`max_depth`](Checker::max_depth).
pub fn checker<'a, M: Machine>(init: M) -> Checker<'a, M> {
	Checker {
		init,
		audit: Audit::Off,
		fingerprint: false,
		bounds: Bounds::default(),
		searches: Full,
		goals: Goals::default(),
		shared: Goals::default(),
		progress: Hook::default(),
		canonical: Identity,
	}
}

/// A search from an initial state, configured and then run by
/// [`check`](Checker::check), [`find`](Checker::find), [`live`](Checker::live), or
/// [`properties`](Checker::properties), where `S` says on how many threads, and `C` what it matches visited states by: [`Identity`],
/// [`Symmetry`], or [`Quotient`]. Neither `live` nor `properties` runs by
/// symmetry. `'a` is what the goals registered by [`cover`](Checker::cover) borrow.
#[must_use = "a checker searches only when run"]
pub struct Checker<'a, M: Machine, S = Full, C = Identity> {
	/// The goals of a search on one thread.
	pub(crate) goals: Goals<Local<'a, M>>,
	/// The goals of a search on several, kept apart so their type proves them `Sync`. A trait
	/// choosing one type by `S` would make `'a` invariant, so a helper's `Checker<'static, _>`
	/// could not take a goal borrowing a local.
	shared: Goals<Shared<'a, M>>,
	/// Called as a search on one thread runs.
	pub(crate) progress: Hook<'a>,
	pub(crate) init: M,
	audit: Audit,
	pub(crate) fingerprint: bool,
	pub(crate) bounds: Bounds,
	searches: S,
	canonical: C,
}

/// A [`Checker`] that searches on one thread.
#[derive(Clone, Copy, Debug)]
pub struct Full;

/// A [`Checker`] that matches visited states by the states themselves, rather than by a
/// [`canonical`](Checker::canonical) or [`quotient`](Checker::quotient) key.
#[derive(Clone, Copy, Debug)]
pub struct Identity;

/// A [`Checker`] that matches visited states by a [`canonical`](Checker::canonical) key.
#[derive(Clone, Copy, Debug)]
pub struct Symmetry<F>(F);

/// A [`Checker`] that matches visited states by a [`quotient`](Checker::quotient) key.
#[derive(Clone, Copy, Debug)]
pub struct Quotient<F>(F);

/// A [`Checker`] that searches on [several threads](Checker::threads).
#[derive(Clone, Copy, Debug)]
pub struct Parallel {
	threads: NonZeroUsize,
	/// The most states in a level worth another thread, which tests lower to 1.
	spread: usize,
}

/// The states in a level worth another thread: with fewer, handing states over costs more than
/// the thread saves, unless steps prove expensive.
const SPREAD: usize = 128;

/// How much of the model to audit before a search.
#[derive(Clone, Copy, Debug)]
enum Audit {
	Off,
	/// Every concrete state within the search's bounds.
	Full,
	/// As `Full`, but at most this many concrete states.
	Limit(usize),
}

/// The bounds a search stops at.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Bounds {
	states: Option<usize>,
	depth: Option<usize>,
	replay: Option<ReplayLimit>,
}

impl Bounds {
	/// The state bound, if `admitted` states already fill it.
	fn full(self, admitted: usize) -> Option<Bound> {
		self.states.filter(|&n| admitted >= n).map(Bound::States)
	}

	/// The depth bound, if a step out of a state `depth` steps in passes it.
	fn deepest(self, depth: usize) -> Option<Bound> {
		self.depth.filter(|&d| depth >= d).map(Bound::Depth)
	}

	/// The bound a new state passes, a step out of one `depth` steps in, once `admitted` are in.
	// As one match, since chaining the checks above costs every step a tenth more instructions.
	fn passed(self, admitted: usize, depth: usize) -> Option<Bound> {
		match self {
			Self { states: Some(n), .. } if admitted >= n => Some(Bound::States(n)),
			Self { depth: Some(d), .. } if depth >= d => Some(Bound::Depth(d)),
			_ => None,
		}
	}
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ReplayLimit {
	/// Reproduce the full verdict, including counts for steps past a bound.
	Verdict(usize),
	/// Only quietness matters at the depth of the deepest witness.
	Coverage(usize),
	/// Stop before expanding this state, where the first search was told to.
	Stopped(u32),
}

/// How many states a search expands between two calls of [`on_progress`](Checker::on_progress)
/// within a level, a power of two. Tests poll at every state, to stop at each.
const POLL: usize = if cfg!(test) { 1 } else { 4096 };

impl<M: Machine, S, C> Checker<'_, M, S, C> {
	/// Audit model contracts before the search, retaining every concrete state by equality.
	/// A witness does not stop this extra traversal.
	///
	/// [`max_depth`](Checker::max_depth) bounds every concrete state audited, but
	/// [`max_states`](Checker::max_states) counts [`canonical`](Checker::canonical) or
	/// [`quotient`](Checker::quotient) keys, so that every state sharing an admitted key is audited. Where infinitely many share one,
	/// the audit ends only under `max_depth` or [`audit_limit`](Checker::audit_limit).
	///
	/// # Panics
	///
	/// On inconsistent events, steps, rules or goals, differing behavior among states sharing a
	/// key, or, under [`fingerprint`](Checker::fingerprint), unequal states sharing one. On equal
	/// states, or keys, that feed `Hash` different input, comparing each only with those a step
	/// apart and the first 256. Under
	/// [`live`](Checker::live) or [`properties`](Checker::properties), also on inconsistent property
	/// predicates, and under `live` on inconsistent fairness or a class promised both weak and strong fairness. Events and [emitted](Step::emit) outputs
	/// need stable Debug output for comparison. Repeating calls can expose nondeterminism
	/// but cannot prove purity.
	pub fn audit(self) -> Self {
		Self {
			audit: Audit::Full,
			..self
		}
	}

	/// [`audit`](Checker::audit) only the first `max_concrete_states` states breadth-first,
	/// counting each concrete state rather than its key,
	/// and leave the search that follows unbounded. This keeps a large model's audit cheap
	/// enough to leave on, but says nothing of the states past the limit. With zero, nothing
	/// is audited. The later of this and `audit` wins.
	///
	/// # Panics
	///
	/// As [`audit`](Checker::audit) does, within the limit.
	pub fn audit_limit(self, max_concrete_states: usize) -> Self {
		Self {
			audit: Audit::Limit(max_concrete_states),
			..self
		}
	}

	/// Tell visited states apart by a 128-bit fingerprint of their `Hash`, rather than by `Eq` on
	/// a kept clone of each, for 1.8 to 2.7 times less memory on moq's largest model. A search of
	/// tiny states whose steps cost almost nothing can take longer than by `Eq`. A
	/// [`canonical`](Checker::canonical) or [`quotient`](Checker::quotient) search fingerprints
	/// each state's key.
	///
	/// `Hash` must feed the hasher every field that `Eq` compares: a fingerprint of any width
	/// merges unequal states that hash the same input, leaving all but the first unchecked.
	/// [`audit`](Checker::audit) panics where two do. Otherwise a collision among `n` states has
	/// a chance of about `n² / 2¹²⁹`.
	pub fn fingerprint(self) -> Self {
		Self {
			fingerprint: true,
			..self
		}
	}

	/// Admit at most `n` distinct states, ending with [`Error::Exceeded`] once a step reaches
	/// past them and every admitted state is checked, as [`Exceeded`] details. With `n` zero,
	/// nothing is admitted or checked, and every [`Stats`] count is zero. Like any check that
	/// stops, [`check`](Checker::check) then searches the admitted states again to build its
	/// trace.
	pub fn max_states(mut self, n: usize) -> Self {
		self.bounds.states = Some(n);
		self
	}

	/// Admit no state more than `d` steps from the initial one, ending with [`Error::Exceeded`]
	/// once a step reaches past them and every admitted state is checked, as [`Exceeded`]
	/// details. Like any check that stops, [`check`](Checker::check) then searches the admitted
	/// states again to build its trace.
	pub fn max_depth(mut self, d: usize) -> Self {
		self.bounds.depth = Some(d);
		self
	}
}

impl<'a, M: Machine, S> Checker<'a, M, S, Identity> {
	/// Match visited states by the key `f` maps each to, such as the state with its
	/// interchangeable peers sorted, so a search visits one state of each set sharing a key: a
	/// symmetry reduction. The search still steps the states themselves, so every trace is one
	/// the machine takes, and [`Stats::distinct`] counts keys.
	///
	/// The key stands in for the state everywhere a search tells states apart: keys are compared
	/// by `Eq`, or by [`fingerprint`](Checker::fingerprint), for which its `Hash` must feed every
	/// field its `Eq` compares; [`max_states`](Checker::max_states) counts keys; and
	/// [`max_depth`](Checker::max_depth) and [`Stats::depth`] measure the shortest path to any
	/// state with a key.
	///
	/// The keys must name a symmetry of the machine, which [audit](Checker::audit) can test: a state's
	/// [invariant](Machine::invariant), [quiet rule](Machine::quiet), and any
	/// [`find`](Checker::find) or [`cover`](Checker::cover) goal answer the same for every state sharing its key, and
	/// renaming a state into another with its key renames its [events](Machine::events), each
	/// enabled where its original is, into steps reaching states that share keys and break the
	/// same rules, by [`Step::rule`] or [`transition`](Machine::transition). So states sharing a key take as many steps into
	/// each other key, and refuse as many events. A key that merges states which are not
	/// symmetric leaves some reachable states unchecked.
	///
	/// ```
	/// use klaw::{Disabled, Machine, Step};
	///
	/// /// Three interchangeable workers, each counting to two.
	/// #[derive(Clone, Debug, PartialEq, Eq, Hash)]
	/// struct Pool([u8; 3]);
	///
	/// impl Machine for Pool {
	///     type Event = usize;
	///
	///     fn events(&self, out: &mut Vec<usize>) {
	///         out.extend(0..3);
	///     }
	///
	///     fn step(&self, worker: usize, cx: &mut Step<'_, Self>) -> Result<(), Disabled> {
	///         if self.0[worker] == 2 {
	///             return Err(Disabled);
	///         }
	///         cx.mutate().0[worker] += 1;
	///         Ok(())
	///     }
	///
	///     fn quiet(&self) -> Result<(), &'static str> {
	///         Ok(())
	///     }
	/// }
	///
	/// let stats = klaw::checker(Pool([0; 3])).check().unwrap().stats;
	/// assert_eq!(stats.distinct, 27);
	/// // Workers are interchangeable, so a state is the multiset of their counts.
	/// let sorted = |pool: &Pool| {
	///     let mut counts = pool.0;
	///     counts.sort();
	///     counts
	/// };
	/// let stats = klaw::checker(Pool([0; 3])).canonical(sorted).check().unwrap().stats;
	/// assert_eq!(stats.distinct, 10);
	/// ```
	///
	/// A symmetry may rename a state's fairness classes along with its parts, so
	/// [`live`](Checker::live) is not offered. A key that renames nothing is a
	/// [`quotient`](Checker::quotient), which it is offered for:
	///
	/// ```compile_fail,E0599
	/// # use klaw::{Disabled, Fair, Fairness, Machine, Step};
	/// # #[derive(Clone, PartialEq, Eq, Hash)]
	/// # struct Idle;
	/// # impl Machine for Idle {
	/// #     type Event = ();
	/// #     fn events(&self, _: &mut Vec<()>) {}
	/// #     fn step(&self, (): (), _: &mut Step<'_, Self>) -> Result<(), Disabled> {
	/// #         Err(Disabled)
	/// #     }
	/// # }
	/// # impl Fair for Idle {
	/// #     type Class = ();
	/// #     fn fairness(&self, (): &(), _: &Self, out: &mut Vec<Fairness>) {
	/// #         out.push(Fairness::Unfair);
	/// #     }
	/// # }
	/// let _ = klaw::checker(Idle).canonical(|_: &Idle| ()).live(&[]);
	/// ```
	///
	/// ```compile_fail,E0599
	/// # use klaw::{Disabled, Fair, Fairness, Machine, Step};
	/// # #[derive(Clone, PartialEq, Eq, Hash)]
	/// # struct Idle;
	/// # impl Machine for Idle {
	/// #     type Event = ();
	/// #     fn events(&self, _: &mut Vec<()>) {}
	/// #     fn step(&self, (): (), _: &mut Step<'_, Self>) -> Result<(), Disabled> {
	/// #         Err(Disabled)
	/// #     }
	/// # }
	/// # impl Fair for Idle {
	/// #     type Class = ();
	/// #     fn fairness(&self, (): &(), _: &Self, out: &mut Vec<Fairness>) {
	/// #         out.push(Fairness::Unfair);
	/// #     }
	/// # }
	/// let _ = klaw::checker(Idle).parallel().canonical(|_: &Idle| ()).live(&[]);
	/// ```
	pub fn canonical<F, K>(self, f: F) -> Checker<'a, M, S, Symmetry<F>>
	where
		F: Fn(&M) -> K,
		K: Clone + Eq + Hash,
	{
		Checker {
			init: self.init,
			audit: self.audit,
			fingerprint: self.fingerprint,
			bounds: self.bounds,
			searches: self.searches,
			goals: self.goals,
			shared: self.shared,
			progress: self.progress,
			canonical: Symmetry(f),
		}
	}

	/// Match visited states by the key `f` maps each to, dropping what no behavior reads, such as
	/// how far a clock is past its last deadline, so a search visits one state of each set sharing
	/// a key. Unlike [`canonical`](Checker::canonical), [`live`](Checker::live) and
	/// [`properties`](Checker::properties) take it too. The
	/// key stands in for the state as it does there, and every trace is one the machine takes.
	///
	/// The keys must be a bisimulation, which [audit](Checker::audit) can test: states sharing
	/// one answer the same for the [invariant](Machine::invariant), the
	/// [quiet rule](Machine::quiet), every goal, and every [`Property`], and step into states
	/// sharing keys with the same [step rule](Machine::transition) verdicts, the same
	/// [fairness](Fair::fairness), classes included, and the same
	/// [`cover_step`](Checker::cover_step), [`find_step`](Checker::find_step), and
	/// [`steps_settle`](Property::steps_settle) answers. A step between two states sharing a key
	/// is still a step, which every state sharing it must take, not a stutter: only a step back
	/// into an equal state is. A key that merges states which behave differently leaves some
	/// behaviors unchecked.
	///
	/// States sharing a key may still take a different number of steps alike, refuse a different
	/// number of events, or stutter where another refuses, so [`Stats::generated`] and
	/// [`Stats::refused`] count those of whichever state sharing each key the search expands,
	/// which on [several threads](Checker::threads) may differ from run to run.
	///
	/// A lasso's [cycle](Violation::cycle) returns to the key it left, not always to an equal
	/// state. From there the machine can take steps between the same keys and classes again,
	/// forever, though by events that may differ.
	///
	/// ```
	/// use klaw::{Disabled, Fair, Fairness, Machine, Property, Step};
	///
	/// /// A clock that never stops, and a timer it fires at 3.
	/// #[derive(Clone, Debug, PartialEq, Eq, Hash)]
	/// struct Timer {
	///     now: u64,
	///     fired: bool,
	/// }
	///
	/// #[derive(Clone, Debug)]
	/// enum Event {
	///     Tick,
	///     Fire,
	/// }
	///
	/// impl Machine for Timer {
	///     type Event = Event;
	///
	///     fn events(&self, out: &mut Vec<Event>) {
	///         out.extend([Event::Tick, Event::Fire]);
	///     }
	///
	///     fn step(&self, event: Event, cx: &mut Step<'_, Self>) -> Result<(), Disabled> {
	///         match event {
	///             Event::Tick => cx.mutate().now += 1,
	///             Event::Fire if self.now >= 3 && !self.fired => cx.mutate().fired = true,
	///             Event::Fire => return Err(Disabled),
	///         }
	///         Ok(())
	///     }
	/// }
	///
	/// impl Fair for Timer {
	///     type Class = &'static str;
	///
	///     fn fairness(&self, event: &Event, _: &Self, out: &mut Vec<Fairness<&'static str>>) {
	///         out.push(match event {
	///             Event::Tick => Fairness::Weak("tick"),
	///             Event::Fire => Fairness::Weak("fire"),
	///         });
	///     }
	/// }
	///
	/// // Past the deadline, no step or rule reads how late it is.
	/// let timer = || {
	///     let init = Timer { now: 0, fired: false };
	///     klaw::checker(init).quotient(|t: &Timer| (t.now.min(3), t.fired))
	/// };
	/// let fires = Property::eventually("Fires", |t: &Timer| t.fired);
	/// // The clock's states never end, so bound the audit, which visits every one.
	/// let stats = timer().audit_limit(100).live(&[fires]).unwrap().stats;
	/// assert_eq!(stats.distinct, 5);
	///
	/// // The clock ticks on past the deadline, though the key stays the same.
	/// let stops = Property::steps_settle("Stops", |a: &Timer, b| a.now == b.now);
	/// assert!(timer().live(&[stops]).is_err());
	/// ```
	pub fn quotient<F, K>(self, f: F) -> Checker<'a, M, S, Quotient<F>>
	where
		F: Fn(&M) -> K,
		K: Clone + Eq + Hash,
	{
		Checker {
			init: self.init,
			audit: self.audit,
			fingerprint: self.fingerprint,
			bounds: self.bounds,
			searches: self.searches,
			goals: self.goals,
			shared: self.shared,
			progress: self.progress,
			canonical: Quotient(f),
		}
	}
}

impl<'a, M: Machine + Send + Sync, S, C> Checker<'a, M, S, C> {
	/// Search on as many threads as the host runs at once
	/// ([`available_parallelism`](std::thread::available_parallelism), or one where that is
	/// unknown, as on WASM), as [`threads`](Checker::threads) does.
	///
	/// ```
	/// # use klaw::{Disabled, Fair, Fairness, Machine, Step};
	/// # #[derive(Clone, Debug, PartialEq, Eq, Hash)]
	/// # struct Idle;
	/// # impl Machine for Idle {
	/// #     type Event = ();
	/// #     fn events(&self, _: &mut Vec<()>) {}
	/// #     fn step(&self, (): (), _: &mut Step<'_, Self>) -> Result<(), Disabled> {
	/// #         Err(Disabled)
	/// #     }
	/// #     fn quiet(&self) -> Result<(), &'static str> {
	/// #         Ok(())
	/// #     }
	/// # }
	/// # impl Fair for Idle {
	/// #     type Class = ();
	/// #     fn fairness(&self, (): &(), _: &Self, out: &mut Vec<Fairness>) {
	/// #         out.push(Fairness::Unfair);
	/// #     }
	/// # }
	/// klaw::checker(Idle).parallel().check().unwrap();
	/// let idle = klaw::Property::settles("Idle", |_: &Idle| true);
	/// klaw::checker(Idle).parallel().live(&[idle]).unwrap();
	/// ```
	///
	/// # Panics
	///
	/// As [`threads`](Checker::threads).
	pub fn parallel(self) -> Checker<'a, M, Parallel, C> {
		self.threads(std::thread::available_parallelism().unwrap_or(NonZeroUsize::MIN))
	}

	/// Search on `n` threads, running [`check`](Checker::check), [`find`](Checker::find), and,
	/// unless [`canonical`](Checker::canonical), [`live`](Checker::live) and
	/// [`properties`](Checker::properties).
	///
	/// The search expands each level of states on every thread at once, then the next. It
	/// visits the same states and reports the same verdict, trace, and counts as one thread
	/// does, except that a passing search's [`Stats::queue`] counts the largest level, and that
	/// under a [`quotient`](Checker::quotient) its [`Stats::generated`] and [`Stats::refused`]
	/// count the steps of whichever state sharing each key a thread reached first. A
	/// [`check`](Checker::check) keeps no way into any state, and once it stops it searches again
	/// to there, on these threads, to build the trace, as does reading a [`Report`]'s witnesses. A
	/// [`find`](Checker::find) keeps them as it goes, so it never searches twice. Where the model
	/// panics, one thread searches that level again to name the events. The machine must be
	/// `Send + Sync`, a [`find`](Checker::find) or [`cover`](Checker::cover) goal and a
	/// [`canonical`](Checker::canonical) or [`quotient`](Checker::quotient) closure `Sync`, and its keys
	/// and a [`Fair::Class`] `Send`. The threads get Rust's default
	/// stack size, which `RUST_MIN_STACK` raises for a machine that recurses deeply.
	///
	/// ```
	/// # use klaw::{Disabled, Fair, Fairness, Machine, Step};
	/// # #[derive(Clone, Debug, PartialEq, Eq, Hash)]
	/// # struct Idle;
	/// # impl Machine for Idle {
	/// #     type Event = ();
	/// #     fn events(&self, _: &mut Vec<()>) {}
	/// #     fn step(&self, (): (), _: &mut Step<'_, Self>) -> Result<(), Disabled> {
	/// #         Err(Disabled)
	/// #     }
	/// #     fn quiet(&self) -> Result<(), &'static str> {
	/// #         Ok(())
	/// #     }
	/// # }
	/// # impl Fair for Idle {
	/// #     type Class = ();
	/// #     fn fairness(&self, (): &(), _: &Self, out: &mut Vec<Fairness>) {
	/// #         out.push(Fairness::Unfair);
	/// #     }
	/// # }
	/// let threads = std::num::NonZeroUsize::new(4).unwrap();
	/// klaw::checker(Idle).threads(threads).check().unwrap();
	/// let idle = klaw::Property::settles("Idle", |_: &Idle| true);
	/// klaw::checker(Idle).threads(threads).live(&[idle]).unwrap();
	/// ```
	///
	/// # Panics
	///
	/// If [`cover`](Checker::cover) or its variants already registered a goal, which the
	/// threads could not share unless it were `Sync`. Register goals after this call. Or if
	/// [`on_progress`](Checker::on_progress) registered a callback, which only a search on one
	/// thread calls.
	///
	/// If `n` is more than one on WASM without the `atomics` target feature, which has no threads.
	pub fn threads(self, n: NonZeroUsize) -> Checker<'a, M, Parallel, C> {
		assert!(
			self.goals.is_empty() && self.shared.is_empty(),
			"call `.parallel()` or `.threads()` before registering `.cover*()` goals, as in \
			 `.parallel().cover(...)`"
		);
		assert!(
			!self.progress.is_set(),
			"a search on several threads does not call `.on_progress()`: search on one thread"
		);
		#[cfg(all(target_family = "wasm", not(target_feature = "atomics")))]
		assert!(
			n.get() == 1,
			"this WASM target cannot start threads: check on one, as `.parallel()` does here, not {n}"
		);
		Checker {
			init: self.init,
			audit: self.audit,
			fingerprint: self.fingerprint,
			bounds: self.bounds,
			searches: Parallel {
				threads: n,
				spread: SPREAD,
			},
			goals: self.goals,
			shared: self.shared,
			progress: self.progress,
			canonical: self.canonical,
		}
	}
}

impl<M: Machine, S, C> Checker<'_, M, S, C> {
	fn run<D: Mode>(&self, mode: D) -> Run<'_, M, C, D> {
		Run {
			init: &self.init,
			bounds: self.bounds,
			canonical: &self.canonical,
			mode,
		}
	}
}

impl<'a, M: Machine, C> Checker<'a, M, Full, C> {
	/// Call `f` as the search runs: before it expands each level of states, and each 4096 states.
	/// Once `f` breaks it is not called again, and the search ends with [`Error::Exceeded`] by
	/// [`Bound::Stopped`], unless it has already found a broken rule, which it reports once it is
	/// done with the level. klaw reads no clock, so bound a search's time here:
	///
	/// ```
	/// # use klaw::{Disabled, Machine, Step};
	/// use std::ops::ControlFlow;
	/// use std::time::{Duration, Instant};
	///
	/// /// A counter that never stops.
	/// #[derive(Clone, Debug, PartialEq, Eq, Hash)]
	/// struct Counter(u64);
	///
	/// impl Machine for Counter {
	///     type Event = ();
	///
	///     fn events(&self, out: &mut Vec<()>) {
	///         out.push(());
	///     }
	///
	///     fn step(&self, (): (), cx: &mut Step<'_, Self>) -> Result<(), Disabled> {
	///         cx.mutate().0 += 1;
	///         Ok(())
	///     }
	/// }
	///
	/// let deadline = Instant::now() + Duration::from_millis(1);
	/// let search = klaw::checker(Counter(0)).on_progress(|_| match Instant::now() < deadline {
	///     true => ControlFlow::Continue(()),
	///     false => ControlFlow::Break(()),
	/// });
	/// let Err(klaw::Error::Exceeded(exceeded)) = search.check() else { panic!() };
	/// assert_eq!(exceeded.bound, klaw::Bound::Stopped);
	/// ```
	///
	/// A search on one thread alone calls it, also before each later [`SearchPhase`]. An
	/// [audit](Checker::audit), which runs first, does not, nor does a [`Report`] replaying its
	/// witnesses. The later of two callbacks wins.
	pub fn on_progress(mut self, f: impl FnMut(&Progress<'_>) -> ControlFlow<()> + 'a) -> Self {
		self.progress = Hook::new(f);
		self
	}
}

impl<M: Machine, C: Canonical<M>> Checker<'_, M, Full, C> {
	fn safety(
		&self,
		observe: Option<impl Fn(&Offer<'_, M>, usize)>,
		progress: &mut Hook<'_>,
	) -> Result<Stats, Error<Trace<M>>> {
		matching!(self.fingerprint, K => self.run(Check).check::<K>(observe, progress))
	}

	/// A shortest path to a state `goal` holds in; `None` once every reachable state is visited
	/// without one, or [`Exceeded`] once a set bound stops the search first. A witness: TLC's
	/// expected-to-fail invariant. Rules broken on the way are ignored. A
	/// [`canonical`](Checker::canonical) or [`quotient`](Checker::quotient) search needs a goal
	/// that answers the same for every state sharing a key.
	///
	/// # Panics
	///
	/// If [`step`](Machine::step) acts on an event it refuses, or if the replay
	/// ends somewhere else because [`events`](Machine::events) or `step` is not deterministic.
	/// If the model or `goal` panics, as for [`check`](Checker::check). If
	/// [`cover`](Checker::cover) or its variants registered a goal, which this would not check.
	pub fn find(self, goal: impl Fn(&M) -> bool) -> Result<Option<Trace<M>>, Box<Exceeded<Trace<M>>>> {
		self.seek(state(goal))
	}

	/// As [`find`](Checker::find), for a state where no event is enabled, whether or not
	/// [`quiet`](Machine::quiet) accepts it.
	pub fn find_quiet(self, goal: impl Fn(&M) -> bool) -> Result<Option<Trace<M>>, Box<Exceeded<Trace<M>>>> {
		self.seek(quiet(goal))
	}

	/// As [`find`](Checker::find), for an enabled step, given the state it leaves, its event,
	/// and the state it reaches, whose trace ends with that event. Steps into already visited
	/// states count. The last step may pass a bound, as one breaking the
	/// [step rule](Machine::transition) may.
	pub fn find_step(
		self,
		goal: impl Fn(&M, &M::Event, &M) -> bool,
	) -> Result<Option<Trace<M>>, Box<Exceeded<Trace<M>>>> {
		self.seek(step(goal))
	}

	fn seek(mut self, goal: impl Fn(&Offer<'_, M>) -> bool) -> Result<Option<Trace<M>>, Box<Exceeded<Trace<M>>>> {
		self.goalless();
		self.validate(false, &[("find", Box::new(&goal))], None);
		let mut nodes = Vec::new();
		let mut progress = std::mem::take(&mut self.progress);
		let run = self.run(Find);
		let goal = Some(|offer: &Offer<'_, M>, _, _| goal(offer));
		let found = matching!(self.fingerprint, K => {
			run.search(goal, &mut Visited::<C::Key, K>::default(), &mut nodes, &mut progress)
		});
		run.witness(&nodes, found)
	}
}

impl<M: Machine, S, C> Checker<'_, M, S, C> {
	/// Refuse to drop registered goals silently.
	fn goalless(&self) {
		assert!(
			self.goals.is_empty() && self.shared.is_empty(),
			"`.find*()` does not check registered `.cover*()` goals: run it on a checker without \
			 them, or end this one with `.check()`"
		);
	}
}

impl<M, C> Checker<'_, M, Parallel, C>
where
	M: Machine + Send + Sync,
	C: Canonical<M> + Sync,
	C::Key: Send,
{
	fn safety(
		&self,
		observe: impl Fn(&Offer<'_, M>, usize, Option<u32>) + Sync,
		steps: impl Fn(bool) -> bool,
	) -> Result<Stats, Error<Trace<M>>> {
		matching!(self.fingerprint, K => self.run(Check).check_parallel::<K>(self.searches, observe, steps))
	}

	/// As [`find`](Checker::find) on one thread, on the [threads](Checker::threads) set.
	///
	/// # Panics
	///
	/// As on one thread.
	pub fn find(self, goal: impl Fn(&M) -> bool + Sync) -> Result<Option<Trace<M>>, Box<Exceeded<Trace<M>>>> {
		self.seek(state(goal))
	}

	/// As [`find`](Checker::find) on several threads, for a state where no event is enabled.
	pub fn find_quiet(self, goal: impl Fn(&M) -> bool + Sync) -> Result<Option<Trace<M>>, Box<Exceeded<Trace<M>>>> {
		self.seek(quiet(goal))
	}

	/// As [`find`](Checker::find) on several threads, for an enabled step, as on one thread.
	pub fn find_step(
		self,
		goal: impl Fn(&M, &M::Event, &M) -> bool + Sync,
	) -> Result<Option<Trace<M>>, Box<Exceeded<Trace<M>>>> {
		self.seek(step(goal))
	}

	fn seek(self, goal: impl Fn(&Offer<'_, M>) -> bool + Sync) -> Result<Option<Trace<M>>, Box<Exceeded<Trace<M>>>> {
		self.goalless();
		self.validate(false, &[("find", Box::new(&goal))], None);
		let mut nodes = Vec::new();
		let run = self.run(Find);
		let goal = |offer: &Offer<'_, M>, _, _| goal(offer);
		let found = matching!(self.fingerprint, K => run.record::<K>(self.searches, &goal, |_| false, &mut nodes));
		run.witness(&nodes, found)
	}
}

/// What a search is for, which decides whether rules are checked and what stops it early.
trait Mode: Copy {
	/// What stopped the search at a state.
	type Hit: Copy + PartialEq + fmt::Debug + Send;

	/// What a rule stops the search with, if checked and broken.
	fn rule(self, kind: ViolationKind, rule: impl FnOnce() -> Result<(), &'static str>) -> Option<Self::Hit>;

	/// What a goal that holds stops the search with, if it does.
	fn found(self) -> Option<Self::Hit>;
}

/// Check every rule, stopping at a broken one; goals only observe.
#[derive(Clone, Copy)]
struct Check;

/// Stop where a goal holds, checking no rule.
#[derive(Clone, Copy)]
struct Find;

impl Mode for Check {
	/// The rule broken.
	type Hit = Breach;

	#[inline]
	fn rule(self, kind: ViolationKind, rule: impl FnOnce() -> Result<(), &'static str>) -> Option<Breach> {
		rule().err().map(|rule| Breach { rule, kind })
	}

	fn found(self) -> Option<Breach> {
		None
	}
}

impl Mode for Find {
	type Hit = ();

	#[inline]
	fn rule(self, _: ViolationKind, _: impl FnOnce() -> Result<(), &'static str>) -> Option<()> {
		None
	}

	fn found(self) -> Option<()> {
		Some(())
	}
}

/// What every pass of one search shares, on one thread or several.
struct Run<'a, M, C, D> {
	init: &'a M,
	bounds: Bounds,
	canonical: &'a C,
	mode: D,
}

impl<M, C, D: Copy> Copy for Run<'_, M, C, D> {}

impl<M, C, D: Copy> Clone for Run<'_, M, C, D> {
	fn clone(&self) -> Self {
		*self
	}
}

impl<M, C, D> Run<'_, M, C, D> {
	/// The same search again, stopping at `limit`.
	fn until(self, limit: ReplayLimit) -> Self {
		let bounds = Bounds {
			replay: Some(limit),
			..self.bounds
		};
		Self { bounds, ..self }
	}
}

impl<M: Machine, C: Canonical<M>> Run<'_, M, C, Check> {
	/// Search, giving `observe`, unless `None`, each state or step offered and the events to there.
	/// Only the first search is told to stop by `progress`: the second goes as far as that did,
	/// so a callback reading a clock cannot part them.
	fn check<K: Matching<C::Key>>(
		self,
		observe: Option<impl Fn(&Offer<'_, M>, usize)>,
		progress: &mut Hook<'_>,
	) -> Result<Stats, Error<Trace<M>>> {
		let goal = observe.as_ref().map(|observe| {
			move |offer: &Offer<'_, M>, depth, _| {
				observe(offer, depth);
				false
			}
		});
		// The visited set is a temporary, so it and the frontier are freed before a replay
		// allocates its own.
		let first = std::panic::catch_unwind(AssertUnwindSafe(|| {
			self.search(goal, &mut Visited::<C::Key, K>::default(), &mut (), progress)
		}));
		let first = first.unwrap_or_else(|payload| {
			if progress.panicked() {
				// Not the model, so no events led to it.
				std::panic::resume_unwind(payload);
			}
			// The model panicked, so search again keeping each state's way in, to name the events
			// to where it does. A search that now passes the panic is not deterministic.
			self.search(
				goal,
				&mut Visited::<C::Key, K>::default(),
				&mut Vec::new(),
				&mut Hook::default(),
			);
			std::panic::resume_unwind(payload)
		});
		// The search is deterministic, so a second one ends at the same verdict and depth, and
		// keeping each state's way in costs only the states up to there.
		let (stats, limit) = match &first {
			Search::Done(stats) => return Ok(*stats),
			Search::Exceeded(Bound::Stopped, stats, _, end) => (stats, ReplayLimit::Stopped(end.index)),
			Search::Hit(_, stats, _) | Search::Exceeded(_, stats, _, _) => (stats, ReplayLimit::Verdict(stats.depth)),
		};
		// The verdict stands, so what this answers changes nothing.
		progress.tell(*stats, SearchPhase::Replay);
		let mut nodes = Vec::new();
		let replay = self.until(limit).search(
			Some(|_: &Offer<'_, M>, _, _| false),
			&mut Visited::<C::Key, K>::default(),
			&mut nodes,
			&mut Hook::default(),
		);
		assert!(
			replay.same(&first),
			"a second search reached a different verdict: `events` or `step` is not deterministic"
		);
		self.verdict(&nodes, replay)
	}

	/// A search's verdict, its trace replayed along `nodes`.
	fn verdict(self, nodes: &[Node], search: Search<M, Breach>) -> Result<Stats, Error<Trace<M>>> {
		match search {
			Search::Done(stats) => Ok(stats),
			Search::Hit(breach, stats, end) => Err(Error::Violation(Box::new(
				breach.violation(trace(self.init, nodes, end), Some(stats)),
			))),
			Search::Exceeded(bound, stats, levels, end) => Err(Error::Exceeded(Box::new(Exceeded {
				bound,
				stats,
				levels,
				trace: trace(self.init, nodes, end),
			}))),
		}
	}
}

impl<M: Machine, C: Canonical<M>> Run<'_, M, C, Find> {
	/// What [`find`](Checker::find) reports of a search, its trace replayed along `nodes`.
	fn witness(self, nodes: &[Node], search: Search<M, ()>) -> Result<Option<Trace<M>>, Box<Exceeded<Trace<M>>>> {
		match search {
			Search::Done(_) => Ok(None),
			Search::Hit((), _, end) => Ok(Some(trace(self.init, nodes, end))),
			Search::Exceeded(bound, stats, levels, end) => Err(Box::new(Exceeded {
				bound,
				stats,
				levels,
				trace: trace(self.init, nodes, end),
			})),
		}
	}
}

impl<M, C> Run<'_, M, C, Check>
where
	M: Machine + Send + Sync,
	C: Canonical<M> + Sync,
	C::Key: Send,
{
	/// Search keeping no way into any state, then, if that stops, again keeping them, to where
	/// one thread reaches the verdict. `observe` is given each state or step offered, the events
	/// to there, and in the second the index of the state it is in or leaves. `steps` says, before
	/// each level, whether it must be given that level's steps, in the second search if `true`.
	fn check_parallel<K>(
		self,
		workers: Parallel,
		observe: impl Fn(&Offer<'_, M>, usize, Option<u32>) + Sync,
		steps: impl Fn(bool) -> bool,
	) -> Result<Stats, Error<Trace<M>>>
	where
		K: Matching<C::Key>,
		K::Small: Send,
		K::Shard: Send,
	{
		let stop = match self.pass::<K>(workers, &|offer, depth| observe(offer, depth, None), || steps(false)) {
			Pass::Done(stats) => return Ok(stats),
			Pass::Stopped(stop) => stop,
		};
		// Observe again, as one thread may reach an observer's panic before the verdict.
		let goal = |offer: &Offer<'_, M>, depth, index| {
			observe(offer, depth, Some(index));
			false
		};
		let mut nodes = Vec::new();
		// One thread reaches it by the level after the one that stopped: past the state bound, it
		// still expands the states it admitted, a level deeper, for their quiet rule.
		let run = match stop.observing {
			// One thread may not have observed there, and so go on.
			true => self,
			false => self.until(ReplayLimit::Verdict(stop.level + 1)),
		};
		// The first search finished every level before the one it stopped in, so each state a step
		// out of them reaches is within the bounds and keeps the invariant.
		let unchecked = |depth| depth >= stop.level && steps(true);
		let replay = run.record::<K>(workers, &goal, unchecked, &mut nodes);
		if let Search::Done(stats) = replay {
			if stop.observing {
				return Ok(stats);
			}
			if let Some(panic) = stop.panic {
				std::panic::resume_unwind(panic);
			}
			panic!(
				"a second search found no verdict where the first stopped: `events` or `step` is not \
				 deterministic, `Hash` skips a field `Eq` compares under `fingerprint`, or states \
				 sharing a key behave differently"
			);
		}
		self.verdict(&nodes, replay)
	}
}

/// A level about to be expanded, every state above it checked without a verdict.
struct Level<M: Machine> {
	/// Its states, whose indices run up to the count of those distinct.
	queue: VecDeque<M>,
	/// The counts so far, its states among the distinct.
	stats: Stats,
	/// The states admitted at each depth, through this one.
	levels: Vec<usize>,
	/// The first bound passed, the depth of the level that passed it, and the step past it.
	passed: Option<(Bound, usize, End<M>)>,
}

/// How a search ended, at the state its trace ends at.
enum Search<M: Machine, H> {
	/// Every reachable state visited.
	Done(Stats),
	/// A rule broken or a goal met, as the [`Mode`] says, with what the search covered until then.
	Hit(H, Stats, End<M>),
	/// A bound passed, with the states admitted at each depth.
	Exceeded(Bound, Stats, Vec<usize>, End<M>),
}

impl<M: Machine, H: PartialEq> Search<M, H> {
	/// Whether a second search ended as this one did; the last event, which need not be
	/// `Eq`, is not compared.
	fn same(&self, other: &Self) -> bool {
		match (self, other) {
			(Self::Hit(hit, stats, end), Self::Hit(other_hit, other_stats, other_end)) => {
				hit == other_hit && stats == other_stats && end.same(other_end)
			}
			(
				Self::Exceeded(bound, stats, levels, end),
				Self::Exceeded(other_bound, other_stats, other_levels, other_end),
			) => bound == other_bound && stats == other_stats && levels == other_levels && end.same(other_end),
			_ => false,
		}
	}
}

/// Where a trace ends: visited state `index`, which is `state`, then a step by `last` if any.
struct End<M: Machine> {
	index: u32,
	state: M,
	last: Option<M::Event>,
}

impl<M: Machine> End<M> {
	fn same(&self, other: &Self) -> bool {
		self.index == other.index && self.state == other.state && self.last.is_some() == other.last.is_some()
	}
}

/// A visited state's way in: its parent's index, and the position in the parent's
/// [`events`](Machine::events) of the event from there, so it holds no event.
#[derive(Clone, Copy)]
struct Node {
	parent: u32,
	event: u32,
}

/// What a search keeps of each visited state's way in.
trait Tree {
	/// The next state visited was reached from state `parent` by its `event`th event.
	fn add(&mut self, parent: u32, event: u32);

	/// Panic again with `payload`, which the model panicked with evaluating `at`, naming the
	/// events to there if kept.
	fn blame<M: Machine>(&self, init: &M, at: &At, payload: panic::Payload) -> !;
}

/// Nothing, for a search that builds no trace unless it stops.
impl Tree for () {
	fn add(&mut self, _: u32, _: u32) {}

	fn blame<M: Machine>(&self, _: &M, _: &At, payload: panic::Payload) -> ! {
		std::panic::resume_unwind(payload)
	}
}

/// Each state's [`Node`], indexed in visiting order; the initial state is its own parent.
impl Tree for Vec<Node> {
	fn add(&mut self, parent: u32, event: u32) {
		self.push(Node { parent, event });
	}

	fn blame<M: Machine>(&self, init: &M, at: &At, payload: panic::Payload) -> ! {
		// Replaying steps the model already took; one that now panics is not deterministic, so
		// only the first panic is resumed.
		let replayed = std::panic::catch_unwind(AssertUnwindSafe(|| {
			let (events, state) = path(init, self, at.index.get());
			let event = at.event.get().map(|position| {
				let mut offered = Vec::new();
				state.events(&mut offered);
				offered.swap_remove(position as usize)
			});
			let event = event.as_ref().map(|event| event as &dyn fmt::Debug);
			panic::context(at.what.get().name(), &events, event)
		}));
		match replayed {
			Ok(context) => panic::repanic(payload, context),
			Err(_) => std::panic::resume_unwind(payload),
		}
	}
}

/// What a search keeps of the states it visits beyond each one's way in, telling them apart
/// by `K` matching their keys, `Q`s.
trait Record<M: Machine, Q, K: Matching<Q>> {
	/// What it knows a visited state by.
	type Id;

	/// Mark the state keyed `key`, whose probe is `probe`, visited as state `index`: `Ok` if
	/// it is new, or else `Err` of the one already visited.
	fn visit(&mut self, key: &Q, probe: K::Probe, index: u32) -> Result<Self::Id, Self::Id>;

	/// The state keyed `key`, whose probe is `probe`, if visited, marking nothing.
	fn seen(&self, key: &Q, probe: K::Probe) -> Option<Self::Id>;

	/// The next state in index order is about to be expanded.
	fn expand(&mut self, state: &M);

	/// Whether a step of the state being expanded, `state`, into the visited `next`, known by
	/// `to`, leads back to an equal state, so that it goes unrecorded; as does every step where
	/// nothing reads them.
	fn stutters(&self, _state: &M, _next: &M, _to: &Self::Id) -> bool {
		true
	}

	/// A step of the state being expanded, `state`, by `event` into the visited `next`, known
	/// by `to`, that is no [stutter](Record::stutters).
	fn step(&mut self, state: &M, event: &M::Event, next: &M, to: Self::Id);
}

impl<M: Machine, Q, K: Matching<Q>> Record<M, Q, K> for Visited<Q, K> {
	type Id = ();

	fn visit(&mut self, key: &Q, probe: K::Probe, _: u32) -> Result<(), ()> {
		if self.insert(key, probe) { Ok(()) } else { Err(()) }
	}

	fn seen(&self, key: &Q, probe: K::Probe) -> Option<()> {
		self.contains(key, probe).then_some(())
	}

	fn expand(&mut self, _: &M) {}

	fn step(&mut self, _: &M, _: &M::Event, _: &M, (): ()) {}
}

/// What a search is evaluating: `what` of state `index`, or of its step by its `event`th event.
/// Each is set apart, since a search sets them on every step.
struct At {
	what: Cell<What>,
	index: Cell<u32>,
	event: Cell<Option<u32>>,
}

impl At {
	fn state(&self, index: u32, event: Option<u32>) {
		self.index.set(index);
		self.event.set(event);
	}
}

/// The model's code a search runs.
#[derive(Clone, Copy)]
enum What {
	Invariant,
	/// The state's own `Hash` or `Eq`.
	Matching,
	Canonical,
	Quotient,
	Property,
	Events,
	Step,
	Transition,
	Fairness,
	Goal,
	Quiet,
	Progress,
}

impl What {
	/// What a search keyed by `C` evaluates to match a state.
	fn keying<M, C: Canonical<M>>() -> Self {
		match (C::REDUCED, C::BISIMILAR) {
			(true, true) => Self::Quotient,
			(true, false) => Self::Canonical,
			(false, _) => Self::Matching,
		}
	}

	fn name(self) -> &'static str {
		match self {
			Self::Invariant => "`invariant`",
			Self::Matching => panic::MATCHING,
			Self::Canonical => "the canonical key",
			Self::Quotient => "the quotient key",
			Self::Property => "a property",
			Self::Events => "`events`",
			Self::Step => "`step`",
			Self::Transition => "`transition`",
			Self::Fairness => "`fairness` or a property",
			Self::Goal => "a goal",
			Self::Quiet => "`quiet`",
			Self::Progress => "`on_progress`",
		}
	}
}

impl<M: Machine, C: Canonical<M>, D: Mode> Run<'_, M, C, D> {
	/// Visit every reachable state until the [`Mode`] stops the search, matching states by
	/// their canonical keys, and keeping each state's way in in `tree`. `goal` is given each state
	/// or step offered, the events to there, and the index of the state it is in or leaves; `None`
	/// spares offering any. `progress` is told how far it is, and may stop it.
	///
	/// If the model panics, panic again naming the events to where it did, if `tree` keeps them.
	fn search<K: Matching<C::Key>>(
		self,
		goal: Option<impl FnMut(&Offer<'_, M>, usize, u32) -> bool>,
		record: &mut impl Record<M, C::Key, K>,
		tree: &mut impl Tree,
		progress: &mut Hook<'_>,
	) -> Search<M, D::Hit> {
		self.blame(tree, |tree, at| match self.start(record, tree, at) {
			Ok(level) => self.explore(level, goal, record, tree, at, progress),
			Err(search) => search,
		})
	}

	/// Run `search`, which records in an [`At`] what it evaluates, naming the events to there if
	/// it panics and `tree` keeps them.
	fn blame<T, W: Tree>(self, tree: &mut W, search: impl FnOnce(&mut W, &At) -> T) -> T {
		let at = At {
			what: Cell::new(What::Invariant),
			index: Cell::new(0),
			event: Cell::new(None),
		};
		// The search is abandoned once the model panics, so nothing half-updated is observed.
		match std::panic::catch_unwind(AssertUnwindSafe(|| search(tree, &at))) {
			Ok(result) => result,
			Err(payload) => tree.blame(self.init, &at, payload),
		}
	}

	/// Visit the initial state, or `Err` of the verdict if it needs no expanding.
	fn start<K: Matching<C::Key>>(
		self,
		record: &mut impl Record<M, C::Key, K>,
		tree: &mut impl Tree,
		at: &At,
	) -> Result<Level<M>, Search<M, D::Hit>> {
		let Self { init, bounds, .. } = self;
		let root = || End {
			index: 0,
			state: init.clone(),
			last: None,
		};
		// The initial state is past this bound, so none of its rules or goals are checked.
		if let Some(bound) = bounds.full(0) {
			let empty = Stats {
				distinct: 0,
				queue: 0,
				..Stats::START
			};
			return Err(Search::Exceeded(bound, empty, vec![0], root()));
		}
		if let Some(hit) = self.mode.rule(ViolationKind::Invariant, || init.invariant()) {
			return Err(Search::Hit(hit, Stats::START, root()));
		}
		at.what.set(What::keying::<M, C>());
		let key = self.canonical.key(init);
		let _ = record.visit(&key, K::probe(Engine::detect(), &key), 0);
		tree.add(0, 0);
		Ok(Level {
			queue: VecDeque::from([init.clone()]),
			stats: Stats::START,
			levels: vec![1],
			passed: None,
		})
	}

	/// Search on from a whole `level`, recording in `at` what it evaluates.
	fn explore<K: Matching<C::Key>>(
		self,
		level: Level<M>,
		mut goal: Option<impl FnMut(&Offer<'_, M>, usize, u32) -> bool>,
		record: &mut impl Record<M, C::Key, K>,
		tree: &mut impl Tree,
		at: &At,
		progress: &mut Hook<'_>,
	) -> Search<M, D::Hit> {
		let Self {
			bounds,
			canonical,
			mode,
			..
		} = self;
		let mark = |what| at.what.set(what);
		// Whether a check offers each step once its next state is known to keep the invariant.
		let observed = goal.is_some() && mode.found().is_none();
		let mut ask = |offer: &Offer<'_, M>, depth, index| match &mut goal {
			Some(goal) => {
				mark(What::Goal);
				goal(offer, depth, index)
			}
			None => false,
		};
		let keying = What::keying::<M, C>();
		let engine = Engine::detect();
		let Level {
			mut queue,
			mut stats,
			// The states admitted at each depth up to the one being expanded, each counted once its
			// level's first state is expanded, so every state of the level above was.
			mut levels,
			// The first bound passed and the depth of the level that passed it, reported once every
			// admitted state is checked without a verdict. A step out of a deeper level breaking a
			// rule is ignored, since a state left out may break one with a shorter trace.
			mut passed,
		} = level;
		let mut events = Vec::new();
		// What a step builds its next state in, taken once that state is admitted.
		let mut spare = None;
		// The states to expand have the indices from here on: only a state that breaks an invariant
		// is left out, and nothing is admitted after it.
		let mut expanded = stats.distinct - queue.len();
		// The index of the first state a level deeper than the one being expanded.
		let mut level_end = stats.distinct;
		// A rule broken by a step out of this level, reported once the level's quiet states and
		// goals, whose traces are a step shorter, are checked.
		let mut deeper: Option<(D::Hit, End<M>)> = None;
		// The state to call `progress` or stop before expanding, past every one if neither, so a
		// search without a callback pays one comparison a state.
		let mut due = match bounds.replay {
			Some(ReplayLimit::Stopped(index)) => index as usize,
			_ => progress.now(expanded),
		};
		while let Some(state) = queue.pop_front() {
			// Admitting a state checked that its index fits.
			let index = expanded as u32;
			if expanded == level_end {
				if let Some((hit, end)) = deeper {
					return Search::Hit(hit, stats, end);
				}
				if bounds.replay == Some(ReplayLimit::Verdict(stats.depth)) {
					// A second search that would go deeper than the first went another way.
					return Search::Done(stats);
				}
				stats.depth += 1;
				levels.push(stats.distinct - level_end);
				level_end = stats.distinct;
				due = progress.now(expanded).min(due);
			}
			at.state(index, None);
			if expanded == due {
				mark(What::Progress);
				let stops = bounds.replay.is_some() || progress.explore(stats, &levels);
				// A rule already broken is reported once the level is done, as if never told to stop.
				if stops && deeper.is_none() {
					// Cloned, as moving it would cost every state a check of whether it was.
					let end = Offer::State {
						state: &state,
						quiet: false,
					}
					.end(index);
					// In place of any bound passed in this level, as less is now known.
					passed = Some((Bound::Stopped, stats.depth, end));
					break;
				}
				due = progress.due(expanded, POLL);
			}
			expanded += 1;
			mark(What::Property);
			record.expand(&state);
			mark(What::Events);
			events.clear();
			state.events(&mut events);
			let mut quiet = true;
			for (position, event) in events.drain(..).enumerate() {
				// Positions past 2^32 are reported once admitted, so none is marked.
				let step = u32::try_from(position).ok();
				at.state(index, step);
				mark(What::Step);
				let Some(taken) = Taken::counted(&state, &event, &mut spare, &mut stats) else {
					continue;
				};
				quiet = false;
				if deeper.is_some() || bounds.replay == Some(ReplayLimit::Coverage(stats.depth)) {
					// Only whether `state` is quiet is still open, and this step answered it.
					break;
				}
				let after = taken.next.unwrap_or(&state);
				if passed.as_ref().is_none_or(|(_, depth, _)| *depth == stats.depth) {
					mark(What::Transition);
					if let Some(hit) = mode.rule(taken.kind(), || taken.check(&state, &event)) {
						deeper = Some((hit, Offer::step(&state, &event, after).end(index)));
						continue;
					}
					// A check asks below instead, once `next` is known to keep the invariant.
					if let Some(hit) = mode.found() {
						let offer = Offer::step(&state, &event, after);
						if ask(&offer, stats.depth + 1, index) {
							return Search::Hit(hit, stats, offer.end(index));
						}
					}
				}
				if passed.is_some() {
					// Admitting nothing more, so whether the next state is new does not matter.
					continue;
				}
				let Some(next) = taken.next else {
					// Still in `state`, which is visited, and a stutter, which `record` ignores.
					if observed {
						ask(&Offer::step(&state, &event, after), stats.depth + 1, index);
					}
					continue;
				};
				// `None` once 2^32 states are indexed, so only a new state past them stops the search.
				let child = u32::try_from(stats.distinct).ok();
				mark(keying);
				let key = canonical.key(next);
				let probe = K::probe(engine, &key);
				let bound = bounds.passed(stats.distinct, stats.depth);
				// At a bound or out of indices, only look `next` up, so a state that cannot be
				// admitted never grows the table.
				let visited = match (bound, child) {
					(None, Some(child)) => record.visit(&key, probe, child).map(Some),
					_ => record.seen(&key, probe).map_or(Ok(None), Err),
				};
				drop(key);
				let new = match visited {
					Ok(new) => new,
					Err(to) => {
						mark(What::Matching);
						if !record.stutters(&state, next, &to) {
							mark(What::Fairness);
							record.step(&state, &event, next, to);
						}
						if observed {
							ask(&Offer::step(&state, &event, next), stats.depth + 1, index);
						}
						continue;
					}
				};
				if let Some(bound) = bound {
					let offer = Offer::step(&state, &event, next);
					passed = Some((bound, stats.depth, offer.end(index)));
					continue;
				}
				let (Some(child), Some(to)) = (child, new) else {
					panic!("more than 2^32 states");
				};
				let next = spare.take().expect("stepped");
				let Ok(position) = u32::try_from(position) else {
					panic!("more than 2^32 events");
				};
				tree.add(index, position);
				stats.distinct += 1;
				at.state(child, None);
				mark(What::Invariant);
				if let Some(hit) = mode.rule(ViolationKind::Invariant, || next.invariant()) {
					let end = End {
						index: child,
						state: next,
						last: None,
					};
					deeper = Some((hit, end));
					continue;
				}
				// Recorded once the invariant holds, so a property's step predicate never sees a
				// state that breaks it.
				at.state(index, step);
				mark(What::Matching);
				if !record.stutters(&state, &next, &to) {
					mark(What::Fairness);
					record.step(&state, &event, &next, to);
				}
				if observed {
					ask(&Offer::step(&state, &event, &next), stats.depth + 1, index);
				}
				queue.push_back(next);
			}
			stats.queue = stats.queue.max(queue.len());
			stats.quiet += usize::from(quiet);
			at.state(index, None);
			let offer = Offer::State { state: &state, quiet };
			if ask(&offer, stats.depth, index)
				&& let Some(hit) = mode.found()
			{
				return Search::Hit(hit, stats, offer.end(index));
			}
			mark(What::Quiet);
			if quiet && let Some(hit) = mode.rule(ViolationKind::Quiet, || state.quiet()) {
				return Search::Hit(hit, stats, offer.end(index));
			}
		}
		if let Some((hit, end)) = deeper {
			return Search::Hit(hit, stats, end);
		}
		match passed {
			Some((bound, _, end)) => Search::Exceeded(bound, stats, levels, end),
			None => Search::Done(stats),
		}
	}
}

/// Replay the path to `end` from `init`.
fn trace<M: Machine>(init: &M, nodes: &[Node], end: End<M>) -> Trace<M> {
	let (mut events, state) = path(init, nodes, end.index);
	assert!(
		state == end.state,
		"a replayed path reached a different state: `events` or `step` is not deterministic"
	);
	events.extend(end.last);
	Trace {
		init: init.clone(),
		events,
	}
}

/// Replay the path to state `index` from `init`, offering each state its events again to
/// find the one at each node's position, returning those events and the state reached.
fn path<M: Machine>(init: &M, nodes: &[Node], index: u32) -> (Vec<M::Event>, M) {
	let mut positions = Vec::new();
	let mut at = index;
	while at != 0 {
		let node = nodes[at as usize];
		positions.push(node.event);
		at = node.parent;
	}

	let mut state = init.clone();
	let mut spare = None;
	let mut offered = Vec::new();
	let events = positions
		.into_iter()
		.rev()
		.map(|position| {
			offered.clear();
			state.events(&mut offered);
			assert!(
				(position as usize) < offered.len(),
				"a replayed state offered fewer events: `events` is not deterministic"
			);
			let event = offered.swap_remove(position as usize);
			step::advance(&mut state, &event, &mut spare, None)
				.expect("a recorded step replays: `events` or `step` is not deterministic");
			event
		})
		.collect();
	(events, state)
}

#[cfg(test)]
mod tests {
	use std::cell::Cell;
	use std::collections::{HashMap, HashSet};
	use std::rc::Rc;
	use std::sync::Arc;

	use super::*;
	use crate::matching::Exact;

	/// A walk along a fixed directed graph, each event the node it moves to, whose rules
	/// break at chosen nodes.
	#[derive(Clone, Debug, PartialEq, Eq, Hash)]
	struct Graph {
		at: u8,
		edges: &'static [(u8, u8)],
		/// Each rule that breaks, and the node it breaks at.
		broken: &'static [(Rule, u8)],
	}

	#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
	pub(crate) enum Rule {
		Invariant,
		/// A step into the node, by the step itself.
		Step,
		/// A step into the node.
		Transition,
		Quiet,
	}

	/// Two paths from 0 to 3, then on to 4.
	const DIAMOND: &[(u8, u8)] = &[(0, 1), (0, 2), (1, 3), (2, 3), (3, 4)];

	impl Graph {
		fn new(edges: &'static [(u8, u8)], broken: &'static [(Rule, u8)]) -> Self {
			Self { at: 0, edges, broken }
		}

		fn breaks(&self, rule: Rule) -> bool {
			self.broken.contains(&(rule, self.at))
		}
	}

	impl Machine for Graph {
		type Event = u8;

		fn step(&self, to: u8, cx: &mut Step<'_, Self>) -> Result<(), Disabled> {
			if !self.edges.contains(&(self.at, to)) {
				return Err(Disabled);
			}
			cx.mutate().at = to;
			cx.emit(|| to);
			cx.require(!self.broken.contains(&(Rule::Step, to)), "step");
			Ok(())
		}

		fn invariant(&self) -> Result<(), &'static str> {
			if self.breaks(Rule::Invariant) {
				Err("invariant")
			} else {
				Ok(())
			}
		}

		fn events(&self, out: &mut Vec<u8>) {
			// Every node, so the machine refuses most.
			out.extend(0..8);
		}

		fn transition(&self, _: &u8, next: &Self) -> Result<(), &'static str> {
			if next.breaks(Rule::Transition) {
				Err("transition")
			} else {
				Ok(())
			}
		}

		fn quiet(&self) -> Result<(), &'static str> {
			if self.breaks(Rule::Quiet) { Err("quiet") } else { Ok(()) }
		}
	}

	/// A walk from 0 to 1 or 2, then from 2 back to 0 or, if `exit`, on to 3, which breaks the
	/// invariant. 1 and 2 feed `Hash` the same input, so only exact matching tells them apart.
	#[derive(Clone, Debug, PartialEq, Eq)]
	pub(crate) struct Colliding {
		pub(crate) at: u8,
		pub(crate) exit: bool,
	}

	impl Hash for Colliding {
		fn hash<H: std::hash::Hasher>(&self, hasher: &mut H) {
			self.at.min(1).hash(hasher);
		}
	}

	impl Machine for Colliding {
		type Event = u8;

		fn step(&self, to: u8, cx: &mut Step<'_, Self>) -> Result<(), Disabled> {
			cx.mutate().at = to;
			Ok(())
		}

		fn invariant(&self) -> Result<(), &'static str> {
			if self.at == 3 { Err("NoThree") } else { Ok(()) }
		}

		fn events(&self, out: &mut Vec<u8>) {
			match self.at {
				0 => out.extend([1, 2]),
				2 if self.exit => out.push(3),
				2 => out.push(0),
				_ => {}
			}
		}

		fn quiet(&self) -> Result<(), &'static str> {
			Ok(())
		}
	}

	/// The violation `result` must be.
	pub(crate) fn violation<M: Machine>(result: Result<Report<'_, M>, Error<Trace<M>>>) -> Violation<Trace<M>> {
		match result {
			Err(Error::Violation(violation)) => *violation,
			Err(Error::Uncovered(_)) => unreachable!(),
			Err(Error::Exceeded(_)) => panic!("exceeded a bound instead of breaking a rule"),
			Ok(_) => panic!("passed instead of breaking a rule"),
		}
	}

	#[test]
	fn matches_exactly_unless_told_to_fingerprint() {
		let exit = Colliding { at: 0, exit: true };
		let back = Colliding { at: 0, exit: false };
		let violation = violation(checker(exit.clone()).check());
		assert_eq!(violation.rule, "NoThree");
		assert_eq!(violation.trace().events, [2, 3]);
		assert!(checker(back.clone()).find(|c| c.at == 2).unwrap().is_some());

		// A fingerprint, however wide, merges 2 into 1, never expanding it.
		let stats = checker(exit).fingerprint().check().unwrap().stats;
		assert_eq!((stats.distinct, stats.generated), (2, 2));
		assert!(
			checker(back.clone())
				.fingerprint()
				.find(|c| c.at == 2)
				.unwrap()
				.is_none()
		);

		// Which an audit of the same search refuses.
		let audit = || drop(checker(back).fingerprint().audit().check());
		let panic = std::panic::catch_unwind(audit).unwrap_err();
		let message = panic.downcast_ref::<String>().unwrap();
		assert!(message.contains("Hash collision"), "{message}");
	}

	fn path(trace: &Trace<Graph>) -> Vec<u8> {
		trace.events.clone()
	}

	#[derive(Clone, Copy, Debug, PartialEq, Eq)]
	enum Open {
		Request,
		Retry,
	}

	#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
	enum Check {
		Wake,
		Retry,
	}

	#[derive(Clone, Debug, PartialEq, Eq, Hash)]
	struct Subscription {
		open: bool,
		check: Check,
	}

	#[derive(Debug, PartialEq, Eq)]
	struct Wake(u8);

	impl Machine for Subscription {
		type Event = Open;

		fn step(&self, event: Open, cx: &mut Step<'_, Self>) -> Result<(), Disabled> {
			if self.open {
				return Err(Disabled);
			}
			cx.mutate().open = true;
			let wake = match event {
				Open::Request => Wake(2),
				Open::Retry => Wake(3),
			};
			cx.require(self.check != Check::Wake || wake == Wake(2), "wrong subscription");
			cx.emit(|| Wake(1));
			cx.emit(|| wake);
			Ok(())
		}

		fn events(&self, out: &mut Vec<Open>) {
			out.extend([Open::Request, Open::Retry]);
		}

		fn transition(&self, event: &Open, _: &Self) -> Result<(), &'static str> {
			match self.check {
				Check::Retry if *event == Open::Retry => Err("unexpected retry"),
				_ => Ok(()),
			}
		}
	}

	#[test]
	fn checks_a_step_into_a_visited_state() {
		// Request opens the subscription first. Retry reaches the same state with a different wake.
		let violation = violation(
			checker(Subscription {
				open: false,
				check: Check::Wake,
			})
			.check(),
		);
		assert_eq!(violation.rule, "wrong subscription");
		let steps = violation.trace().replay().steps();
		let [step] = steps.as_slice() else {
			panic!("expected a one-step trace: {violation:?}");
		};
		assert_eq!(step.event, Open::Retry);
		assert!(step.state.open);
		assert_eq!(step.outputs, ["Wake(1)", "Wake(3)"]);
		assert!(format!("{violation:?}").contains("   outputs: [Wake(1), Wake(3)]\n"));
	}

	#[test]
	fn replays_a_trace_one_step_at_a_time() {
		let trace = checker(Graph::new(DIAMOND, &[]))
			.find_quiet(|g| g.at == 4)
			.unwrap()
			.unwrap();
		let mut replay = trace.replay();
		assert_eq!((replay.state().at, replay.outputs().len(), replay.taken()), (0, 0, 0));
		let mut seen = Vec::new();
		while let Some(&event) = replay.step() {
			seen.push((event, replay.state().at, replay.outputs().concat(), replay.taken()));
		}
		let expected = [(1, 1, "1", 1), (3, 3, "3", 2), (4, 4, "4", 3)];
		assert_eq!(
			seen,
			expected.map(|(event, at, out, taken)| (event, at, out.to_string(), taken))
		);
		assert!(replay.step().is_none());
		assert_eq!(replay.finish().at, 4);
	}

	#[test]
	fn checks_the_triggering_event() {
		let violation = violation(
			checker(Subscription {
				open: false,
				check: Check::Retry,
			})
			.check(),
		);
		assert_eq!(violation.rule, "unexpected retry");
		assert_eq!(violation.trace().events[0], Open::Retry);
	}

	#[test]
	fn visits_each_state_once() {
		let stats = checker(Graph::new(DIAMOND, &[])).check().unwrap().stats;
		// Each edge is one step, the second step into 3 included.
		assert_eq!(
			stats,
			Stats {
				distinct: 5,
				generated: 5,
				depth: 3,
				queue: 2,
				// Each state is offered all 8 nodes and steps to its own edges' alone.
				refused: 5 * 8 - 5,
				// Only the deepest state, 4, has no edge out.
				quiet: 1,
			}
		);
	}

	#[test]
	fn reports_a_shortest_trace() {
		for broken in [&[(Rule::Invariant, 4)], &[(Rule::Step, 4)], &[(Rule::Transition, 4)]] {
			let violation = violation(checker(Graph::new(DIAMOND, broken)).check());
			// Breadth first, so the first of the two shortest paths, in event order.
			assert_eq!(path(violation.trace()), [1, 3, 4], "{violation:?}");
		}
	}

	#[test]
	fn breaks_an_initial_invariant_with_no_steps() {
		let violation = violation(checker(Graph::new(DIAMOND, &[(Rule::Invariant, 0)])).check());
		assert_eq!(violation.rule, "invariant");
		assert!(violation.trace().events.is_empty());
	}

	#[test]
	fn checks_quiet_only_where_no_event_is_enabled() {
		checker(Graph::new(DIAMOND, &[(Rule::Quiet, 3)])).check().unwrap();
		let violation = violation(checker(Graph::new(DIAMOND, &[(Rule::Quiet, 4)])).check());
		assert_eq!(violation.rule, "quiet");
		assert_eq!(path(violation.trace()), [1, 3, 4]);
	}

	#[test]
	fn reports_a_quiet_state_before_a_longer_step_trace() {
		// Node 1, expanded first, steps into 3, breaking a rule a step deeper than quiet 2.
		const FORK: &[(u8, u8)] = &[(0, 1), (0, 2), (1, 3)];
		for broken in [
			&[(Rule::Invariant, 3), (Rule::Quiet, 2)],
			&[(Rule::Step, 3), (Rule::Quiet, 2)],
			&[(Rule::Transition, 3), (Rule::Quiet, 2)],
		] {
			let violation = violation(checker(Graph::new(FORK, broken)).check());
			assert_eq!(violation.rule, "quiet", "{violation:?}");
			assert_eq!(path(violation.trace()), [2]);
		}
	}

	#[test]
	fn steps_a_state_once_past_a_deeper_failure_for_its_quietness() {
		// Node 1 steps into 3, breaking a rule; 2, later in the level, is not quiet, so its quiet
		// rule never applies, and one accepted step, into 4, shows it.
		const FORK: &[(u8, u8)] = &[(0, 1), (0, 2), (1, 3), (2, 4), (2, 5)];
		for (broken, rule) in [
			(&[(Rule::Invariant, 3), (Rule::Quiet, 2)], "invariant"),
			(&[(Rule::Step, 3), (Rule::Quiet, 2)], "step"),
			(&[(Rule::Transition, 3), (Rule::Quiet, 2)], "transition"),
		] {
			let violation = violation(checker(Graph::new(FORK, broken)).check());
			assert_eq!((violation.rule, path(violation.trace())), (rule, vec![1, 3]));

			let init = Graph::new(FORK, broken);
			let search = checker(init).run(Check).search(
				Some(|_: &Offer<'_, _>, _, _| false),
				&mut Visited::<Graph, Wide>::default(),
				&mut (),
				&mut Hook::default(),
			);
			let Search::Hit(_, stats, _) = search else {
				panic!("passed instead of breaking a rule");
			};
			// 0 into 1 and 2, 1 into 3, and 2 into 4 but not 5.
			assert_eq!(stats.generated, 4);
		}
	}

	/// A countdown that stops at zero, with no quiet rule of its own.
	#[derive(Clone, Debug, PartialEq, Eq, Hash)]
	struct Countdown {
		n: u8,
		/// Whether a refused tick still counts down, breaking `step`'s contract.
		leaky: bool,
	}

	impl Machine for Countdown {
		type Event = ();

		fn step(&self, (): (), cx: &mut Step<'_, Self>) -> Result<(), Disabled> {
			if self.n == 0 {
				return Err(Disabled);
			}
			cx.mutate().n -= 1;
			if self.leaky && self.n == 1 {
				return Err(Disabled);
			}
			Ok(())
		}

		fn events(&self, out: &mut Vec<()>) {
			out.push(());
		}
	}

	#[test]
	fn reports_a_deadlock_by_default() {
		let violation = violation(checker(Countdown { n: 3, leaky: false }).check());
		assert_eq!(violation.rule, "Deadlock");
		assert_eq!(violation.trace().events.len(), 3);
	}

	#[test]
	#[should_panic(expected = "`step` refused () but changed the machine")]
	fn panics_where_a_refusal_changes_the_machine() {
		let _ = checker(Countdown { n: 2, leaky: true }).check();
	}

	#[test]
	fn stops_at_the_first_state_past_a_bound() {
		let diamond = || checker(Graph::new(DIAMOND, &[]));
		diamond().max_states(5).max_depth(3).check().unwrap();
		for (checker, bound, distinct) in [
			(diamond().max_states(4), Bound::States(4), 4),
			(diamond().max_depth(2), Bound::Depth(2), 4),
		] {
			let Err(Error::Exceeded(exceeded)) = checker.check() else {
				panic!("expected {bound:?} exceeded");
			};
			assert_eq!(exceeded.bound, bound);
			assert_eq!(exceeded.stats.distinct, distinct);
			assert_eq!(exceeded.stats.refused, 4 * 8 - 5);
			assert_eq!(exceeded.levels, [1, 2, 1]);
			assert_eq!(path(&exceeded.trace), [1, 3, 4]);
			let text = exceeded.to_string();
			assert!(
				text.starts_with(&format!(
					"{bound:?} exceeded after 4 distinct states, per depth [1, 2, 1], 27 offered events refused, reaching:\n"
				)),
				"{text}"
			);
		}
		let Err(Error::Exceeded(exceeded)) = diamond().max_states(0).check() else {
			panic!("expected the initial state past the bound");
		};
		assert!(exceeded.trace.events.is_empty());
		let empty = Stats {
			distinct: 0,
			generated: 0,
			depth: 0,
			queue: 0,
			refused: 0,
			quiet: 0,
		};
		assert_eq!((exceeded.stats, &exceeded.levels[..]), (empty, &[0][..]));
		assert!(
			exceeded
				.to_string()
				.starts_with("States(0) exceeded after 0 distinct states, per depth [0], reaching:")
		);
		let Err(exceeded) = diamond().max_states(0).find(|_| true) else {
			panic!("expected the initial state past the bound");
		};
		assert_eq!(exceeded.stats, empty);
		// A search that stops short has not ruled the goal out.
		let Err(exceeded) = diamond().max_depth(1).find(|g| g.at == 7) else {
			panic!("expected the depth bound exceeded");
		};
		assert_eq!(exceeded.bound, Bound::Depth(1));
		assert!(diamond().max_depth(2).find(|g| g.at == 3).unwrap().is_some());
		// 3 is admitted as the fourth state before 4 reaches past the bound, so it is checked.
		const SPLIT: &[(u8, u8)] = &[(0, 1), (0, 2), (1, 3), (2, 4)];
		let split = || checker(Graph::new(SPLIT, &[(Rule::Quiet, 3)]));
		assert!(split().max_states(4).find(|g| g.at == 3).unwrap().is_some());
		assert_eq!(violation(split().max_states(4).check()).rule, "quiet");
		// 2 is left out at depth 1, so a step out of 1 breaking a rule may not be a shortest
		// violation: the search reports the bound instead.
		const FORK: &[(u8, u8)] = &[(0, 1), (0, 2), (1, 3)];
		let fork = checker(Graph::new(FORK, &[(Rule::Transition, 3)]));
		let Err(Error::Exceeded(exceeded)) = fork.max_states(2).check() else {
			panic!("expected the state bound exceeded");
		};
		assert_eq!(exceeded.bound, Bound::States(2));
		// Even a step between two admitted states goes unchecked out of a deeper level: 2 is
		// left out at depth 1 and could break a rule sooner, so the search cannot tell the step
		// from 1 back to 0 is a shortest violation, though the unbounded search reports it.
		const BACK: &[(u8, u8)] = &[(0, 1), (0, 2), (1, 0)];
		let back = || checker(Graph::new(BACK, &[(Rule::Transition, 0)]));
		assert_eq!(path(violation(back().check()).trace()), [1, 0]);
		let Err(Error::Exceeded(exceeded)) = back().max_states(2).check() else {
			panic!("expected the state bound exceeded");
		};
		assert_eq!((exceeded.bound, exceeded.stats.distinct), (Bound::States(2), 2));
		assert_eq!(path(&exceeded.trace), [2]);
		// Past the bound, the initial state's own rules go unchecked too.
		let broken_init = checker(Graph::new(DIAMOND, &[(Rule::Invariant, 0)]));
		let Err(Error::Exceeded(_)) = broken_init.max_states(0).check() else {
			panic!("expected the initial state past the bound");
		};
	}

	#[test]
	fn finds_a_witness_or_none() {
		let end = |g: &Graph| g.at == 4;
		let trace = checker(Graph::new(DIAMOND, &[])).find_quiet(end).unwrap().unwrap();
		assert_eq!(path(&trace), [1, 3, 4]);
		assert_eq!(
			trace
				.replay()
				.steps()
				.iter()
				.map(|step| step.outputs.clone())
				.collect::<Vec<_>>(),
			[["1"], ["3"], ["4"]]
		);
		assert!(trace.to_string().contains("   outputs: [4]\n"));
		// Rules are ignored on the way.
		assert!(
			checker(Graph::new(DIAMOND, &[(Rule::Invariant, 3)]))
				.find_quiet(end)
				.unwrap()
				.is_some()
		);
		assert!(checker(Graph::new(DIAMOND, &[])).find(|g| g.at == 7).unwrap().is_none());
	}

	/// A walk along a random graph whose events are its edges, whose rules break at chosen
	/// nodes, and whose `Hash` may merge nodes, so fingerprint and exact matching differ.
	#[derive(Clone)]
	pub(crate) struct Net {
		pub(crate) at: u8,
		pub(crate) spec: Arc<Spec>,
	}

	pub(crate) struct Spec {
		pub(crate) edges: Vec<(u8, u8)>,
		pub(crate) broken: Vec<(Rule, u8)>,
		/// Nodes `Hash` reads as one, the rest by themselves.
		pub(crate) merged: u8,
	}

	impl fmt::Debug for Net {
		fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
			write!(f, "{}", self.at)
		}
	}

	impl PartialEq for Net {
		fn eq(&self, other: &Self) -> bool {
			self.at == other.at
		}
	}

	impl Eq for Net {}

	impl Hash for Net {
		fn hash<H: std::hash::Hasher>(&self, hasher: &mut H) {
			self.at.min(self.spec.merged).hash(hasher);
		}
	}

	impl Net {
		fn breaks(&self, rule: Rule) -> bool {
			self.spec.broken.contains(&(rule, self.at))
		}
	}

	impl Machine for Net {
		/// The edge's index.
		type Event = usize;

		fn step(&self, edge: usize, cx: &mut Step<'_, Self>) -> Result<(), Disabled> {
			let (from, to) = self.spec.edges[edge];
			if from != self.at {
				return Err(Disabled);
			}
			cx.mutate().at = to;
			cx.emit(|| to);
			cx.require(!self.spec.broken.contains(&(Rule::Step, to)), "step");
			Ok(())
		}

		fn invariant(&self) -> Result<(), &'static str> {
			if self.breaks(Rule::Invariant) {
				Err("invariant")
			} else {
				Ok(())
			}
		}

		fn events(&self, out: &mut Vec<usize>) {
			out.extend(0..self.spec.edges.len());
		}

		fn transition(&self, _: &usize, next: &Self) -> Result<(), &'static str> {
			if next.breaks(Rule::Transition) {
				Err("transition")
			} else {
				Ok(())
			}
		}

		fn quiet(&self) -> Result<(), &'static str> {
			if self.breaks(Rule::Quiet) {
				Err("Deadlock")
			} else {
				Ok(())
			}
		}
	}

	/// A verdict with every trace step's event, state, and outputs.
	fn outcome(result: Result<Stats, Error<Trace<Net>>>) -> String {
		let steps = |trace: &Trace<Net>| -> Vec<(usize, u8, Vec<String>)> {
			assert_eq!(trace.init.at, 0);
			trace
				.replay()
				.steps()
				.into_iter()
				.map(|step| (step.event, step.state.at, step.outputs))
				.collect()
		};
		match result {
			Ok(stats) => format!("pass {stats:?}"),
			Err(Error::Violation(violation)) => {
				let kind = match violation.rule {
					"invariant" => ViolationKind::Invariant,
					"step" => ViolationKind::StepRule,
					"transition" => ViolationKind::Transition,
					"Deadlock" => ViolationKind::Quiet,
					rule => unreachable!("{rule}"),
				};
				assert_eq!(violation.kind, kind);
				let stats = violation.stats.expect("a search counts");
				format!("{} {:?} {stats:?}", violation.rule, steps(violation.trace()))
			}
			Err(Error::Uncovered(_)) => unreachable!(),
			Err(Error::Exceeded(exceeded)) => {
				format!(
					"{:?} {:?} {:?} {:?}",
					exceeded.bound,
					exceeded.stats,
					exceeded.levels,
					steps(&exceeded.trace)
				)
			}
		}
	}

	/// What a search keeping each state's way in from the start reports.
	fn direct<K: Matching<Net>>(init: &Net, bounds: Bounds) -> String {
		let mut nodes = Vec::new();
		let run = Run {
			init,
			bounds,
			canonical: &Identity,
			mode: Check,
		};
		let done = run.search(
			Some(|_: &Offer<'_, _>, _, _| false),
			&mut Visited::<Net, K>::default(),
			&mut nodes,
			&mut Hook::default(),
		);
		outcome(run.verdict(&nodes, done))
	}

	/// Random graphs, rules, and bounds: `check`, which keeps no way into any state until it
	/// stops, reports exactly what a search keeping them from the start does.
	#[test]
	fn check_replays_what_a_search_keeping_parents_reports() {
		let mut seed = 0x2545_f491_4f6c_dd1du64;
		let mut next = move |bound: u64| {
			seed ^= seed << 13;
			seed ^= seed >> 7;
			seed ^= seed << 17;
			seed % bound
		};
		let mut seen = HashMap::<String, usize>::new();
		for _ in 0..5_000 {
			let nodes = 1 + next(8);
			let edges = (0..next(16)).map(|_| (next(nodes) as u8, next(nodes) as u8)).collect();
			let rules = [Rule::Invariant, Rule::Step, Rule::Transition, Rule::Quiet];
			let broken = (0..next(5))
				.map(|_| (rules[next(4) as usize], next(nodes) as u8))
				.collect();
			let merged = if next(2) == 0 { u8::MAX } else { next(nodes) as u8 };
			let spec = Spec { edges, broken, merged };
			let init = Net {
				at: 0,
				spec: Arc::new(spec),
			};
			let bounds = Bounds {
				states: (next(3) == 0).then(|| next(nodes + 1) as usize),
				depth: (next(3) == 0).then(|| next(4) as usize),
				replay: None,
			};
			for exact in [false, true] {
				let mut checker = checker(init.clone());
				checker.fingerprint = !exact;
				checker.bounds = bounds;
				let got = outcome(checker.check().map(|report| report.stats));
				let expected = if exact {
					direct::<Exact>(&init, bounds)
				} else {
					direct::<Wide>(&init, bounds)
				};
				assert_eq!(got, expected, "{:?} {:?}", init.spec.edges, init.spec.broken);
				let kind = match got.split_once(' ') {
					Some(("invariant", rest)) if rest.starts_with("[] ") => "initial invariant",
					Some((kind, _)) if kind.starts_with("States") => "States",
					Some((kind, _)) if kind.starts_with("Depth") => "Depth",
					Some((kind, _)) => kind,
					None => unreachable!(),
				};
				*seen.entry(kind.to_string()).or_default() += 1;
			}
		}
		// Every verdict is well represented.
		for kind in [
			"pass",
			"initial invariant",
			"invariant",
			"step",
			"transition",
			"Deadlock",
			"States",
			"Depth",
		] {
			assert!(seen.get(kind).is_some_and(|&n| n >= 200), "{kind}: {seen:?}");
		}
	}

	/// A verdict as [`outcome`] gives it, leaving out a passing search's queue, which counts
	/// the largest level on several threads.
	fn parity(result: Result<Report<'_, Net>, Error<Trace<Net>>>) -> String {
		match result.map(|report| report.stats) {
			Ok(stats) => format!(
				"pass {} {} {} {} {}",
				stats.distinct, stats.generated, stats.depth, stats.refused, stats.quiet
			),
			result => outcome(result),
		}
	}

	/// How many tests [`shards!`] splits one into, so nextest runs its cases in parallel.
	pub(crate) const SHARDS: usize = 4;

	/// Runs a test on each shard under [`SHARDS`], each its own `#[test]`. The shards partition
	/// the cases, and each asserts its share of any coverage the whole must reach.
	macro_rules! shards {
		($test:ident) => {
			mod $test {
				#[test]
				fn shard_0() {
					super::$test(0);
				}

				#[test]
				fn shard_1() {
					super::$test(1);
				}

				#[test]
				fn shard_2() {
					super::$test(2);
				}

				#[test]
				fn shard_3() {
					super::$test(3);
				}
			}
		};
	}
	pub(crate) use shards;

	/// `checker` on `threads` threads, each level spread over all of them.
	pub(crate) fn spread<M: Machine + Send + Sync, C>(
		checker: Checker<'_, M, Full, C>,
		threads: usize,
	) -> Checker<'_, M, Parallel, C> {
		let mut many = checker.threads(NonZeroUsize::new(threads).unwrap());
		many.searches.spread = 1;
		many
	}

	/// A witness, or the bound passed, with every trace step's event and state.
	fn witness(result: Result<Option<Trace<Net>>, Box<Exceeded<Trace<Net>>>>) -> String {
		let steps = |trace: &Trace<Net>| -> Vec<(usize, u8)> {
			trace
				.replay()
				.steps()
				.iter()
				.map(|step| (step.event, step.state.at))
				.collect()
		};
		match result {
			Ok(Some(trace)) => format!("found {:?}", steps(&trace)),
			Ok(None) => "none".to_string(),
			Err(exceeded) => format!("{:?} {:?} {:?}", exceeded.bound, exceeded.stats, steps(&exceeded.trace)),
		}
	}

	/// Random graphs, rules, goals, and bounds: on 1 to 8 threads, each level spread over all
	/// of them, `check` and `find` report exactly what one thread does.
	fn threads_report_what_one_thread_does(shard: usize) {
		let mut seed = 0x9e37_79b9_7f4a_7c15u64;
		let mut next = move |bound: u64| {
			seed ^= seed << 13;
			seed ^= seed >> 7;
			seed ^= seed << 17;
			seed % bound
		};
		let mut seen = HashMap::<String, usize>::new();
		for round in 0..800 {
			let nodes = 1 + next(48);
			let edges = (0..next(2 * nodes))
				.map(|_| (next(nodes) as u8, next(nodes) as u8))
				.collect();
			// Quiet twice as likely, since only a node with no edge out breaks it.
			let rules = [Rule::Invariant, Rule::Step, Rule::Transition, Rule::Quiet, Rule::Quiet];
			let broken = (0..next(4))
				.map(|_| (rules[next(5) as usize], next(nodes) as u8))
				.collect();
			// A fingerprint keeps whichever merged state a thread reaches first, so only exact
			// matching merges states in `Hash`.
			let merged = if next(2) == 0 { u8::MAX } else { next(nodes) as u8 };
			let spec = Spec { edges, broken, merged };
			let init = Net {
				at: 0,
				spec: Arc::new(spec),
			};
			let bounds = Bounds {
				states: (next(3) == 0).then(|| next(nodes + 1) as usize),
				depth: (next(3) == 0).then(|| next(6) as usize),
				replay: None,
			};
			let goal = next(nodes) as u8;
			// Each shard draws every round, so the shards together run the same ones.
			if round % SHARDS != shard {
				continue;
			}
			let at = move |net: &Net| net.at == goal;
			// The first edge into the node may be missed, but any later one counts too.
			let into = move |_: &Net, edge: &usize, net: &Net| net.at == goal && edge.is_multiple_of(2);
			for exact in [false, true] {
				if !exact && merged != u8::MAX {
					continue;
				}
				let one = || {
					let mut one = checker(init.clone());
					one.fingerprint = !exact;
					one.bounds = bounds;
					one
				};
				let expected = parity(one().check());
				let expected_find = [
					witness(one().find(at)),
					witness(one().find_quiet(at)),
					witness(one().find_step(into)),
				];
				for threads in [1, 3, 8] {
					let context = || format!("{threads:?} {:?} {:?} {bounds:?}", init.spec.edges, init.spec.broken);
					let many = || spread(one(), threads);
					assert_eq!(parity(many().check()), expected, "{}", context());
					let found = [
						witness(many().find(at)),
						witness(many().find_quiet(at)),
						witness(many().find_step(into)),
					];
					assert_eq!(found, expected_find, "{}", context());
				}
				for kind in [&expected].into_iter().chain(&expected_find) {
					let kind = kind.split([' ', '(']).next().unwrap();
					*seen.entry(kind.to_string()).or_default() += 1;
				}
			}
		}
		// Every verdict is well represented.
		for kind in [
			"pass",
			"invariant",
			"step",
			"transition",
			"Deadlock",
			"States",
			"Depth",
			"found",
			"none",
		] {
			assert!(seen.get(kind).is_some_and(|&n| n >= 20 / SHARDS), "{kind}: {seen:?}");
		}
	}

	shards!(threads_report_what_one_thread_does);

	/// Four counters, each stepped up to `cap` or reset, the invariant broken where they sum to
	/// `broken`.
	#[derive(Clone, Debug, PartialEq, Eq, Hash)]
	struct Counters {
		n: [u8; 4],
		cap: u8,
		broken: u16,
	}

	impl Machine for Counters {
		type Event = (usize, bool);

		fn step(&self, (i, reset): (usize, bool), cx: &mut Step<'_, Self>) -> Result<(), Disabled> {
			match reset {
				true if self.n[i] == 0 => return Err(Disabled),
				true => cx.mutate().n[i] = 0,
				false if self.n[i] == self.cap => return Err(Disabled),
				false => cx.mutate().n[i] += 1,
			}
			Ok(())
		}

		fn invariant(&self) -> Result<(), &'static str> {
			if self.n.iter().map(|&n| u16::from(n)).sum::<u16>() == self.broken {
				Err("Sum")
			} else {
				Ok(())
			}
		}

		fn events(&self, out: &mut Vec<(usize, bool)>) {
			out.extend((0..4).flat_map(|i| [(i, false), (i, true)]));
		}
	}

	/// Tens of thousands of states, in levels wide enough for every thread, through the public
	/// builder: each thread count visits the same states and reports the same trace as one.
	#[test]
	fn threads_agree_on_a_larger_machine() {
		let counters = |broken| Counters {
			n: [0; 4],
			cap: 11,
			broken,
		};
		let one = checker(counters(u16::MAX)).check().unwrap().stats;
		assert_eq!((one.distinct, one.depth), (12 * 12 * 12 * 12, 44));
		let trace = |result: Result<Report<'_, Counters>, Error<Trace<Counters>>>| -> Vec<(usize, bool)> {
			violation(result).trace().events.clone()
		};
		let expected = trace(checker(counters(40)).check());
		assert_eq!(expected.len(), 40);
		for threads in [1, 8] {
			let threads = NonZeroUsize::new(threads).unwrap();
			for exact in [false, true] {
				let many = |broken| {
					let checker = checker(counters(broken)).threads(threads);
					if exact { checker } else { checker.fingerprint() }
				};
				let stats = many(u16::MAX).check().unwrap().stats;
				assert_eq!(
					(stats.distinct, stats.generated, stats.depth, stats.refused, stats.quiet),
					(one.distinct, one.generated, one.depth, one.refused, one.quiet)
				);
				assert_eq!(trace(many(40).check()), expected);
				let found = many(u16::MAX).find(|c| c.n == [11, 10, 9, 8]).unwrap().unwrap();
				assert_eq!(found.events.len(), 38);
			}
		}
		// The bound falls inside a level, whose states the threads reach in any order, yet they
		// admit those one thread does.
		let bounded = checker(counters(u16::MAX)).max_states(5_000).check();
		let Err(Error::Exceeded(expected)) = bounded else {
			panic!("expected the state bound exceeded");
		};
		let Err(Error::Exceeded(many)) = checker(counters(u16::MAX)).max_states(5_000).parallel().check() else {
			panic!("expected the state bound exceeded");
		};
		assert_eq!(many.stats, expected.stats);
		assert_eq!(many.levels, expected.levels);
		assert_eq!(many.trace.events, expected.trace.events);
	}

	/// A fan from 0 out to 1 through 8, where 5 breaks `step`'s contract, moving on to 9 as it
	/// refuses, and 1 is a deadlock if `deadlock`.
	#[derive(Clone, Debug, PartialEq, Eq, Hash)]
	struct Fan {
		at: u8,
		deadlock: bool,
	}

	impl Machine for Fan {
		type Event = u8;

		fn step(&self, to: u8, cx: &mut Step<'_, Self>) -> Result<(), Disabled> {
			match self.at {
				0 => cx.mutate().at = to,
				5 => {
					cx.mutate().at = 9;
					return Err(Disabled);
				}
				_ => return Err(Disabled),
			}
			Ok(())
		}

		fn events(&self, out: &mut Vec<u8>) {
			out.extend(1..=8);
		}

		fn quiet(&self) -> Result<(), &'static str> {
			if self.deadlock && self.at == 1 {
				Err("Deadlock")
			} else {
				Ok(())
			}
		}
	}

	fn fan(deadlock: bool) -> Checker<'static, Fan, Parallel> {
		spread(checker(Fan { at: 0, deadlock }), 4)
	}

	#[test]
	#[should_panic(expected = "`step` refused 1 but changed the machine")]
	fn threads_report_a_thread_s_own_panic() {
		let _ = fan(false).check();
	}

	#[test]
	fn threads_report_a_verdict_one_thread_reaches_before_a_panic() {
		// Whichever order the threads take them in, one thread stops at 1's deadlock before 5.
		assert_eq!(violation(fan(true).check()).rule, "Deadlock");
	}

	/// A choice between 1 and 2, listed in the opposite order on each call, so a second
	/// search or a replay goes another way. 2 breaks the invariant.
	#[derive(Clone, Debug)]
	struct Fickle {
		at: u8,
		calls: Rc<Cell<usize>>,
	}

	impl PartialEq for Fickle {
		fn eq(&self, other: &Self) -> bool {
			self.at == other.at
		}
	}

	impl Eq for Fickle {}

	impl Hash for Fickle {
		fn hash<H: std::hash::Hasher>(&self, hasher: &mut H) {
			self.at.hash(hasher);
		}
	}

	impl Machine for Fickle {
		type Event = u8;

		fn step(&self, to: u8, cx: &mut Step<'_, Self>) -> Result<(), Disabled> {
			if self.at != 0 {
				return Err(Disabled);
			}
			cx.mutate().at = to;
			Ok(())
		}

		fn invariant(&self) -> Result<(), &'static str> {
			if self.at == 2 { Err("NoTwo") } else { Ok(()) }
		}

		fn events(&self, out: &mut Vec<u8>) {
			self.calls.set(self.calls.get() + 1);
			if self.calls.get() % 2 == 1 {
				out.extend([1, 2]);
			} else {
				out.extend([2, 1]);
			}
		}

		fn quiet(&self) -> Result<(), &'static str> {
			Ok(())
		}
	}

	fn fickle() -> Fickle {
		Fickle {
			at: 0,
			calls: Rc::default(),
		}
	}

	#[test]
	#[should_panic(expected = "a second search reached a different verdict")]
	fn check_panics_where_events_are_not_deterministic() {
		let _ = checker(fickle()).check();
	}

	#[test]
	#[should_panic(expected = "a replayed path reached a different state")]
	fn find_panics_where_events_are_not_deterministic() {
		let _ = checker(fickle()).find(|f| f.at == 2);
	}

	// A canonical search on one thread asks nothing of the machine's threads, so an `Rc`
	// machine runs it.
	type CheckRc = fn(
		Checker<'static, Fickle, Full, Symmetry<fn(&Fickle) -> u8>>,
	) -> Result<Report<'static, Fickle>, Error<Trace<Fickle>>>;
	const _: CheckRc = Checker::<_, Full, _>::check;

	/// Three interchangeable subscribers to a relay that deduplicates them into one upstream
	/// subscription: each subscribes and unsubscribes by a message the relay takes in any order,
	/// and the relay subscribes upstream while any subscriber is joined. `bug` picks a rule to
	/// break, every one symmetric in the subscribers.
	#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
	struct Relay {
		subs: [Sub; 3],
		/// Which subscribers the relay counts.
		joined: [bool; 3],
		upstream: Upstream,
		/// Messages from subscribers in flight, at most one each, sorted.
		inbox: Vec<(u8, Msg)>,
		bug: Bug,
	}

	#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
	struct Sub {
		want: bool,
		/// Whether the relay told it the subscription is live.
		live: bool,
		/// Subscriptions made, up to two.
		tries: u8,
	}

	#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
	enum Upstream {
		Idle,
		Requested,
		Active,
	}

	#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
	enum Msg {
		Subscribe,
		Unsubscribe,
	}

	#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
	enum Bug {
		None,
		/// No more than two subscribers joined at once.
		Invariant,
		/// No upstream request once the subscribers made three subscriptions.
		Transition,
		/// Every quiet state is a deadlock.
		Quiet,
	}

	#[derive(Clone, Copy, Debug, PartialEq, Eq)]
	enum RelayEvent {
		Want(u8),
		Drop(u8),
		/// The inbox's message at this position.
		Deliver(usize),
		Ack,
	}

	/// What the relay asks upstream.
	#[derive(Clone, Copy, Debug, PartialEq, Eq)]
	enum Request {
		Subscribe,
		Cancel,
	}

	impl Relay {
		fn new(bug: Bug) -> Self {
			Self {
				subs: [Sub::default(); 3],
				joined: [false; 3],
				upstream: Upstream::Idle,
				inbox: Vec::new(),
				bug,
			}
		}

		fn in_flight(&self, id: u8) -> bool {
			self.inbox.iter().any(|&(from, _)| from == id)
		}

		fn send(&mut self, id: u8, msg: Msg) {
			self.inbox.push((id, msg));
			self.inbox.sort_unstable();
		}

		/// This state with subscriber `i` renamed `to[i]`.
		fn renamed(&self, to: [u8; 3]) -> Self {
			let mut renamed = self.clone();
			for (i, to) in to.map(usize::from).into_iter().enumerate() {
				renamed.subs[to] = self.subs[i];
				renamed.joined[to] = self.joined[i];
			}
			for (id, _) in &mut renamed.inbox {
				*id = to[usize::from(*id)];
			}
			renamed.inbox.sort_unstable();
			renamed
		}

		/// The least renaming, the same for every state the renamings take into each other.
		fn canonical(&self) -> Self {
			const RENAMINGS: [[u8; 3]; 6] = [[0, 1, 2], [0, 2, 1], [1, 0, 2], [1, 2, 0], [2, 0, 1], [2, 1, 0]];
			RENAMINGS.iter().map(|&to| self.renamed(to)).min().expect("renamings")
		}

		/// The events enabled here.
		fn enabled(&self) -> usize {
			let mut events = Vec::new();
			self.events(&mut events);
			events.into_iter().filter(|event| self.next(event).is_some()).count()
		}

		/// The state `event` steps to, outside any search.
		fn next(&self, event: &RelayEvent) -> Option<Self> {
			let mut next = self.clone();
			step::advance(&mut next, event, &mut None, None).ok().map(|()| next)
		}
	}

	impl Machine for Relay {
		type Event = RelayEvent;

		fn step(&self, event: RelayEvent, cx: &mut Step<'_, Self>) -> Result<(), Disabled> {
			match event {
				RelayEvent::Want(id) => {
					let sub = self.subs[usize::from(id)];
					if sub.want || sub.tries == 2 || self.in_flight(id) {
						return Err(Disabled);
					}
					let next = cx.mutate();
					next.subs[usize::from(id)] = Sub {
						want: true,
						tries: sub.tries + 1,
						..sub
					};
					next.send(id, Msg::Subscribe);
				}
				RelayEvent::Drop(id) => {
					if !self.subs[usize::from(id)].want || self.in_flight(id) {
						return Err(Disabled);
					}
					let next = cx.mutate();
					let sub = &mut next.subs[usize::from(id)];
					sub.want = false;
					sub.live = false;
					next.send(id, Msg::Unsubscribe);
				}
				RelayEvent::Deliver(at) => {
					if at >= self.inbox.len() {
						return Err(Disabled);
					}
					let next = cx.mutate();
					let (id, msg) = next.inbox.remove(at);
					let id = usize::from(id);
					next.joined[id] = msg == Msg::Subscribe;
					match (msg, self.upstream) {
						(Msg::Subscribe, Upstream::Idle) => {
							next.upstream = Upstream::Requested;
							cx.emit(|| Request::Subscribe);
						}
						(Msg::Subscribe, Upstream::Active) => next.subs[id].live = true,
						(Msg::Unsubscribe, Upstream::Requested | Upstream::Active) if next.joined == [false; 3] => {
							next.upstream = Upstream::Idle;
							cx.emit(|| Request::Cancel);
						}
						_ => {}
					}
				}
				RelayEvent::Ack => {
					if self.upstream != Upstream::Requested {
						return Err(Disabled);
					}
					let next = cx.mutate();
					next.upstream = Upstream::Active;
					for (sub, joined) in next.subs.iter_mut().zip(self.joined) {
						sub.live |= joined && sub.want;
					}
				}
			}
			Ok(())
		}

		fn invariant(&self) -> Result<(), &'static str> {
			if (self.upstream != Upstream::Idle) != self.joined.contains(&true) {
				return Err("Dedup");
			}
			let live = self.subs.iter().zip(self.joined);
			if live.clone().any(|(sub, joined)| sub.live && !joined)
				|| self.upstream != Upstream::Active && live.clone().any(|(sub, _)| sub.live)
			{
				return Err("Live");
			}
			if self.bug == Bug::Invariant && self.joined == [true; 3] {
				return Err("AtMostTwo");
			}
			Ok(())
		}

		fn events(&self, out: &mut Vec<RelayEvent>) {
			for id in 0..3 {
				out.extend([RelayEvent::Want(id), RelayEvent::Drop(id)]);
			}
			out.extend((0..self.inbox.len()).map(RelayEvent::Deliver));
			out.push(RelayEvent::Ack);
		}

		fn transition(&self, _: &RelayEvent, next: &Self) -> Result<(), &'static str> {
			let tries: u8 = next.subs.iter().map(|sub| sub.tries).sum();
			let requested = self.upstream == Upstream::Idle && next.upstream == Upstream::Requested;
			if self.bug == Bug::Transition && tries >= 3 && requested {
				return Err("NoChurn");
			}
			Ok(())
		}

		fn quiet(&self) -> Result<(), &'static str> {
			if self.bug == Bug::Quiet {
				Err("Deadlock")
			} else {
				Ok(())
			}
		}
	}

	/// Every state reachable from `init`, by a search sharing nothing with the checker's.
	fn reachable(init: &Relay) -> HashSet<Relay> {
		let mut seen = HashSet::from([init.clone()]);
		let mut todo = vec![init.clone()];
		while let Some(state) = todo.pop() {
			let mut events = Vec::new();
			state.events(&mut events);
			for event in events {
				if let Some(next) = state.next(&event)
					&& seen.insert(next.clone())
				{
					todo.push(next);
				}
			}
		}
		seen
	}

	/// Check that `trace` is a path the relay takes from its initial state, returning its last
	/// state.
	fn replays(trace: &Trace<Relay>) -> Relay {
		assert_eq!(trace.init, Relay::new(trace.init.bug));
		trace.replay().finish()
	}

	/// Whether a step into an already visited state drops the last subscriber.
	fn cancels(before: &Relay, event: &RelayEvent, after: &Relay) -> bool {
		matches!(event, RelayEvent::Deliver(_)) && before.upstream != Upstream::Idle && after.upstream == Upstream::Idle
	}

	/// Every state reachable from a relay, as many as its keys, checked: matching by a key
	/// visits one state of each, and steps out of each.
	#[test]
	fn canonical_visits_one_state_per_key() {
		let init = Relay::new(Bug::None);
		let states = reachable(&init);
		let mut classes = HashMap::new();
		for state in &states {
			classes.entry(state.canonical()).or_insert(state);
		}
		let full = checker(init.clone()).check().unwrap().stats;
		assert_eq!(full.distinct, states.len());
		for exact in [false, true] {
			let reduced = checker(init.clone()).canonical(Relay::canonical);
			let reduced = if exact { reduced } else { reduced.fingerprint() };
			let stats = reduced.check().unwrap().stats;
			assert_eq!(stats.distinct, classes.len());
			assert_eq!(stats.depth, full.depth);
			// Each class steps out of whichever state the search kept as many times as any other.
			assert_eq!(
				stats.generated,
				classes.values().map(|state| state.enabled()).sum::<usize>()
			);
		}
		assert!(
			classes.len() * 3 < states.len(),
			"{} of {}",
			classes.len(),
			states.len()
		);
	}

	/// The relay's rules, each broken: a canonical search reports the same rule after as many
	/// steps as a full one, along a path the relay takes, and finds the same goals as near.
	#[test]
	fn canonical_reports_what_a_full_search_does() {
		for (bug, rule) in [
			(Bug::Invariant, "AtMostTwo"),
			(Bug::Transition, "NoChurn"),
			(Bug::Quiet, "Deadlock"),
		] {
			let full = violation(checker(Relay::new(bug)).check());
			for exact in [false, true] {
				let reduced = checker(Relay::new(bug)).canonical(Relay::canonical);
				let reduced = violation(if exact { reduced } else { reduced.fingerprint() }.check());
				assert_eq!((reduced.rule, full.rule), (rule, rule));
				assert_eq!(reduced.trace().events.len(), full.trace().events.len());
				let last = replays(reduced.trace());
				match bug {
					Bug::Invariant => assert_eq!(last.invariant(), Err(rule)),
					Bug::Transition => {
						let steps = reduced.trace().replay().steps();
						let [.., before, step] = steps.as_slice() else {
							panic!("expected two steps or more");
						};
						assert_eq!(before.state.transition(&step.event, &step.state), Err(rule));
						assert_eq!(step.outputs, ["Subscribe"]);
					}
					_ => assert_eq!(last.enabled(), 0),
				}
			}
		}
		let all_live = |relay: &Relay| relay.subs.iter().all(|sub| sub.live);
		let full = checker(Relay::new(Bug::None)).find(all_live).unwrap().unwrap();
		let reduced = checker(Relay::new(Bug::None))
			.canonical(Relay::canonical)
			.find(all_live)
			.unwrap()
			.unwrap();
		assert_eq!(reduced.events.len(), full.events.len());
		assert!(all_live(&replays(&reduced)));
		let full = checker(Relay::new(Bug::None)).find_step(cancels).unwrap().unwrap();
		let reduced = checker(Relay::new(Bug::None))
			.canonical(Relay::canonical)
			.find_step(cancels)
			.unwrap()
			.unwrap();
		assert_eq!(reduced.events.len(), full.events.len());
		assert_eq!(replays(&reduced).upstream, Upstream::Idle);
		let never = |relay: &Relay| relay.subs.iter().any(|sub| sub.tries > 2);
		assert!(
			checker(Relay::new(Bug::None))
				.canonical(Relay::canonical)
				.find(never)
				.unwrap()
				.is_none()
		);
	}

	/// On several threads, which state of a key a level keeps depends on which thread reaches
	/// it first, yet the counts are one thread's, and the trace is one thread's own.
	#[test]
	fn canonical_threads_report_what_one_thread_does() {
		let events = |trace: &Trace<Relay>| trace.events.clone();
		let all_live = |relay: &Relay| relay.subs.iter().all(|sub| sub.live);
		for exact in [false, true] {
			let one = |bug| {
				let checker = checker(Relay::new(bug)).canonical(Relay::canonical);
				if exact { checker } else { checker.fingerprint() }
			};
			let many = |bug, threads| spread(one(bug), threads);
			let expected = one(Bug::None).check().unwrap().stats;
			let expected_finds = [
				one(Bug::None).find(all_live),
				one(Bug::None).find_quiet(|_| true),
				one(Bug::None).find_step(cancels),
			]
			.map(|found| events(&found.unwrap().unwrap()));
			for threads in [1, 3, 8] {
				let stats = many(Bug::None, threads).check().unwrap().stats;
				assert_eq!(
					(stats.distinct, stats.generated, stats.depth),
					(expected.distinct, expected.generated, expected.depth)
				);
				let report = many(Bug::None, threads)
					.cover("live", all_live)
					.cover_quiet("quiet", |_| true)
					.cover_step("cancel", cancels)
					.check()
					.unwrap();
				let got = report.witnesses().iter().map(|witness| events(&witness.path));
				assert_eq!(got.collect::<Vec<_>>(), expected_finds);
				let found = [
					many(Bug::None, threads).find(all_live),
					many(Bug::None, threads).find_quiet(|_| true),
					many(Bug::None, threads).find_step(cancels),
				];
				assert_eq!(found.map(|found| events(&found.unwrap().unwrap())), expected_finds);
				for bug in [Bug::Invariant, Bug::Transition, Bug::Quiet] {
					let expected = violation(one(bug).check());
					let got = violation(many(bug, threads).check());
					assert_eq!(
						(got.rule, events(got.trace())),
						(expected.rule, events(expected.trace()))
					);
				}
			}
		}
	}

	#[test]
	fn errors_debug_as_they_display() {
		let same = |error: Error<Trace<Colliding>>, start: &str| {
			let text = error.to_string();
			assert!(text.starts_with(start), "{text}");
			assert_eq!(format!("{error:?}"), text);
			let payload = match &error {
				Error::Violation(violation) => format!("{violation:?}"),
				Error::Exceeded(exceeded) => format!("{exceeded:?}"),
				Error::Uncovered(uncovered) => format!("{uncovered:?}"),
			};
			assert_eq!(payload, text);
		};
		let exit = || checker(Colliding { at: 0, exit: true });
		let back = || checker(Colliding { at: 0, exit: false });
		same(exit().check().unwrap_err(), "NoThree broken after 2 steps:\n0: ");
		same(exit().max_states(1).check().unwrap_err(), "States(1) exceeded after 1 ");
		same(
			back().cover("never", |_| false).check().unwrap_err(),
			"uncovered goals [\"never\"]",
		);
		let one = Property::eventually("AtOne", |c: &Colliding| c.at == 1);
		same(
			back().live(&[one]).unwrap_err(),
			"AtOne broken by a lasso of 0 steps that then",
		);
	}

	#[test]
	fn error_accessors_distinguish_violations_from_other_failures() {
		// Safety violation: `violation`, `into_violation`, and `rule` return the broken rule.
		let err = checker(Relay::new(Bug::Invariant)).check().unwrap_err();
		assert_eq!(err.rule(), Some("AtMostTwo"));
		assert_ne!(err.rule(), Some("NoChurn"));
		let borrowed_len = err.violation().unwrap().trace().events.len();
		assert_eq!(err.violation().unwrap().rule, "AtMostTwo");
		let owned = err.into_violation().unwrap();
		assert_eq!(owned.rule, "AtMostTwo");
		assert_eq!(owned.trace().events.len(), borrowed_len);

		// Liveness violation: `rule` and `violation` expose the broken property and its lasso.
		#[derive(Clone, Debug, PartialEq, Eq, Hash)]
		struct Stuck(bool);
		impl Machine for Stuck {
			type Event = ();
			fn step(&self, (): (), _: &mut Step<'_, Self>) -> Result<(), Disabled> {
				if self.0 { Err(Disabled) } else { Ok(()) }
			}

			fn events(&self, out: &mut Vec<()>) {
				out.push(());
			}
			fn quiet(&self) -> Result<(), &'static str> {
				Ok(())
			}
		}
		impl Fair for Stuck {
			type Class = ();
			fn fairness(&self, (): &(), _: &Self, out: &mut Vec<Fairness>) {
				out.push(Fairness::Unfair);
			}
		}
		let reaches_done = Property::eventually("ReachesDone", |s: &Stuck| s.0);
		let live_err = checker(Stuck(false)).live(&[reaches_done]).unwrap_err();
		assert_eq!(live_err.rule(), Some("ReachesDone"));
		assert_ne!(live_err.rule(), Some("OtherProperty"));
		assert!(live_err.violation().unwrap().is_lasso());
		let live_owned = live_err.into_violation().unwrap();
		assert_eq!(live_owned.rule, "ReachesDone");
		assert!(live_owned.is_lasso());

		// Passing search: negative control fails because there is no error or rule.
		let ok = checker(Relay::new(Bug::None)).check();
		assert_eq!(ok.as_ref().err().and_then(Error::rule), None);

		// Exceeded bound: not a violation, so accessors return `None` on both `check` and `live`.
		let exceeded = checker(Relay::new(Bug::Invariant)).max_states(1).check().unwrap_err();
		assert!(matches!(exceeded, Error::Exceeded(_)));
		assert_eq!(exceeded.rule(), None);
		assert!(exceeded.violation().is_none());
		assert!(exceeded.into_violation().is_none());

		let live_exceeded = checker(Stuck(false))
			.max_states(0)
			.live(&[Property::eventually("ReachesDone", |s: &Stuck| s.0)])
			.unwrap_err();
		assert!(matches!(live_exceeded, Error::Exceeded(_)));
		assert_eq!(live_exceeded.rule(), None);
		assert!(live_exceeded.violation().is_none());
		assert!(live_exceeded.into_violation().is_none());

		// Uncovered goals: not a violation, so accessors return `None`.
		let uncovered = checker(Stuck(true)).cover("never", |_| false).check().unwrap_err();
		assert!(matches!(uncovered, Error::Uncovered(_)));
		assert_eq!(uncovered.rule(), None);
		assert!(uncovered.violation().is_none());
		assert!(uncovered.into_violation().is_none());
	}
}
