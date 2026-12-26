//! The results klaw returns, read as one document and its paths.

use std::borrow::Cow;
use std::fmt;
use std::iter::Chain;
use std::slice;

use klaw::history::{self, History};
use klaw::{
	Bound, Counterexample, Error, Exceeded, Machine, Reached, Replay, ReplayCx, Report, Stats, Trace, Violation,
	ViolationKind, Walk,
};

/// A result to export: what a check, `live`, `properties`, or [`klaw::walk()`] returns, or the
/// [`Report`], [`Error`], [`Violation`], [`Exceeded`], or [`Trace`] in it.
///
/// Of a `find`, export the witness in its `Ok(Some(_))` or the [`Exceeded`] in its `Err`. Its
/// `Ok(None)` is no document: it checks no rules, so it cannot say that they hold.
///
/// ```compile_fail,E0277
/// # use klaw::{Disabled, Machine, Step};
/// # #[derive(Clone, Debug, PartialEq, Eq, Hash)]
/// # struct Idle;
/// # impl Machine for Idle {
/// #     type Event = ();
/// #     fn events(&self, _: &mut Vec<()>) {}
/// #     fn step(&self, (): (), _: &mut Step<'_, Self>) -> Result<(), Disabled> { Err(Disabled) }
/// # }
/// let found = klaw::checker(Idle).find(|_| false).unwrap();
/// klaw_trace::to_json(&found); // An `Option`, which may be `None`.
/// ```
///
/// A history search returns only events, so its steps have no states unless it is
/// [`Observed`]. Only this crate implements it.
pub trait Source: Open {}

impl<R: Open + ?Sized> Source for R {}

/// A [history search](mod@klaw::history)'s result with the model it searched, which replays every
/// history on the way to a verdict to show what the model observed of it.
///
/// ```
/// use klaw::{Disabled, History, ReplayCx};
///
/// struct Count;
///
/// impl History for Count {
///     type Event = ();
///     type Observation = usize;
///
///     fn events(&self, _: &[()], _: &usize, out: &mut Vec<()>) {
///         out.push(());
///     }
///
///     fn replay(&self, history: &[()], cx: &mut ReplayCx) -> Result<usize, Disabled> {
///         cx.require(history.len() < 3, "Few");
///         Ok(history.len())
///     }
/// }
///
/// let result = klaw::history(Count).up_to(5).check();
/// let json = klaw_trace::to_json(&klaw_trace::Observed::new(&Count, &result));
/// assert!(json.contains(r#""diff":[{"path":"","op":"changed","before":2,"after":3}]"#));
/// ```
pub struct Observed<'a, H, R: ?Sized> {
	model: &'a H,
	result: &'a R,
}

impl<'a, H: History, R: ?Sized> Observed<'a, H, R> {
	/// Show `result` as `model` observes it. Exporting it panics if the model refuses a history
	/// of `result`, as a deterministic one never does.
	pub fn new(model: &'a H, result: &'a R) -> Self {
		Self { model, result }
	}
}

/// What a result says besides its steps.
pub struct Document<'a, P> {
	pub(crate) outcome: &'static str,
	pub(crate) rule: Option<(&'a str, ViolationKind)>,
	pub(crate) bound: Option<Bound>,
	pub(crate) stats: Option<Stats>,
	pub(crate) levels: &'a [usize],
	pub(crate) missing: &'a [Cow<'static, str>],
	pub(crate) reached: &'a [Reached],
	pub(crate) path: Option<Path<'a, P>>,
	pub(crate) witnesses: Vec<(&'a str, &'a P)>,
}

/// The path a result gives, of a `kind` it is also named by.
pub(crate) struct Path<'a, P> {
	pub(crate) kind: &'static str,
	pub(crate) stem: &'a P,
	/// What a lasso repeats.
	pub(crate) cycle: Option<&'a P>,
}

impl<P> Document<'_, P> {
	fn new(outcome: &'static str) -> Self {
		Self {
			outcome,
			rule: None,
			bound: None,
			stats: None,
			levels: &[],
			missing: &[],
			reached: &[],
			path: None,
			witnesses: Vec::new(),
		}
	}
}

/// One step of a path.
pub struct Taken<'a, S, E> {
	pub(crate) before: &'a S,
	pub(crate) event: &'a E,
	pub(crate) after: &'a S,
	pub(crate) outputs: &'a [String],
}

/// Takes a path's steps in order, then those of its cycle.
pub trait Cursor {
	/// What the path's steps reach.
	type State;
	/// What takes them.
	type Event;

	/// The state reached, or `None` where the path has only events.
	fn state(&self) -> Option<&Self::State>;

	/// Take the next step, or `None` at the end.
	fn step(&mut self) -> Option<Taken<'_, Self::State, Self::Event>>;
}

/// A path being replayed.
pub type Run<'a, S, E> = Box<dyn Cursor<State = S, Event = E> + 'a>;

/// What [`Source`] seals: how to read a result and replay its paths.
pub trait Open {
	/// What a step reaches, such as the machine.
	type State: fmt::Debug;
	/// What takes a step.
	type Event: fmt::Debug;
	/// How the result keeps a path.
	type Path: Steps;

	/// Read everything but the steps.
	fn open(&self) -> Document<'_, Self::Path>;

	/// Replay `path`, one of the document's, and then `cycle`.
	fn run<'a>(&'a self, path: &'a Self::Path, cycle: Option<&'a Self::Path>) -> Run<'a, Self::State, Self::Event>;
}

/// A path as klaw returns it.
pub trait Steps {
	/// What its steps reach.
	type State: fmt::Debug;
	/// What takes them.
	type Event: fmt::Debug;

	/// How many steps it takes.
	fn count(&self) -> usize;

	/// Replay it, and then `cycle`.
	fn run<'a>(&'a self, cycle: Option<&'a Self>) -> Run<'a, Self::State, Self::Event>;
}

/// A result that is read alike whatever path it keeps.
pub trait Verdict {
	/// How it keeps a path.
	type Path: Steps;

	/// Read everything but the steps.
	fn read(&self) -> Document<'_, Self::Path>;
}

impl<R: Verdict + ?Sized> Open for R {
	type State = <R::Path as Steps>::State;
	type Event = <R::Path as Steps>::Event;
	type Path = R::Path;

	fn open(&self) -> Document<'_, Self::Path> {
		self.read()
	}

	fn run<'a>(&'a self, path: &'a Self::Path, cycle: Option<&'a Self::Path>) -> Run<'a, Self::State, Self::Event> {
		path.run(cycle)
	}
}

impl<H, R> Open for Observed<'_, H, R>
where
	H: History,
	H::Observation: fmt::Debug,
	R: Verdict<Path = Vec<H::Event>> + ?Sized,
{
	type State = H::Observation;
	type Event = H::Event;
	type Path = Vec<H::Event>;

	fn open(&self) -> Document<'_, Self::Path> {
		self.result.read()
	}

	fn run<'a>(&'a self, path: &'a Self::Path, cycle: Option<&'a Self::Path>) -> Run<'a, Self::State, Self::Event> {
		let events: Vec<_> = path.iter().chain(cycle.into_iter().flatten()).cloned().collect();
		let after = observe(self.model, &[]);
		Box::new(Observing {
			model: self.model,
			events,
			taken: 0,
			before: None,
			after,
		})
	}
}

impl<M: Machine + fmt::Debug> Steps for Trace<M> {
	type State = M;
	type Event = M::Event;

	fn count(&self) -> usize {
		self.events.len()
	}

	fn run<'a>(&'a self, cycle: Option<&'a Self>) -> Run<'a, M, M::Event> {
		Box::new(Replaying {
			before: self.init.clone(),
			replay: self.replay(),
			cycle: cycle.map(Trace::replay),
		})
	}
}

impl<E: fmt::Debug> Steps for Vec<E> {
	type State = ();
	type Event = E;

	fn count(&self) -> usize {
		self.len()
	}

	fn run<'a>(&'a self, cycle: Option<&'a Self>) -> Run<'a, (), E> {
		let cycle = cycle.map_or(&[][..], Vec::as_slice);
		Box::new(Events(self.iter().chain(cycle)))
	}
}

/// A history's events, whose observations klaw did not keep.
struct Events<'a, E>(Chain<slice::Iter<'a, E>, slice::Iter<'a, E>>);

impl<E> Cursor for Events<'_, E> {
	type State = ();
	type Event = E;

	fn state(&self) -> Option<&()> {
		None
	}

	fn step(&mut self) -> Option<Taken<'_, (), E>> {
		Some(Taken {
			before: &(),
			event: self.0.next()?,
			after: &(),
			outputs: &[],
		})
	}
}

struct Replaying<'a, M: Machine> {
	before: M,
	replay: Replay<'a, M>,
	cycle: Option<Replay<'a, M>>,
}

impl<M: Machine> Cursor for Replaying<'_, M> {
	type State = M;
	type Event = M::Event;

	fn state(&self) -> Option<&M> {
		Some(self.replay.state())
	}

	fn step(&mut self) -> Option<Taken<'_, M, M::Event>> {
		self.before.clone_from(self.replay.state());
		let event = match self.replay.step() {
			Some(event) => event,
			None => {
				// A cycle starts at the state its stem ends in.
				self.replay = self.cycle.take()?;
				self.replay.step()?
			}
		};
		Some(Taken {
			before: &self.before,
			event,
			after: self.replay.state(),
			outputs: self.replay.outputs(),
		})
	}
}

struct Observing<'a, H: History> {
	model: &'a H,
	events: Vec<H::Event>,
	taken: usize,
	before: Option<H::Observation>,
	after: H::Observation,
}

impl<H: History> Cursor for Observing<'_, H> {
	type State = H::Observation;
	type Event = H::Event;

	fn state(&self) -> Option<&H::Observation> {
		Some(&self.after)
	}

	fn step(&mut self) -> Option<Taken<'_, H::Observation, H::Event>> {
		let event = self.events.get(self.taken)?;
		self.taken = self.taken.saturating_add(1);
		let after = observe(self.model, self.events.get(..self.taken)?);
		let before = self.before.insert(std::mem::replace(&mut self.after, after));
		Some(Taken {
			before,
			event,
			after: &self.after,
			outputs: &[],
		})
	}
}

fn observe<H: History>(model: &H, history: &[H::Event]) -> H::Observation {
	let observation = model.replay(history, &mut ReplayCx::default());
	#[expect(clippy::expect_used, reason = "a model that refuses a history it accepted is broken")]
	observation.expect("a recorded history replays: `replay` is not deterministic")
}

fn found<P>(path: &P) -> Document<'_, P> {
	Document {
		path: Some(Path {
			kind: "witness",
			stem: path,
			cycle: None,
		}),
		..Document::new("passed")
	}
}

impl<M: Machine + fmt::Debug> Verdict for Trace<M> {
	type Path = Self;

	fn read(&self) -> Document<'_, Self> {
		found(self)
	}
}

impl<M: Machine + fmt::Debug> Verdict for Walk<M> {
	type Path = Trace<M>;

	fn read(&self) -> Document<'_, Trace<M>> {
		found(self.as_trace())
	}
}

impl<E: fmt::Debug> Verdict for Vec<E> {
	type Path = Self;

	fn read(&self) -> Document<'_, Self> {
		found(self)
	}
}

impl<P: Steps> Verdict for Violation<P> {
	type Path = P;

	fn read(&self) -> Document<'_, P> {
		let path = match &self.path {
			Counterexample::Trace(trace) => Path {
				kind: "trace",
				stem: trace,
				cycle: None,
			},
			Counterexample::Lasso { stem, cycle } => Path {
				kind: "lasso",
				stem,
				cycle: Some(cycle),
			},
		};
		Document {
			rule: Some((self.rule.as_ref(), self.kind)),
			stats: self.stats,
			path: Some(path),
			..Document::new("violation")
		}
	}
}

impl<P: Steps> Verdict for Exceeded<P> {
	type Path = P;

	fn read(&self) -> Document<'_, P> {
		Document {
			bound: Some(self.bound),
			stats: Some(self.stats),
			levels: &self.levels,
			path: Some(Path {
				kind: "trace",
				stem: &self.trace,
				cycle: None,
			}),
			..Document::new("exceeded")
		}
	}
}

/// What a `find` that passes its bound returns.
impl<P: Steps> Verdict for Box<Exceeded<P>> {
	type Path = P;

	fn read(&self) -> Document<'_, P> {
		(**self).read()
	}
}

impl<P: Steps> Verdict for Error<P> {
	type Path = P;

	fn read(&self) -> Document<'_, P> {
		match self {
			Self::Violation(violation) => violation.read(),
			Self::Exceeded(exceeded) => exceeded.read(),
			Self::Uncovered(uncovered) => Document {
				stats: Some(uncovered.stats),
				missing: &uncovered.missing,
				reached: &uncovered.reached,
				..Document::new("uncovered")
			},
			#[expect(clippy::unimplemented, reason = "this crate is built with the klaw beside it")]
			_ => unimplemented!("a kind of error newer than klaw.trace.v1"),
		}
	}
}

impl<M: Machine + fmt::Debug> Verdict for Report<'_, M> {
	type Path = Trace<M>;

	fn read(&self) -> Document<'_, Trace<M>> {
		Document {
			stats: Some(self.stats),
			witnesses: self.witnesses().iter().map(|w| (w.name.as_ref(), &w.path)).collect(),
			..Document::new("passed")
		}
	}
}

impl<E: fmt::Debug> Verdict for history::Report<E> {
	type Path = Vec<E>;

	fn read(&self) -> Document<'_, Vec<E>> {
		Document {
			stats: Some(self.stats),
			witnesses: self.witnesses().iter().map(|w| (w.name.as_ref(), &w.path)).collect(),
			..Document::new("passed")
		}
	}
}

impl<R, P> Verdict for Result<R, Error<P>>
where
	R: Verdict<Path = P>,
	P: Steps,
{
	type Path = P;

	fn read(&self) -> Document<'_, P> {
		match self {
			Ok(report) => report.read(),
			Err(error) => error.read(),
		}
	}
}
