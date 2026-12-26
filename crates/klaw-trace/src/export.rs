//! Writes a result as `klaw.trace.v1`.

use std::ffi::OsStr;
use std::fmt;
use std::fs::File;
use std::hash::Hash;
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};

use klaw::{Bound, Machine, Stats, ViolationKind};

use crate::diff::diff;
use crate::graph::{Graph, explore_by};
use crate::json::{Emitter, Json};
use crate::source::{Cursor, Source, Steps, Taken};
use crate::tasks::Task;
use crate::{FORMAT, debug, tasks};

/// A message one actor sends another in a step, which the viewer draws as an arrow.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Flow {
	/// The actor sending it.
	pub from: String,
	/// The actor it is for, which may be the same one.
	pub to: String,
	/// What it says.
	pub label: String,
	/// Whether it is lost on the way.
	pub dropped: bool,
}

impl Flow {
	/// A message that arrives.
	pub fn new(from: impl Into<String>, to: impl Into<String>, label: impl Into<String>) -> Self {
		Self {
			from: from.into(),
			to: to.into(),
			label: label.into(),
			dropped: false,
		}
	}

	/// The same message, lost on the way.
	pub fn dropped(mut self) -> Self {
		self.dropped = true;
		self
	}
}

type Flows<'a, S, E> = Box<dyn Fn(&S, &E, &S) -> Vec<Flow> + 'a>;
type Snapshot<'a, S> = Box<dyn Fn(&S) -> Vec<Task> + 'a>;
type Explore<'a, S, E> = Box<dyn Fn(Option<&mut dyn Cursor<State = S, Event = E>>) -> Option<Graph> + 'a>;

/// Exports one result with what klaw cannot know of it, such as who sends its messages.
///
/// ```
/// use klaw::{Disabled, Machine, Step};
/// use klaw_trace::{Exporter, Flow};
///
/// #[derive(Clone, Debug, PartialEq, Eq, Hash)]
/// struct Ping {
///     sent: bool,
///     got: bool,
/// }
///
/// #[derive(Clone, Debug, PartialEq)]
/// enum Event {
///     Send,
///     Receive,
/// }
///
/// impl Machine for Ping {
///     type Event = Event;
///
///     fn events(&self, out: &mut Vec<Event>) {
///         out.extend([Event::Send, Event::Receive]);
///     }
///
///     fn step(&self, event: Event, cx: &mut Step<'_, Self>) -> Result<(), Disabled> {
///         match event {
///             Event::Send if !self.sent => cx.mutate().sent = true,
///             Event::Receive if self.sent && !self.got => cx.mutate().got = true,
///             _ => return Err(Disabled),
///         }
///         Ok(())
///     }
/// }
///
/// let init = Ping { sent: false, got: false };
/// let result = klaw::checker(init.clone()).check();
/// let json = Exporter::new(&result)
///     .model_name("ping")
///     .actors(["client", "server"])
///     .with_flow(|_, event, _| match event {
///         Event::Send => vec![],
///         Event::Receive => vec![Flow::new("client", "server", "ping")],
///     })
///     .with_graph(&init, 100)
///     .to_json();
/// klaw_trace::validate(&json).unwrap();
/// ```
pub struct Exporter<'a, R: Source + ?Sized> {
	source: &'a R,
	model_name: Option<String>,
	elapsed_ms: Option<u64>,
	matching: Option<String>,
	actors: Vec<String>,
	flow: Option<Flows<'a, R::State, R::Event>>,
	tasks: Option<Snapshot<'a, R::State>>,
	graph: Option<Explore<'a, R::State, R::Event>>,
}

impl<'a, R: Source + ?Sized> Exporter<'a, R> {
	/// Export `source`, such as the `Result` of a check.
	pub fn new(source: &'a R) -> Self {
		Self {
			source,
			model_name: None,
			elapsed_ms: None,
			matching: None,
			actors: Vec::new(),
			flow: None,
			tasks: None,
			graph: None,
		}
	}

	/// Name the model.
	pub fn model_name(mut self, name: impl Into<String>) -> Self {
		self.model_name = Some(name.into());
		self
	}

	/// Say how long the search took, in milliseconds.
	pub fn elapsed_ms(mut self, elapsed: u64) -> Self {
		self.elapsed_ms = Some(elapsed);
		self
	}

	/// Say how the search told states apart, such as `exact`, `fingerprint`, or `quotient`.
	pub fn matching(mut self, matching: impl Into<String>) -> Self {
		self.matching = Some(matching.into());
		self
	}

	/// Order the actors that [flows](Exporter::with_flow) join. Any not named here follow.
	pub fn actors(mut self, actors: impl IntoIterator<Item = impl Into<String>>) -> Self {
		for actor in actors {
			note(&mut self.actors, &actor.into());
		}
		self
	}

	/// Say which messages each step sends, given the state before it, its event, and the state
	/// after it.
	pub fn with_flow(mut self, flow: impl Fn(&R::State, &R::Event, &R::State) -> Vec<Flow> + 'a) -> Self {
		self.flow = Some(Box::new(flow));
		self
	}

	/// Say what each task is doing in a state, such as by [`tasks::snapshot`]. Each needs
	/// an ID of its own.
	pub fn with_tasks(mut self, tasks: impl Fn(&R::State) -> Vec<Task> + 'a) -> Self {
		self.tasks = Some(Box::new(tasks));
		self
	}

	/// Include the graph of states reachable from `init`, searched again, unless there are more
	/// than `max_states`. It takes no step past a broken rule, except along the result's path.
	///
	/// It tells states apart by equality, so draw a search reduced by
	/// [`quotient`](klaw::Checker::quotient) or [`canonical`](klaw::Checker::canonical) by
	/// [`with_graph_by`](Exporter::with_graph_by) instead.
	pub fn with_graph(self, init: &R::State, max_states: usize) -> Self
	where
		R::State: Machine<Event = R::Event> + 'a,
		R::Event: PartialEq,
	{
		self.with_graph_by(init, max_states, Clone::clone)
	}

	/// As [`with_graph`](Exporter::with_graph), for a search reduced by
	/// [`quotient`](klaw::Checker::quotient) or [`canonical`](klaw::Checker::canonical), given the
	/// same `key`. States with equal keys share one node, which shows the first of them found, so
	/// a cycle that returns only to its key closes, and `max_states` counts keys.
	///
	/// ```
	/// use klaw::{Disabled, Machine, Step};
	/// use klaw_trace::Exporter;
	///
	/// /// Counts forever, though only whether the count is odd matters.
	/// #[derive(Clone, Debug, PartialEq, Eq, Hash)]
	/// struct Count(u64);
	///
	/// impl Machine for Count {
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
	/// let odd = |count: &Count| count.0 % 2 == 1;
	/// let result = klaw::checker(Count(0)).quotient(odd).audit_limit(10).check();
	/// let json = Exporter::new(&result).with_graph_by(&Count(0), 2, odd).to_json();
	/// assert!(json.contains(r#""edges":[{"from":0,"to":1,"event":"()"},{"from":1,"to":0,"event":"()"}]"#));
	/// ```
	pub fn with_graph_by<F, K>(mut self, init: &R::State, max_states: usize, key: F) -> Self
	where
		R::State: Machine<Event = R::Event> + 'a,
		R::Event: PartialEq,
		F: Fn(&R::State) -> K + 'a,
		K: Eq + Hash,
	{
		let init = init.clone();
		self.graph = Some(Box::new(move |path| explore_by(&init, max_states, &key, path)));
		self
	}

	/// The document as a string.
	pub fn to_json(&self) -> String {
		let mut json = String::new();
		// A `String` takes every write.
		let _ = self.emit(&mut json);
		json
	}

	/// Stream the document to `out`, holding two states at a time.
	pub fn write_to(&self, out: impl io::Write) -> io::Result<()> {
		let mut out = Output {
			out: io::BufWriter::new(out),
			error: None,
		};
		let result = self.emit(&mut out);
		if let Some(error) = out.error {
			return Err(error);
		}
		result.map_err(io::Error::other)?;
		out.out.flush()
	}

	/// Write the document to a file, replacing any there.
	pub fn write_json(&self, path: impl AsRef<Path>) -> io::Result<()> {
		self.write_to(File::create(path)?)
	}

	/// Write the document to the file that the environment variable `var` names, returning its
	/// path, or do nothing where it is unset or empty.
	pub fn save_if_env(&self, var: impl AsRef<OsStr>) -> io::Result<Option<PathBuf>> {
		let Some(path) = std::env::var_os(var).filter(|path| !path.is_empty()) else {
			return Ok(None);
		};
		let path = PathBuf::from(path);
		self.write_json(&path)?;
		Ok(Some(path))
	}

	fn emit(&self, out: &mut dyn fmt::Write) -> fmt::Result {
		let document = self.source.open();
		let mut json = Emitter::new(out);
		json.open('{')?;
		json.key("format")?;
		json.string(FORMAT)?;
		if let Some(name) = &self.model_name {
			json.key("model")?;
			json.string(name)?;
		}
		json.key("outcome")?;
		json.string(document.outcome)?;
		if let Some((rule, kind)) = document.rule {
			json.key("rule")?;
			json.string(rule)?;
			json.key("violation_kind")?;
			json.string(kind_name(kind))?;
		}
		if let Some(bound) = document.bound {
			json.key("bound")?;
			emit_bound(&mut json, bound)?;
		}
		if let Some(matching) = &self.matching {
			json.key("matching")?;
			json.string(matching)?;
		}
		if let Some(elapsed) = self.elapsed_ms {
			json.key("elapsed_ms")?;
			json.literal(elapsed)?;
		}
		if let Some(stats) = document.stats {
			json.key("stats")?;
			emit_stats(&mut json, stats)?;
		}
		if document.bound.is_some() {
			json.key("levels")?;
			json.open('[')?;
			for level in document.levels {
				json.literal(level)?;
			}
			json.close(']')?;
		}
		if document.outcome == "uncovered" {
			json.key("missing")?;
			json.strings(document.missing)?;
			json.key("reached")?;
			json.open('[')?;
			for goal in document.reached {
				json.open('{')?;
				json.key("name")?;
				json.string(goal.name.as_ref())?;
				json.key("depth")?;
				json.literal(goal.depth)?;
				json.close('}')?;
			}
			json.close(']')?;
		}

		let mut actors = self.actors.clone();
		json.key("path")?;
		json.open('{')?;
		json.key("kind")?;
		json.string(document.path.as_ref().map_or("none", |path| path.kind))?;
		let stem = document.path.as_ref().map_or(0, |path| path.stem.count());
		if let Some(path) = &document.path {
			json.key("stem")?;
			json.literal(stem)?;
			if let Some(cycle) = path.cycle {
				json.key("cycle")?;
				json.literal(cycle.count())?;
				json.key("cycle_entry_step")?;
				json.literal(stem)?;
			}
		}
		json.close('}')?;
		json.key("steps")?;
		json.open('[')?;
		if let Some(path) = &document.path {
			let mut run = self.source.run(path.stem, path.cycle);
			self.emit_steps(&mut json, &mut *run, stem, &mut actors)?;
		}
		json.close(']')?;

		if !document.witnesses.is_empty() {
			json.key("witnesses")?;
			json.open('[')?;
			for (name, path) in &document.witnesses {
				json.open('{')?;
				json.key("name")?;
				json.string(name)?;
				json.key("steps")?;
				json.open('[')?;
				let mut run = self.source.run(path, None);
				self.emit_steps(&mut json, &mut *run, path.count(), &mut actors)?;
				json.close(']')?;
				json.close('}')?;
			}
			json.close(']')?;
		}
		if !actors.is_empty() {
			json.key("actors")?;
			json.strings(&actors)?;
		}
		if let Some(explore) = &self.graph {
			let mut run = (document.path.as_ref()).map(|path| self.source.run(path.stem, path.cycle));
			let graph = match &mut run {
				Some(run) => explore(Some(&mut **run)),
				None => explore(None),
			};
			if let Some(graph) = graph {
				json.key("graph")?;
				emit_graph(&mut json, &graph)?;
			}
		}
		json.close('}')
	}

	/// Write the initial state and each step of `run`, adding any new actors to `actors`.
	fn emit_steps(
		&self,
		json: &mut Emitter<'_>,
		run: &mut dyn Cursor<State = R::State, Event = R::Event>,
		stem: usize,
		actors: &mut Vec<String>,
	) -> fmt::Result {
		let mut before = None;
		let stated = run.state().is_some();
		self.emit_step(json, (0, "stem"), run.state(), None, &mut before, actors)?;
		let mut index: usize = 0;
		while let Some(taken) = run.step() {
			index = index.saturating_add(1);
			let segment = if index > stem { "cycle" } else { "stem" };
			let after = stated.then_some(taken.after);
			self.emit_step(json, (index, segment), after, Some(&taken), &mut before, actors)?;
		}
		Ok(())
	}

	/// Write one step, or the initial state where none was `taken`. `before` holds the last
	/// step's fields, and then this one's.
	fn emit_step(
		&self,
		json: &mut Emitter<'_>,
		(index, segment): (usize, &str),
		state: Option<&R::State>,
		taken: Option<&Taken<'_, R::State, R::Event>>,
		before: &mut Option<Json>,
		actors: &mut Vec<String>,
	) -> fmt::Result {
		json.open('{')?;
		json.key("index")?;
		json.literal(index)?;
		json.key("segment")?;
		json.string(segment)?;
		json.key("event")?;
		match taken {
			Some(taken) => json.string(&format!("{:?}", taken.event))?,
			None => json.literal("null")?,
		}
		json.key("state")?;
		let mut changes = Vec::new();
		match state {
			Some(state) => {
				let text = format!("{state:?}");
				let fields = debug::parse(&text);
				json.open('{')?;
				json.key("debug")?;
				json.string(&text)?;
				json.key("fields")?;
				json.value(&fields)?;
				json.close('}')?;
				if let Some(before) = before {
					changes = diff(before, &fields);
				}
				*before = Some(fields);
			}
			None => json.literal("null")?,
		}
		json.key("diff")?;
		json.open('[')?;
		for change in changes {
			json.open('{')?;
			json.key("path")?;
			json.string(&change.path)?;
			json.key("op")?;
			json.string(change.op.name())?;
			for (key, value) in [("before", change.before), ("after", change.after)] {
				if let Some(value) = value {
					json.key(key)?;
					json.value(&value)?;
				}
			}
			json.close('}')?;
		}
		json.close(']')?;
		json.key("outputs")?;
		json.strings(taken.map_or(&[][..], |taken| taken.outputs))?;
		if let (Some(tasks), Some(state)) = (&self.tasks, state) {
			json.key("tasks")?;
			json.open('[')?;
			for task in tasks(state) {
				json.open('{')?;
				json.key("id")?;
				json.literal(task.id)?;
				json.key("role")?;
				json.string(if task.background { "background" } else { "foreground" })?;
				json.key("state")?;
				json.string(tasks::name(task.state))?;
				json.key("orphaned")?;
				json.literal(task.orphaned)?;
				json.close('}')?;
			}
			json.close(']')?;
		}
		if let (Some(flow), Some(taken)) = (&self.flow, taken) {
			let flows = flow(taken.before, taken.event, taken.after);
			if !flows.is_empty() {
				json.key("flow")?;
				json.open('[')?;
				for flow in flows {
					note(actors, &flow.from);
					note(actors, &flow.to);
					json.open('{')?;
					json.key("from")?;
					json.string(&flow.from)?;
					json.key("to")?;
					json.string(&flow.to)?;
					json.key("label")?;
					json.string(&flow.label)?;
					json.key("dropped")?;
					json.literal(flow.dropped)?;
					json.close('}')?;
				}
				json.close(']')?;
			}
		}
		json.close('}')
	}
}

/// Add `actor` unless it is known.
fn note(actors: &mut Vec<String>, actor: &str) {
	if !actors.iter().any(|known| known == actor) {
		actors.push(actor.to_owned());
	}
}

fn emit_bound(json: &mut Emitter<'_>, bound: Bound) -> fmt::Result {
	let (kind, limit) = match bound {
		Bound::States(n) => ("states", Some(n)),
		Bound::Depth(n) => ("depth", Some(n)),
		Bound::Histories(n) => ("histories", Some(n)),
		Bound::Stopped => ("stopped", None),
		#[expect(clippy::unimplemented, reason = "this crate is built with the klaw beside it")]
		_ => unimplemented!("a bound newer than klaw.trace.v1"),
	};
	json.open('{')?;
	json.key("kind")?;
	json.string(kind)?;
	if let Some(limit) = limit {
		json.key("limit")?;
		json.literal(limit)?;
	}
	json.close('}')
}

fn emit_stats(json: &mut Emitter<'_>, stats: Stats) -> fmt::Result {
	json.open('{')?;
	for (key, count) in [
		("distinct", stats.distinct),
		("generated", stats.generated),
		("depth", stats.depth),
		("queue", stats.queue),
		("refused", stats.refused),
		("quiet", stats.quiet),
	] {
		json.key(key)?;
		json.literal(count)?;
	}
	json.close('}')
}

fn emit_graph(json: &mut Emitter<'_>, graph: &Graph) -> fmt::Result {
	json.open('{')?;
	json.key("nodes")?;
	json.open('[')?;
	for (state, depth) in &graph.nodes {
		json.open('{')?;
		json.key("debug")?;
		json.string(state)?;
		json.key("depth")?;
		json.literal(depth)?;
		json.close('}')?;
	}
	json.close(']')?;
	json.key("edges")?;
	json.open('[')?;
	for edge in &graph.edges {
		json.open('{')?;
		json.key("from")?;
		json.literal(edge.from)?;
		json.key("to")?;
		json.literal(edge.to)?;
		json.key("event")?;
		json.string(&edge.event)?;
		json.close('}')?;
	}
	json.close(']')?;
	json.key("path")?;
	json.open('[')?;
	for node in &graph.path {
		json.literal(node)?;
	}
	json.close(']')?;
	json.close('}')
}

pub(crate) const KINDS: [&str; 8] = [
	"invariant",
	"step_rule",
	"transition",
	"quiet",
	"liveness",
	"recoverability",
	"deadline",
	"past",
];

fn kind_name(kind: ViolationKind) -> &'static str {
	match kind {
		ViolationKind::Invariant => "invariant",
		ViolationKind::StepRule => "step_rule",
		ViolationKind::Transition => "transition",
		ViolationKind::Quiet => "quiet",
		ViolationKind::Liveness => "liveness",
		ViolationKind::Recoverability => "recoverability",
		ViolationKind::Deadline => "deadline",
		ViolationKind::Past => "past",
		#[expect(clippy::unimplemented, reason = "this crate is built with the klaw beside it")]
		_ => unimplemented!("a kind of violation newer than klaw.trace.v1"),
	}
}

/// Formats into a writer, keeping the error `fmt` cannot carry.
struct Output<W> {
	out: W,
	error: Option<io::Error>,
}

impl<W: io::Write> fmt::Write for Output<W> {
	fn write_str(&mut self, text: &str) -> fmt::Result {
		self.out.write_all(text.as_bytes()).map_err(|error| {
			self.error = Some(error);
			fmt::Error
		})
	}
}
