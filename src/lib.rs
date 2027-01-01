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
//! use klaw::{Machine, Step};
//!
//! /// A counter that a reset sends back to zero.
//! #[derive(Clone, Debug, PartialEq, Eq, Hash)]
//! struct Counter {
//!     n: u8,
//!     cap: u8,
//! }
//!
//! #[derive(Clone, Debug, PartialEq, Eq)]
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
//!     fn step(&self, event: &Event, cx: Step<'_, Self>) -> klaw::Transition {
//!         match event {
//!             Event::Inc if self.n == self.cap => return cx.refuse(),
//!             Event::Inc => cx.update(|next| next.n += 1),
//!             Event::Reset => cx.update(|next| next.n = 0),
//!         }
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
//! fn search(target: &u8) -> klaw::Checker<'_, Counter, klaw::builder::Full, klaw::builder::Identity, klaw::builder::Exact, klaw::builder::WithGoals> {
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
//! | A concrete machine stutter-simulates an abstract machine | [`Refinement`] | [`refinement`] |
//! | Code that cannot be cloned, compared, or hashed | [`History`] | [`history()`] and [`Histories::check`] |
//! | Real futures, polled and canceled in every order | [`History`] over [`Tasks`] | [`history()`] and [`Histories::check`] |
//! | One schedule a test chooses | [`Machine`] | [`walk()`] |
//!
//! The checker needs `Clone + Eq + Hash + Debug` state, so the state production keeps, with
//! `Vec`, `BTreeMap`, and `u64` fields, checks as it is, stepped by the methods production calls.
//!
//! [`walk()`] takes a machine through chosen events under the same rules, such as to keep a
//! counterexample as a regression test or to assert that a state refuses an event.
//!
//! A model whose state is the events it accepted, such as production code replayed from
//! scratch that cannot be cloned or hashed, implements [`History`] instead, and
//! [`history()`] checks every such history up to a depth, exactly, with no state matching. A
//! [`Histories::key`] projection can safely merge histories whose audited abstract state is
//! hashable, while the live state remains non-`Clone`.
//! [`Histories::max_depth`] fails if any history goes on past it, and [`Histories::up_to`] leaves
//! longer ones out. A history that no event extends is a deadlock unless [`History::quiet`] accepts
//! it, and [`Histories::cover`] requires named witnesses as [`Checker::cover`] does. Pair
//! [`history()`] with [`Tasks`] to poll and cancel real Rust futures with coalescing wakers and no
//! async runtime.
//!
//! ### Core types and markers
//!
//! A model names the traits [`Machine`], [`Fair`], and [`History`], and can compose machines with
//! the [`Refinement`] adapter. These traits and types take:
//! [`Step`], [`Commit`], [`Transition`], [`Disabled`], [`Fairness`], [`Rules`], and [`HistoryStep`]. A test runs a [`checker`] or
//! [`history()`], passing any [`Property`], and reads the [`Report`] or [`Error`] that comes back,
//! or steps a [`walk()`], which returns the state reached or a [`WalkError`].
//!
//! The rest of a builder's type is markers, which the builder's methods choose and which decide
//! what compiles next. Name them only to store a builder or return one from a function:
//!
//! - [`Checker`]`<'a, M, S, C, A, G, P>`: `S` is [`Full`] on one thread or [`Parallel`] on several, and `C`
//!   is [`Identity`], [`Symmetry`] after [`canonical`](Checker::canonical), or [`Quotient`] after
//!   [`quotient`](Checker::quotient). The audit policy `A` starts [`Exact`]. A reduction or
//!   fingerprint makes it [`Unaudited`] until [`Audited`] or explicitly [`Assumed`]. `G` tracks
//!   whether coverage goals are registered, and `P` tracks whether properties are registered.
//! - [`Property`]`<'a, M, F>`: `F` is [`Graph`] for one [`properties`](Checker::properties) can
//!   check without fairness, or [`Liveness`] for any [`live`](Checker::live) checks. Properties
//!   registered on a builder are scope-neutral, so graph properties can join a live check without
//!   an explicit conversion.
//! - [`Histories`]`<'a, H, D, S, G, A>`: `D` is [`history::Unset`] until a depth is set, then
//!   [`history::DepthPolicy`], `S` is [`Full`] or [`Parallel`] as above, `G` tracks coverage goals,
//!   and `A` tracks whether a state-key reduction is audited or assumed sound. A key is configured
//!   by [`Histories::key`] and must be followed by [`Histories::audit`] or
//!   [`Histories::assume_sound`].
//!
//! A passing search returns a [`Report`] that owns its [witnesses](Report::witnesses).
//! A [`Checker`] returns `Report<Trace<M>>` and [`Histories::check`] returns `Report<Vec<E>>`.
//! Reading a [witness](Report::witness) borrows the path without calling the model again.
//!
//! ## Rules, witnesses, and properties
//!
//! [`Checker::check`] checks the machine's [invariant](Machine::invariant), the rules each step
//! [requires](Commit::require) or its [step rule](Machine::transition) names, and its
//! [quiet-state rule](Machine::quiet), and returns the shortest trace to the first rule broken. As
//! in TLC, a state where no event is enabled is a deadlock unless the machine says what such a
//! state may look like.
//!
//! [`Checker::find`] returns the shortest trace to a state a goal holds in instead, a witness that
//! the search reaches the behavior a rule is about, and [`Checker::cover`] registers named goals
//! that `check` requires while checking the rules. The [`Report`] holds a shortest witness for
//! each. [`cover_quiet`](Checker::cover_quiet) and [`cover_step`](Checker::cover_step) do so for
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
//! `live` checks all of these too, in the same search. Both methods require unique property names
//! and report [`Error::Vacuous`] if a conditional property's trigger never holds in a reachable
//! state, unless that property opts out with [`Property::allow_vacuous`].
//!
//! ## Scaling and reduction
//!
//! The environment bounds the search: offer events that keep the reachable states finite, such as a
//! cap on arrivals, or the search never ends. [`max_states`](Checker::max_states),
//! [`max_depth`](Checker::max_depth), and [`Histories::max_histories`] stop a search that outgrows
//! what it was meant to cover with a trace into the excess and the states admitted at each depth,
//! rather than letting it exhaust memory. [`Checker::on_progress`] and [`Histories::on_progress`]
//! report live counts and let a caller stop a search at a deadline.
//!
//! - **Threads.** [`parallel`](Checker::parallel) and [`threads`](Checker::threads) run `check`,
//!   `find`, `live`, and `properties` on several threads for the same verdict and shortest safety depth, given a
//!   `Send + Sync` machine; [`Histories::parallel`] and [`Histories::threads`] run history `check`,
//!   `cover*`, and `find*` on several threads where each replay takes milliseconds.
//! - **Symmetry.** [`canonical`](Checker::canonical) matches states by a key, visiting one state of
//!   each set sharing it, so a machine with interchangeable parts checks one arrangement of each.
//! - **Quotients.** [`quotient`](Checker::quotient) matches by a key that drops what no behavior
//!   reads, such as how far a clock is past its last deadline, and [`live`](Checker::live) and
//!   [`properties`](Checker::properties) take it too.
//! - **Fingerprints.** [`fingerprint`](Checker::fingerprint) stores a 128-bit hash for each
//!   visited state. On the [four-group SendCreditStreams benchmark](https://github.com/kixel-ai/klaw/tree/main/bench/compare),
//!   single-threaded safety checking without an audit peaked at 412 MiB with fingerprints
//!   and 859 MiB with exact matching. A hash collision can hide a state.
//!
//! ## Soundness and auditing
//!
//! By default the checker keeps a clone of every visited state, or its key, and tells them apart by
//! `Eq`, so it never mistakes a new state for a visited one, even where `Hash` skips a field `Eq` compares.
//! It expands states level by level, so the first trace it finds to a broken rule is a shortest
//! one. To build a trace, klaw records each state's parent and the position of the event
//! that led there. Searches that omit these links on a pass reconstruct them on failure.
//! Every trace replays from the initial state.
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
//! A [`canonical`](Checker::canonical), [`quotient`](Checker::quotient), or
//! [`fingerprint`](Checker::fingerprint) search requires an audit or an explicit
//! [`assume_sound`](Checker::assume_sound) after the last such choice. An audit can
//! also be set first and covers all subsequent choices.
//!
//! [`audit`](Checker::audit) checks the model's side of the bargain before the
//! search: it repeats `events`, `step`, rules, goals, fairness and properties, and panics where
//! they disagree, where unequal states share a fingerprint, where it finds equal states that
//! `Hash` or a [`canonical`](Checker::canonical) or [`quotient`](Checker::quotient) key tells
//! apart, or where states sharing a key behave differently. It keeps every concrete state, so run it on a
//! small instance while developing the model, or cap it with [`audit_limit`](Checker::audit_limit).
//! When the reduced graph is finite but concrete histories or clocks grow without bound,
//! [`audit_merges`](Checker::audit_merges) checks one step from each key's representative.
//! It misses differences hidden by `Eq` or only visible deeper along a merged path.
//!
//! [`Histories::audit`] instead repeats `init`, `step`, `events`, and the rule checks
//! during the search and, for keyed histories, compares each merged history's offers, rules,
//! goals, quietness, and outgoing keys with its representative. It panics where acceptance or an
//! observable result differs. Neither can prove purity.
//!
//! ## WebAssembly
//!
//! klaw builds for `wasm32-unknown-unknown`. Serial searches use the same offer order
//! there. Parallel checker runs may choose different shortest paths on ties.
//!
//! - Without the `atomics` target feature there are no threads, so [`Checker::parallel`] and
//!   [`Histories::parallel`] search on one, and [`Checker::threads`] and [`Histories::threads`]
//!   panic if asked for more.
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
mod chunks;
mod coverage;
mod error;
mod hash;
pub mod history;
mod liveness;
mod matching;
#[cfg(test)]
mod oracle;
mod panic;
mod parallel;
mod progress;
mod refine;
mod search;
mod step;
pub mod tasks;
mod trace;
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

// `tests/common/`, which the unit tests share with the integration suites, names the crate `klaw`.
#[cfg(test)]
extern crate self as klaw;

#[cfg(test)]
use builder::WithGoals;
use builder::{Assumed, AuditReady, Audited, CanAudit, Exact, IntoProperty, Unaudited, WeakenAudit};
use builder::{Full, GraphProperties, Identity, NoGoals, NoProperties, Parallel, PropertySet, Quotient, Symmetry};
pub use coverage::{Reached, Report, Uncovered, Witness};
pub use error::{
	Bound, Counterexample, Error, Exceeded, LassoFairness, LassoFairnessDisabledWeak, LassoFairnessNeverEnabled,
	LassoFairnessTaken, Vacuous, Violation, ViolationKind,
};
pub use history::{
	Histories, History, HistoryCommit, HistoryStep, HistoryWalk, HistoryWalkError, Rules, history, walk_history,
};
pub use liveness::{Fair, Fairness, Graph, Liveness, Property};
pub use progress::{Progress, SearchPhase};
pub use refine::{EarlyQuiet, EventMapping, Existential, Mapped, Refinement, refinement};
pub use step::{Commit, Step, Transition};
pub use tasks::{TaskHandle, TaskId, TaskState, TaskStep, Tasks};
pub use trace::{Replay, Trace, TraceStep};
pub use walk::{NotQuiet, Refusal, Walk, WalkError, walk};

impl<'a, M, F> IntoProperty<'a, M, F> for Property<'a, M, F> {
	fn into_property(self) -> Property<'a, M, F> {
		self
	}
}

impl<'a, M, F> builder::sealed::IntoProperty<'a, M, F> for Property<'a, M, F> {}

impl<'a, M, F> IntoProperty<'a, M, F> for &Property<'a, M, F> {
	fn into_property(self) -> Property<'a, M, F> {
		self.clone()
	}
}

impl<'a, M, F> builder::sealed::IntoProperty<'a, M, F> for &Property<'a, M, F> {}

use std::borrow::Cow;
use std::fmt;
use std::hash::Hash;
use std::marker::PhantomData;
use std::ops::ControlFlow;

use coverage::{Goal, Goals, Offer, quiet, state, step};
use matching::{Canonical, Visited, matching};
use progress::Hook;
use search::{At, Audit, Bounds, Check, Find, Mode, Names, Run, SPREAD};

/// A pure state machine, a value advanced one event at a time, with the environment offering its
/// events, so the checker can enumerate every step.
///
/// Its `Eq` must compare every field that steps or rules read. Its `Hash` must feed equal states
/// alike, but may skip some fields, at the cost of slower lookups, unless the checker matches by [`fingerprint`](Checker::fingerprint),
/// which takes states that hash the same input to be equal.
pub trait Machine: Clone + Eq + Hash + fmt::Debug {
	/// What the environment tells the machine.
	type Event: Clone + Eq + fmt::Debug;

	/// Push each event that may be enabled here once. [`Step::refuse`] rejects an extra offer
	/// without cloning the state. Equal states must push the same events in the same order.
	/// A trace replays each step by
	/// its event's position here, and the checker panics where a replay goes another way.
	fn events(&self, out: &mut Vec<Self::Event>);

	/// Take `event` by consuming `cx`, or refuse it where it cannot happen.
	/// Use [`Step::update`] for a simple change, [`Step::try_update`] for a fallible one,
	/// or [`Step::mutate`] and [`Commit::done`] to record rules and outputs.
	/// [`Step::stay`] explicitly enables an unchanged step.
	///
	/// Only klaw makes a [`Step`]. A test takes chosen events with [`walk()`]; production code, or a
	/// test of typed outputs, should share an inherent method that this calls.
	fn step(&self, event: &Self::Event, cx: Step<'_, Self>) -> Transition;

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
	/// event with [`Step::refuse`] unless it must be accepted, and where the machine is meant to stop,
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
	/// The most states waiting to be expanded at once. A [parallel](Checker::threads)
	/// pass counts the widest level. When a state limit or a panic requires
	/// [serial reconstruction](Checker::threads), its queue is counted instead.
	pub queue: usize,
	/// Offered events refused by [`Machine::step`] or [`History::step`].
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

/// A search from `init`, matching visited states exactly, by `Eq`, until told
/// [`fingerprint`](Checker::fingerprint), and unbounded until told [`max_states`](Checker::max_states) or
/// [`max_depth`](Checker::max_depth).
pub fn checker<'a, M: Machine>(init: M) -> Checker<'a, M> {
	Checker {
		init,
		audit: Audit::Off,
		policy: PhantomData,
		fingerprint: false,
		bounds: Bounds::default(),
		searches: Full,
		goals: Goals::default(),
		progress: Hook::default(),
		canonical: Identity,
		properties: Vec::new(),
		_marker: PhantomData,
	}
}

/// Type-state markers and sealed traits used by the checker builders.
pub mod builder {
	pub use crate::audit::policy::{Assumed, AuditReady, Audited, CanAudit, Exact, Unaudited, WeakenAudit};
	use crate::{Graph, Liveness};

	pub(crate) mod sealed {
		pub trait PropertySet<F> {}
		pub trait LiveProperties {}
		pub trait IntoProperty<'a, M, F> {}
	}

	/// A checker with no registered coverage goals. The [`find`](crate::Checker::find) methods are available
	/// only while this marker is present.
	///
	/// ```compile_fail,E0599
	/// # use klaw::{Machine, Step};
	/// # #[derive(Clone, Debug, PartialEq, Eq, Hash)]
	/// # struct Idle;
	/// # impl Machine for Idle {
	/// #     type Event = ();
	/// #     fn events(&self, _: &mut Vec<()>) {}
	/// #     fn step(&self, _: &(), cx: Step<'_, Self>) -> klaw::Transition { cx.refuse() }
	/// # }
	/// let _ = klaw::checker(Idle).cover("idle", |_| true).find(|_| true);
	/// ```
	#[derive(Clone, Copy, Debug)]
	pub struct NoGoals;

	/// A checker with at least one registered coverage goal.
	#[derive(Clone, Copy, Debug)]
	pub struct WithGoals;

	/// A checker with no registered properties. Register one with [`crate::Checker::property`] or
	/// [`crate::Checker::with_properties`] before calling a property terminal.
	///
	/// ```compile_fail,E0599
	/// # use klaw::{Machine, Step};
	/// # #[derive(Clone, Debug, PartialEq, Eq, Hash)]
	/// # struct Idle;
	/// # impl Machine for Idle {
	/// #     type Event = ();
	/// #     fn events(&self, _: &mut Vec<()>) {}
	/// #     fn step(&self, _: &(), cx: Step<'_, Self>) -> klaw::Transition { cx.refuse() }
	/// # }
	/// let _ = klaw::checker(Idle).properties();
	/// let _ = klaw::checker(Idle).live();
	/// ```
	///
	/// Registering a property also removes the safety and goal-search terminals.
	///
	/// ```compile_fail,E0599
	/// # use klaw::{Machine, Property, Step};
	/// # #[derive(Clone, Debug, PartialEq, Eq, Hash)]
	/// # struct Idle;
	/// # impl Machine for Idle {
	/// #     type Event = ();
	/// #     fn events(&self, _: &mut Vec<()>) {}
	/// #     fn step(&self, _: &(), cx: Step<'_, Self>) -> klaw::Transition { cx.refuse() }
	/// # }
	/// let property = Property::<_, klaw::Graph>::recoverable("Idle", |_| true);
	/// let _ = klaw::checker(Idle).property(property).check();
	/// ```
	#[derive(Clone, Copy, Debug)]
	pub struct NoProperties;

	/// A checker with at least one registered graph-scoped property.
	#[derive(Clone, Copy, Debug)]
	pub struct GraphProperties;

	/// A fairness-scoped property set can only end with [`crate::Checker::live`].
	///
	/// ```compile_fail,E0599
	/// # use klaw::{Fair, Fairness, Machine, Property, Step};
	/// # #[derive(Clone, Debug, PartialEq, Eq, Hash)]
	/// # struct Idle;
	/// # impl Machine for Idle {
	/// #     type Event = ();
	/// #     fn events(&self, _: &mut Vec<()>) {}
	/// #     fn step(&self, _: &(), cx: Step<'_, Self>) -> klaw::Transition { cx.refuse() }
	/// # }
	/// # impl Fair for Idle {
	/// #     type Class = ();
	/// #     fn fairness(&self, _: &(), _: &Self, out: &mut Vec<Fairness>) { out.push(Fairness::Unfair); }
	/// # }
	/// let property = Property::eventually("Idle", |_| true);
	/// let _ = klaw::checker(Idle).property(property).properties();
	/// ```
	#[derive(Clone, Copy, Debug)]
	pub struct LivenessProperties;

	/// A checker with both graph-scoped and fairness-scoped properties. End it with [`crate::Checker::live`].
	///
	/// ```compile_fail,E0599
	/// # use klaw::{Fair, Fairness, Machine, Property, Step};
	/// # #[derive(Clone, Debug, PartialEq, Eq, Hash)]
	/// # struct Idle;
	/// # impl Machine for Idle {
	/// #     type Event = ();
	/// #     fn events(&self, _: &mut Vec<()>) {}
	/// #     fn step(&self, _: &(), cx: Step<'_, Self>) -> klaw::Transition { cx.refuse() }
	/// # }
	/// # impl Fair for Idle {
	/// #     type Class = ();
	/// #     fn fairness(&self, _: &(), _: &Self, out: &mut Vec<Fairness>) { out.push(Fairness::Unfair); }
	/// # }
	/// let graph = Property::<_, klaw::Graph>::recoverable("Idle", |_| true);
	/// let live = Property::eventually("Eventually", |_| true);
	/// let _ = klaw::checker(Idle).property(graph).property(live).properties();
	/// ```
	#[derive(Clone, Copy, Debug)]
	pub struct MixedProperties;

	#[doc(hidden)]
	pub trait PropertySet<F>: sealed::PropertySet<F> {
		type Output;
	}

	#[doc(hidden)]
	pub trait LiveProperties: sealed::LiveProperties {}

	impl LiveProperties for GraphProperties {}
	impl LiveProperties for LivenessProperties {}
	impl LiveProperties for MixedProperties {}

	impl PropertySet<Graph> for NoProperties {
		type Output = GraphProperties;
	}
	impl PropertySet<Liveness> for NoProperties {
		type Output = LivenessProperties;
	}
	impl PropertySet<Graph> for GraphProperties {
		type Output = GraphProperties;
	}
	impl PropertySet<Liveness> for GraphProperties {
		type Output = MixedProperties;
	}
	impl PropertySet<Graph> for LivenessProperties {
		type Output = MixedProperties;
	}
	impl PropertySet<Liveness> for LivenessProperties {
		type Output = LivenessProperties;
	}
	impl<F> PropertySet<F> for MixedProperties {
		type Output = MixedProperties;
	}

	/// A [`crate::Checker`] or [`crate::Histories`] that searches on one thread.
	#[derive(Clone, Copy, Debug)]
	pub struct Full;

	/// A [`crate::Checker`] that matches visited states by the states themselves, rather than by a
	/// [`canonical`](crate::Checker::canonical) or [`quotient`](crate::Checker::quotient) key.
	#[derive(Clone, Copy, Debug)]
	pub struct Identity;

	/// A [`crate::Checker`] that matches visited states by a [`canonical`](crate::Checker::canonical) key.
	#[derive(Clone, Copy, Debug)]
	pub struct Symmetry<F>(pub(crate) F);

	/// A [`crate::Checker`] that matches visited states by a [`quotient`](crate::Checker::quotient) key.
	#[derive(Clone, Copy, Debug)]
	pub struct Quotient<F>(pub(crate) F);

	/// A [`crate::Checker`] or [`crate::Histories`] that searches on several threads, set by [`crate::Checker::threads`] or
	/// [`crate::Histories::threads`].
	#[derive(Clone, Copy, Debug)]
	pub struct Parallel {
		pub(crate) threads: usize,
		/// How many of a level's states or histories are worth each further thread, which tests lower
		/// to 1.
		pub(crate) spread: usize,
	}

	impl sealed::PropertySet<Graph> for NoProperties {}
	impl sealed::PropertySet<Liveness> for NoProperties {}
	impl sealed::PropertySet<Graph> for GraphProperties {}
	impl sealed::PropertySet<Liveness> for GraphProperties {}
	impl sealed::PropertySet<Graph> for LivenessProperties {}
	impl sealed::PropertySet<Liveness> for LivenessProperties {}
	impl<F> sealed::PropertySet<F> for MixedProperties {}
	impl sealed::LiveProperties for GraphProperties {}
	impl sealed::LiveProperties for LivenessProperties {}
	impl sealed::LiveProperties for MixedProperties {}

	/// A property accepted by a checker builder.
	pub trait IntoProperty<'a, M, F>: sealed::IntoProperty<'a, M, F> {
		/// Convert this value into a property owned by the builder.
		fn into_property(self) -> crate::Property<'a, M, F>;
	}
}

/// A search from an initial state, configured and then run by
/// [`check`](Checker::check), [`find`](Checker::find), [`live`](Checker::live), or
/// [`properties`](Checker::properties), where `S` says on how many threads, and `C` what it matches visited states by: [`Identity`],
/// [`Symmetry`], or [`Quotient`]. Only `live` rules out symmetry.
/// `A` is the [audit policy](AuditReady). A search by key or fingerprint needs an
/// [audit](Checker::audit) or an explicit [assumption](Checker::assume_sound).
/// `'a` is what the goals registered by [`cover`](Checker::cover) borrow.
#[must_use = "a checker searches only when run"]
pub struct Checker<'a, M: Machine, S = Full, C = Identity, A = Exact, G = NoGoals, P = NoProperties> {
	pub(crate) goals: Goals<Goal<'a, M>>,
	/// Called on the thread running the search.
	pub(crate) progress: Hook<'a>,
	pub(crate) init: M,
	audit: Audit,
	policy: PhantomData<A>,
	pub(crate) fingerprint: bool,
	pub(crate) bounds: Bounds,
	searches: S,
	canonical: C,
	properties: Vec<liveness::PropertyData<'a, M>>,
	_marker: PhantomData<(G, P)>,
}

impl<'a, M: Machine, S, C, A: CanAudit, G, P> Checker<'a, M, S, C, A, G, P> {
	/// Audit model contracts before the search, retaining every concrete state by equality.
	/// A witness does not stop this extra traversal. Choose one audit per checker.
	/// It covers reductions and fingerprints set before or after it.
	///
	/// [`max_depth`](Checker::max_depth) bounds every concrete state audited, but
	/// [`max_states`](Checker::max_states) counts [`canonical`](Checker::canonical) or
	/// [`quotient`](Checker::quotient) keys, so that every state sharing an admitted key is audited. Where infinitely many share one,
	/// bound this audit by `max_depth` or [`audit_limit`](Checker::audit_limit), or check just
	/// the reduced graph's merges with [`audit_merges`](Checker::audit_merges).
	///
	/// # Panics
	///
	/// On inconsistent events, steps, rules or goals, differing behavior among states sharing a
	/// key, equal states with unequal keys, or, under [`fingerprint`](Checker::fingerprint),
	/// unequal states sharing one. On a concrete state whose clone compares or hashes
	/// differently, even under a reduction, or equal states or keys found to feed `Hash` different input.
	/// For both states and keys, the audit checks pairs a step apart and compares new entries
	/// with the first 256 and a fixed-seed sample of up to 256 later entries. Conflicts between
	/// later entries can go undetected. Under
	/// [`live`](Checker::live) or [`properties`](Checker::properties), also on inconsistent property
	/// predicates, and under `live` on inconsistent fairness or a class promised both weak and
	/// strong fairness. The audit compares offers by `Eq` and rejects duplicate equal events.
	/// [Emitted](Commit::emit) outputs need stable `Debug` text. Repeating calls can expose nondeterminism
	/// but cannot prove purity.
	pub fn audit(self) -> Checker<'a, M, S, C, Audited, G, P> {
		self.audited(Audit::Full)
	}

	/// [`audit`](Checker::audit) only the first `max_concrete_states` states breadth-first,
	/// counting each concrete state rather than its key,
	/// and leave the search that follows unbounded. This keeps a large model's audit cheap
	/// enough to leave on, but says nothing of the states past the limit.
	///
	/// # Panics
	///
	/// If `max_concrete_states` is zero, or as [`audit`](Checker::audit) does within the limit.
	pub fn audit_limit(self, max_concrete_states: usize) -> Checker<'a, M, S, C, Audited, G, P> {
		assert!(max_concrete_states > 0, "`audit_limit` must be greater than zero");
		self.audited(Audit::Limit(max_concrete_states))
	}

	fn audited(mut self, audit: Audit) -> Checker<'a, M, S, C, Audited, G, P> {
		self.audit = audit;
		self.policy()
	}
}

impl<'a, M: Machine, S, C, G, P> Checker<'a, M, S, C, Unaudited, G, P> {
	/// Skip auditing for this search, for example after auditing the same reduction and
	/// `Hash` implementation on a smaller instance. A bad key or a fingerprint collision
	/// can hide a violation. Each further reduction or fingerprint needs a fresh choice.
	pub fn assume_sound(self) -> Checker<'a, M, S, C, Assumed, G, P> {
		self.policy()
	}
}

impl<'a, M: Machine, S, C, A: WeakenAudit, G, P> Checker<'a, M, S, C, A, G, P> {
	/// Tell visited states apart by a 128-bit fingerprint of their `Hash` instead of keeping
	/// a clone of each for `Eq`. On the [four-group SendCreditStreams benchmark](https://github.com/kixel-ai/klaw/tree/main/bench/compare),
	/// fingerprints used 48% of exact matching's peak memory for safety and 56% for liveness
	/// on one thread without an audit. For tiny states with cheap steps, hashing can take longer than `Eq`. A
	/// [`canonical`](Checker::canonical) or [`quotient`](Checker::quotient) search fingerprints
	/// each state's key.
	///
	/// `Hash` must feed the hasher every field that `Eq` compares: a fingerprint of any width
	/// merges unequal states that hash the same input, leaving all but the first unchecked.
	/// [`audit`](Checker::audit) panics where two do. Otherwise a collision among `n` states has
	/// a chance of about `n² / 2¹²⁹`.
	pub fn fingerprint(mut self) -> Checker<'a, M, S, C, A::Next, G, P> {
		self.fingerprint = true;
		self.policy()
	}
}

impl<'a, M: Machine, S, C, A, G, P> Checker<'a, M, S, C, A, G, P> {
	fn with_markers<A2, G2, P2>(self) -> Checker<'a, M, S, C, A2, G2, P2> {
		Checker {
			init: self.init,
			audit: self.audit,
			policy: PhantomData,
			fingerprint: self.fingerprint,
			bounds: self.bounds,
			searches: self.searches,
			goals: self.goals,
			progress: self.progress,
			canonical: self.canonical,
			properties: self.properties,
			_marker: PhantomData,
		}
	}

	fn policy<B>(self) -> Checker<'a, M, S, C, B, G, P> {
		self.with_markers()
	}

	/// Admit at most `n` distinct states, ending with [`Error::Exceeded`] once a step reaches
	/// past them and every admitted state is checked, as [`Exceeded`] details. With `n` zero,
	/// nothing is admitted or checked, and every [`Stats`] count is zero.
	pub fn max_states(mut self, n: usize) -> Self {
		self.bounds.states = Some(n);
		self
	}

	/// Admit no state more than `d` steps from the initial one, ending with [`Error::Exceeded`]
	/// once a step reaches past them and every admitted state is checked, as [`Exceeded`]
	/// details.
	pub fn max_depth(mut self, d: usize) -> Self {
		self.bounds.depth = Some(d);
		self
	}

	fn add_property<F, Q>(mut self, property: liveness::Property<'a, M, F>) -> Checker<'a, M, S, C, A, G, Q> {
		assert!(
			!self.properties.iter().any(|other| other.name() == &property.name),
			"duplicate property {:?}",
			property.name
		);
		self.properties.push(property.into_data());
		self.with_markers()
	}

	#[allow(
		clippy::type_complexity,
		reason = "the terminal fixes the property scope while consuming the builder"
	)]
	pub(crate) fn take_properties<F>(
		mut self,
	) -> (
		Checker<'a, M, S, C, A, G, GraphProperties>,
		Vec<liveness::Property<'a, M, F>>,
	) {
		let properties = std::mem::take(&mut self.properties)
			.into_iter()
			.map(liveness::PropertyData::into_property::<F>)
			.collect();
		(self.with_markers(), properties)
	}
}

impl<'a, M: Machine, S, C, A, G, P> Checker<'a, M, S, C, A, G, P> {
	/// Add a property. Call [`properties`](Checker::properties) or [`live`](Checker::live) after
	/// registering at least one property.
	///
	/// # Panics
	///
	/// If another registered property has the same name.
	pub fn property<F>(
		self,
		property: impl IntoProperty<'a, M, F>,
	) -> Checker<'a, M, S, C, A, G, <P as PropertySet<F>>::Output>
	where
		P: PropertySet<F>,
	{
		self.add_property(property.into_property())
	}

	/// Register a non-empty collection of properties.
	///
	/// # Panics
	///
	/// If `properties` is empty, or if a property has the same name as one already registered or
	/// another property in this collection.
	pub fn with_properties<F, I>(self, properties: I) -> Checker<'a, M, S, C, A, G, <P as PropertySet<F>>::Output>
	where
		P: PropertySet<F>,
		I: IntoIterator,
		I::Item: IntoProperty<'a, M, F>,
	{
		let mut properties = properties.into_iter();
		let first = properties
			.next()
			.expect("with_properties requires at least one property");
		let mut next = self.add_property(first.into_property());
		for property in properties {
			next = next.add_property(property.into_property());
		}
		next
	}
}

impl<'a, M: Machine, S, A: WeakenAudit, G, P> Checker<'a, M, S, Identity, A, G, P> {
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
	/// The keys must name a symmetry of the machine, which [audit](Checker::audit) can test.
	/// States sharing a key must agree on the [invariant](Machine::invariant), the
	/// [quiet rule](Machine::quiet), every [goal](Checker::cover) or [search target](Checker::find),
	/// and every state predicate in [graph properties](Checker::properties). Renaming one state
	/// into another with its key must rename its [events](Machine::events), each enabled where
	/// its original is, into steps reaching states that share keys and break the
	/// same rules, by [`Commit::rule`] or [`transition`](Machine::transition). So states sharing a key take as many steps into
	/// each other key, and refuse as many events. A key that merges states which are not
	/// symmetric leaves some reachable states unchecked.
	///
	/// ```
	/// use klaw::{Machine, Step};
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
	///     fn step(&self, worker: &usize, cx: Step<'_, Self>) -> klaw::Transition {
	///         if self.0[*worker] == 2 {
	///             return cx.refuse();
	///         }
	///         cx.update(|next| next.0[*worker] += 1)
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
	/// let done = klaw::Property::recoverable("Done", |pool: &Pool| pool.0 == [2; 3]);
	/// let stats = klaw::checker(Pool([0; 3])).canonical(sorted).audit().property(done).properties().unwrap().stats;
	/// assert_eq!(stats.distinct, 10);
	/// ```
	///
	/// A symmetry may rename a state's fairness classes along with its parts, so
	/// [`live`](Checker::live) requires an unreduced search or a [`quotient`](Checker::quotient).
	///
	/// ```compile_fail,E0599
	/// # use klaw::{Fair, Fairness, Machine, Step};
	/// # #[derive(Clone, Debug, PartialEq, Eq, Hash)]
	/// # struct Idle;
	/// # impl Machine for Idle {
	/// #     type Event = ();
	/// #     fn events(&self, _: &mut Vec<()>) {}
	/// #     fn step(&self, _: &(), cx: Step<'_, Self>) -> klaw::Transition {
	/// #         cx.refuse()
	/// #     }
	/// # }
	/// # impl Fair for Idle {
	/// #     type Class = ();
	/// #     fn fairness(&self, (): &(), _: &Self, out: &mut Vec<Fairness>) {
	/// #         out.push(Fairness::Unfair);
	/// #     }
	/// # }
	/// let property = klaw::Property::settles("Idle", |_: &Idle| true);
	/// let _ = klaw::checker(Idle).canonical(|_: &Idle| ()).audit().property(property).live();
	/// ```
	///
	/// ```compile_fail,E0599
	/// # use klaw::{Fair, Fairness, Machine, Step};
	/// # #[derive(Clone, Debug, PartialEq, Eq, Hash)]
	/// # struct Idle;
	/// # impl Machine for Idle {
	/// #     type Event = ();
	/// #     fn events(&self, _: &mut Vec<()>) {}
	/// #     fn step(&self, _: &(), cx: Step<'_, Self>) -> klaw::Transition {
	/// #         cx.refuse()
	/// #     }
	/// # }
	/// # impl Fair for Idle {
	/// #     type Class = ();
	/// #     fn fairness(&self, (): &(), _: &Self, out: &mut Vec<Fairness>) {
	/// #         out.push(Fairness::Unfair);
	/// #     }
	/// # }
	/// let property = klaw::Property::settles("Idle", |_: &Idle| true);
	/// let _ = klaw::checker(Idle).parallel().canonical(|_: &Idle| ()).audit().property(property).live();
	/// ```
	pub fn canonical<F, K>(self, f: F) -> Checker<'a, M, S, Symmetry<F>, A::Next, G, P>
	where
		F: Fn(&M) -> K,
		K: Clone + Eq + Hash,
	{
		self.reduced(Symmetry(f))
	}

	/// Match visited states by the key `f` maps each to, dropping what no behavior reads, such as
	/// how far a clock is past its last deadline, so a search visits one state of each set sharing
	/// a key. Like [`canonical`](Checker::canonical), this works with [`properties`](Checker::properties)
	/// and returns traces the machine takes. A quotient also supports [`live`](Checker::live).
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
	/// Symmetric peers can use `.quotient(canonical_key).audit().property(property).live()` when
	/// their rules, goals, properties, and fairness classes are invariant, including a global
	/// `WF(Next)` promise.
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
	/// use klaw::{Fair, Fairness, Machine, Property, Step};
	///
	/// /// A clock that never stops, and a timer it fires at 3.
	/// #[derive(Clone, Debug, PartialEq, Eq, Hash)]
	/// struct Timer {
	///     now: u64,
	///     fired: bool,
	/// }
	///
	/// #[derive(Clone, Debug, PartialEq, Eq)]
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
	///     fn step(&self, event: &Event, cx: Step<'_, Self>) -> klaw::Transition {
	///         match event {
	///             Event::Tick => cx.update(|next| next.now += 1),
	///             Event::Fire if self.now >= 3 && !self.fired => cx.update(|next| next.fired = true),
	///             Event::Fire => return cx.refuse(),
	///         }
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
	/// // Audit merges across the five keys even though the clock keeps ticking.
	/// let stats = timer().audit_merges().property(fires).live().unwrap().stats;
	/// assert_eq!(stats.distinct, 5);
	///
	/// // The clock ticks on past the deadline, though the key stays the same.
	/// let stops = Property::steps_settle("Stops", |a: &Timer, b| a.now == b.now);
	/// assert!(timer().audit_merges().property(stops).live().is_err());
	/// ```
	pub fn quotient<F, K>(self, f: F) -> Checker<'a, M, S, Quotient<F>, A::Next, G, P>
	where
		F: Fn(&M) -> K,
		K: Clone + Eq + Hash,
	{
		self.reduced(Quotient(f))
	}

	fn reduced<C>(self, canonical: C) -> Checker<'a, M, S, C, A::Next, G, P> {
		Checker {
			init: self.init,
			audit: self.audit,
			policy: PhantomData,
			fingerprint: self.fingerprint,
			bounds: self.bounds,
			searches: self.searches,
			goals: self.goals,
			progress: self.progress,
			canonical,
			properties: self.properties,
			_marker: PhantomData,
		}
	}
}

impl<'a, M: Machine + Send + Sync, S, C, A, G, P> Checker<'a, M, S, C, A, G, P> {
	/// Search on as many threads as the host runs at once
	/// ([`available_parallelism`](std::thread::available_parallelism), or one where that is
	/// unknown, as on WASM), as [`threads`](Checker::threads) does.
	///
	/// ```
	/// # use klaw::{Fair, Fairness, Machine, Step};
	/// # #[derive(Clone, Debug, PartialEq, Eq, Hash)]
	/// # struct Idle;
	/// # impl Machine for Idle {
	/// #     type Event = ();
	/// #     fn events(&self, _: &mut Vec<()>) {}
	/// #     fn step(&self, _: &(), cx: Step<'_, Self>) -> klaw::Transition {
	/// #         cx.refuse()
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
	/// klaw::checker(Idle).parallel().property(idle).live().unwrap();
	/// ```
	///
	/// # Panics
	///
	/// As [`threads`](Checker::threads).
	pub fn parallel(self) -> Checker<'a, M, Parallel, C, A, G, P> {
		self.threads(std::thread::available_parallelism().map_or(1, |n| n.get()))
	}

	/// Search on `n` threads with [`check`](Checker::check), [`find`](Checker::find),
	/// [`properties`](Checker::properties) or [`live`](Checker::live). Only `live` rules out
	/// [`canonical`](Checker::canonical).
	///
	/// Workers finish each breadth-first level before expanding the next. Unless
	/// [`on_progress`](Checker::on_progress) stops it, the search gives the same verdict
	/// and visits the same distinct states on a complete pass. Safety traces and witnesses
	/// are shortest, and fair lassos have shortest stems. Ties can differ between runs,
	/// including which rule breaks at the same depth. Use the serial checker for offer order.
	///
	/// [`Stats::queue`] counts the widest level on a parallel pass. Counts at a violation
	/// reflect the work done in its level. Under a [`quotient`](Checker::quotient),
	/// [`Stats::generated`] and [`Stats::refused`] count the steps of whichever representative
	/// a worker reached first. If [`max_states`](Checker::max_states) cuts a level partway,
	/// one thread searches again from the initial state to recover the serial prefix. This can
	/// cost a full serial search. Progress restarts and can still be interrupted.
	/// A search cut by [`max_depth`](Checker::max_depth), or by `max_states` between two levels,
	/// does not search again in serial order unless a callback panics. It can ask fairness, step
	/// predicates and goals about more steps between admitted states than one thread does.
	///
	/// A [`check`](Checker::check) without coverage goals omits parent links during its initial
	/// pass, rebuilding them only when a failure, bound or interruption needs a trace. A check with
	/// coverage goals, and every [`find`](Checker::find), keeps each state's parent and event position as
	/// it goes. A worker panic can require serial replay, which `on_progress` can interrupt only
	/// if a coverage goal panicked. The machine must be
	/// `Send + Sync`, a [`find`](Checker::find) goal and a
	/// [`canonical`](Checker::canonical) or [`quotient`](Checker::quotient) closure `Sync`, and its keys
	/// and a [`Fair::Class`] `Send`. The threads get Rust's default
	/// stack size, which `RUST_MIN_STACK` raises for a machine that recurses deeply.
	///
	/// ```
	/// # use klaw::{Fair, Fairness, Machine, Step};
	/// # #[derive(Clone, Debug, PartialEq, Eq, Hash)]
	/// # struct Idle;
	/// # impl Machine for Idle {
	/// #     type Event = ();
	/// #     fn events(&self, _: &mut Vec<()>) {}
	/// #     fn step(&self, _: &(), cx: Step<'_, Self>) -> klaw::Transition {
	/// #         cx.refuse()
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
	/// let threads = 4usize;
	/// klaw::checker(Idle).threads(threads).check().unwrap();
	/// let idle = klaw::Property::settles("Idle", |_: &Idle| true);
	/// klaw::checker(Idle).threads(threads).property(idle).live().unwrap();
	/// ```
	///
	/// # Panics
	///
	/// If `n` is zero, or if `n` is more than one on WASM without the `atomics` target feature,
	/// which has no threads.
	pub fn threads(self, n: usize) -> Checker<'a, M, Parallel, C, A, G, P> {
		assert!(n > 0, "`threads` must be greater than zero");
		#[cfg(all(target_family = "wasm", not(target_feature = "atomics")))]
		assert!(
			n == 1,
			"this WASM target cannot start threads: check on one, as `.parallel()` does here, not {n}"
		);
		Checker {
			init: self.init,
			audit: self.audit,
			policy: self.policy,
			fingerprint: self.fingerprint,
			bounds: self.bounds,
			searches: Parallel {
				threads: n,
				spread: SPREAD,
			},
			goals: self.goals,
			progress: self.progress,
			canonical: self.canonical,
			properties: self.properties,
			_marker: PhantomData,
		}
	}
}

impl<M: Machine, S, C, A, G, P> Checker<'_, M, S, C, A, G, P> {
	fn run<D: Mode>(&self, mode: D) -> Run<'_, M, C, D> {
		Run {
			init: &self.init,
			bounds: self.bounds,
			canonical: &self.canonical,
			mode,
		}
	}
}

impl<'a, M: Machine, S, C, A, G, P> Checker<'a, M, S, C, A, G, P> {
	/// Call `f` on the calling thread before expanding each level and every 4096 states on one
	/// thread. Parallel searches call it at level boundaries and between worker chunks, so the
	/// cadence and the stopping point can vary with the thread count. The callback needs neither
	/// `Send` nor `Sync` and can be set before or after [`threads`](Checker::threads).
	///
	/// Once `f` breaks it is not called again, and the search ends with [`Error::Exceeded`] by
	/// [`Bound::Stopped`], unless it has already found a broken rule, which it reports once it is
	/// done with the level. klaw reads no clock, so bound a search's time here:
	///
	/// ```
	/// # use klaw::{Machine, Step};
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
	///     fn step(&self, _: &(), cx: Step<'_, Self>) -> klaw::Transition {
	///         cx.update(|next| next.0 += 1)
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
	/// The search also calls it before each later [`SearchPhase`]. An
	/// [audit](Checker::audit), which runs first, does not, nor does building coverage witnesses
	/// before returning. The later of two callbacks wins.
	pub fn on_progress(mut self, f: impl FnMut(&Progress<'_>) -> ControlFlow<()> + 'a) -> Self {
		self.progress = Hook::new(f);
		self
	}
}

impl<M: Machine, C: Canonical<M>, A: AuditReady> Checker<'_, M, Full, C, A, NoGoals, NoProperties> {
	/// A shortest path to a state `goal` holds in; `None` once every reachable state is visited
	/// without one, or [`Exceeded`] once a set bound stops the search first. A witness: TLC's
	/// expected-to-fail invariant. Rules broken on the way are ignored. A
	/// [`canonical`](Checker::canonical) or [`quotient`](Checker::quotient) search needs a goal
	/// that answers the same for every state sharing a key.
	///
	/// # Panics
	///
	/// If replay ends somewhere else because [`events`](Machine::events) or `step` is not deterministic.
	/// If the model or `goal` panics, as for [`check`](Checker::check).
	pub fn find(self, goal: impl Fn(&M) -> bool) -> Result<Option<Trace<M>>, Box<Exceeded<Trace<M>>>> {
		self.seek(state(goal), false)
	}

	/// As [`find`](Checker::find), for a state where no event is enabled, whether or not
	/// [`quiet`](Machine::quiet) accepts it.
	pub fn find_quiet(self, goal: impl Fn(&M) -> bool) -> Result<Option<Trace<M>>, Box<Exceeded<Trace<M>>>> {
		self.seek(quiet(goal), false)
	}

	/// As [`find`](Checker::find), for an enabled step, given the state it leaves, its event,
	/// and the state it reaches, whose trace ends with that event. Steps into already visited
	/// states count. The last step may pass a bound, as one breaking the
	/// [step rule](Machine::transition) may.
	pub fn find_step(
		self,
		goal: impl Fn(&M, &M::Event, &M) -> bool,
	) -> Result<Option<Trace<M>>, Box<Exceeded<Trace<M>>>> {
		self.seek(step(goal), true)
	}

	fn seek(
		mut self,
		goal: impl Fn(&Offer<'_, M>) -> bool,
		has_step_goals: bool,
	) -> Result<Option<Trace<M>>, Box<Exceeded<Trace<M>>>> {
		self.validate(false, &[(Cow::Borrowed("find"), Box::new(&goal))], has_step_goals, None);
		let mut nodes = Vec::new();
		let mut progress = std::mem::take(&mut self.progress);
		let run = self.run(Find);
		let goal = Some(|offer: &Offer<'_, M>, _, _, _: Option<&At>| goal(offer));
		let found = matching!(self.fingerprint, K => {
			run.search(goal, Names::NONE, &mut Visited::<C::Key, K>::default(), &mut nodes, &mut progress)
		});
		run.witness(&nodes, found)
	}
}

impl<M, C, A: AuditReady> Checker<'_, M, Parallel, C, A, NoGoals, NoProperties>
where
	M: Machine + Send + Sync,
	C: Canonical<M> + Sync,
	C::Key: Send,
{
	/// As [`find`](Checker::find) on one thread, on the [threads](Checker::threads) set.
	///
	/// # Panics
	///
	/// As on one thread.
	pub fn find(self, goal: impl Fn(&M) -> bool + Sync) -> Result<Option<Trace<M>>, Box<Exceeded<Trace<M>>>> {
		self.seek(state(goal), false)
	}

	/// As [`find`](Checker::find) on several threads, for a state where no event is enabled.
	pub fn find_quiet(self, goal: impl Fn(&M) -> bool + Sync) -> Result<Option<Trace<M>>, Box<Exceeded<Trace<M>>>> {
		self.seek(quiet(goal), false)
	}

	/// As [`find`](Checker::find) on several threads, for an enabled step, as on one thread.
	pub fn find_step(
		self,
		goal: impl Fn(&M, &M::Event, &M) -> bool + Sync,
	) -> Result<Option<Trace<M>>, Box<Exceeded<Trace<M>>>> {
		self.seek(step(goal), true)
	}

	fn seek(
		mut self,
		goal: impl Fn(&Offer<'_, M>) -> bool + Sync,
		has_step_goals: bool,
	) -> Result<Option<Trace<M>>, Box<Exceeded<Trace<M>>>> {
		self.validate(false, &[(Cow::Borrowed("find"), Box::new(&goal))], has_step_goals, None);
		let mut nodes = Vec::new();
		let mut progress = std::mem::take(&mut self.progress);
		let run = self.run(Find);
		let mut goal = goal;
		let found = matching!(self.fingerprint, K => run.parallel::<K>(self.searches, &mut goal, Names::NONE, &mut nodes, &mut progress));
		run.witness(&nodes, found)
	}
}

#[cfg(test)]
mod tests;
