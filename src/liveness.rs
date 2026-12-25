//! Liveness: properties of whole behaviors, checked under the environment's fairness.
//!
//! A behavior is an infinite path from the initial state. As in TLA+, it may stop stepping
//! (stutter) in any state forever, and fairness is what rules that out: a [`Fair`] machine
//! promises classes of its events weak or strong fairness, as `WF` and `SF` do. A step back
//! into the same state is a stutter too, so it neither takes a class nor enables one.
//!
//! [`Checker::live`] records the state graph while it searches, then finds the strongly connected
//! components (Tarjan) of the states a counterexample may stay in, after peeling off those on no
//! cycle, each a component alone. A component where a weakly
//! fair class is enabled in every state and never taken inside holds no fair cycle, and the
//! states of a component that enable a strongly fair class never taken inside cannot be on
//! one, so they are removed and what remains is split again, until each component left is fair
//! or empty. A fair component that breaks the property yields a lasso: a shortest stem into
//! it and a cycle inside it that takes every class it must, the TLC way.
//!
//! Everything past the recording is apart from the machine: `store` holds the graph's arrays,
//! `graph` the graph, `fair` finds its fair components, `lasso` a counterexample among them,
//! and `recall` the states it passes, to replay it.

use std::collections::HashMap;
use std::fmt;
use std::hash::Hash;

use graph::Graph;
use lasso::{Form, Levels};
use recall::Recall;
use store::Index;

use crate::matching::{Exact, Wide};
use crate::{Bounds, Checker, Error, Explore, Identity, Node, Record, Stats, Trace, Violation, path, search, verdict};

/// A machine whose environment promises some of its events fairness.
pub trait Fair: Explore {
	/// Names the class of events one promise covers, such as every step of one stream.
	type Class: Clone + fmt::Debug + Eq + Hash;

	/// The fair class `event` offered in `self` belongs to, if any. A class is enabled where
	/// one of its events steps to another state, and taken by such a step.
	fn fairness(&self, event: &Self::Event) -> Option<Self::Class>;

	/// Whether `class` is strongly fair (`SF`: enabled infinitely often, it is taken infinitely
	/// often) rather than weakly fair (`WF`: enabled in every state from some point on, it is
	/// taken infinitely often).
	fn strong(class: &Self::Class) -> bool;
}

type Predicate<M> = Box<dyn Fn(&M) -> bool>;
type StepPredicate<M> = Box<dyn Fn(&M, &M) -> bool>;

/// A temporal property of every fair behavior, named in a [`Violation`] as a rule is.
pub struct Property<M> {
	name: &'static str,
	kind: Kind<M>,
}

enum Kind<M> {
	Eventually(Predicate<M>),
	Settles(Predicate<M>),
	LeadsTo(Predicate<M>, Predicate<M>),
	StepsSettle(StepPredicate<M>),
}

impl<M> Property<M> {
	fn form(&self) -> Form {
		match self.kind {
			Kind::Eventually(_) => Form::Eventually,
			Kind::Settles(_) => Form::Settles,
			Kind::LeadsTo(..) => Form::LeadsTo,
			Kind::StepsSettle(_) => Form::StepsSettle,
		}
	}

	/// `<>P`: every behavior reaches a state `p` holds in.
	pub fn eventually(name: &'static str, p: impl Fn(&M) -> bool + 'static) -> Self {
		Self {
			name,
			kind: Kind::Eventually(Box::new(p)),
		}
	}

	/// `<>[]P`: every behavior reaches a point from which `p` holds in every state.
	pub fn settles(name: &'static str, p: impl Fn(&M) -> bool + 'static) -> Self {
		Self {
			name,
			kind: Kind::Settles(Box::new(p)),
		}
	}

	/// `[](P => <>Q)`: every behavior through a state `p` holds in reaches one `q` holds in.
	/// With `p` always true it says `q` keeps coming back (`[]<>Q`): no livelock away from it.
	pub fn leads_to(name: &'static str, p: impl Fn(&M) -> bool + 'static, q: impl Fn(&M) -> bool + 'static) -> Self {
		Self {
			name,
			kind: Kind::LeadsTo(Box::new(p), Box::new(q)),
		}
	}

	/// `<>[][A]_vars`: every behavior reaches a point after which `a` holds on every step from
	/// a state to the next, such as one that leaves a field alone.
	///
	/// A step back into the same state is a stutter that `a` never sees, whatever outputs it
	/// emits, as in TLA+, where outputs are part of the state. A machine whose outputs must
	/// settle too records what it emits in its state.
	pub fn steps_settle(name: &'static str, a: impl Fn(&M, &M) -> bool + 'static) -> Self {
		Self {
			name,
			kind: Kind::StepsSettle(Box::new(a)),
		}
	}
}

impl<M: Fair> Checker<M> {
	/// Visit every reachable state, checking every rule as [`check`](Checker::check) does,
	/// then check each property over every behavior the machine's fairness allows, and stop
	/// at the first broken one with a lasso: a shortest stem and a cycle it repeats forever.
	///
	/// It keeps the state graph, which a safety check does not: a step costs 4 bytes and the
	/// few bits naming its class, and a state about 20 bytes more than in
	/// [`check`](Checker::check). Like a [`check`](Checker::check) that stops, a broken property
	/// takes a second search to replay, unless the search is [`exact`](Checker::exact).
	///
	/// # Panics
	///
	/// If [`step`](crate::Machine::step) changes a machine it refuses an event in, or if the
	/// second search or the replay ends somewhere else because [`events`](Explore::events) or
	/// `step` is not deterministic. Also if the graph would hold more than 2^32 - 2 states, or
	/// a shortest stem would take 2^32 - 1 steps or more.
	///
	/// ```
	/// use klaw::{Disabled, Explore, Fair, Machine, Property};
	///
	/// /// A sender retrying until the peer acknowledges, over a link that may drop each try.
	/// #[derive(Clone, Debug, PartialEq, Eq, Hash)]
	/// struct Link {
	///     sent: bool,
	///     acked: bool,
	///     /// Whether the ack is strongly fair, rather than weakly.
	///     strong: bool,
	/// }
	///
	/// #[derive(Clone, Debug)]
	/// enum Event {
	///     Send,
	///     Drop,
	///     Ack,
	/// }
	///
	/// impl Machine for Link {
	///     type Event = Event;
	///     type Output = ();
	///
	///     fn step(&mut self, event: Event, _: &mut Vec<()>) -> Result<(), Disabled> {
	///         match event {
	///             Event::Send if !self.sent && !self.acked => self.sent = true,
	///             Event::Drop if self.sent && !self.acked => self.sent = false,
	///             Event::Ack if self.sent => self.acked = true,
	///             _ => return Err(Disabled),
	///         }
	///         Ok(())
	///     }
	/// }
	///
	/// impl Explore for Link {
	///     fn events(&self, out: &mut Vec<Event>) {
	///         out.extend([Event::Send, Event::Drop, Event::Ack]);
	///     }
	/// }
	///
	/// #[derive(Clone, Debug, PartialEq, Eq, Hash)]
	/// enum Class {
	///     Send,
	///     WeakAck,
	///     StrongAck,
	/// }
	///
	/// impl Fair for Link {
	///     type Class = Class;
	///
	///     fn fairness(&self, event: &Event) -> Option<Class> {
	///         match event {
	///             Event::Send => Some(Class::Send),
	///             Event::Ack if self.strong => Some(Class::StrongAck),
	///             Event::Ack => Some(Class::WeakAck),
	///             // The link promises nothing about drops.
	///             Event::Drop => None,
	///         }
	///     }
	///
	///     fn strong(class: &Class) -> bool {
	///         matches!(class, Class::StrongAck)
	///     }
	/// }
	///
	/// let acked = || [Property::eventually("Acked", |l: &Link| l.acked)];
	/// let link = |strong| Link { sent: false, acked: false, strong };
	/// klaw::checker(link(true)).live(&acked()).unwrap();
	///
	/// // A weakly fair ack is enabled only every other step of send, drop, send, drop, ...
	/// let Err(klaw::Error::Violation(violation)) = klaw::checker(link(false)).live(&acked()) else {
	///     panic!("expected a broken property");
	/// };
	/// assert_eq!(violation.rule, "Acked");
	/// assert!(violation.trace.events.is_empty());
	/// assert_eq!(violation.cycle.unwrap().len(), 2);
	/// ```
	pub fn live(self, properties: &[Property<M>]) -> Result<Stats, Error<M>> {
		self.validate(true, |_, _| Vec::new());
		self.run_live(properties, |_, _, _, _| false).map(|(stats, _)| stats)
	}
}

impl<M: Fair, G> Checker<M, crate::Full, Identity, G> {
	pub(crate) fn run_live(
		&self,
		properties: &[Property<M>],
		observe: impl FnMut(&M, bool, usize, u32) -> bool,
	) -> Result<(Stats, Vec<Node>), Error<M>> {
		if self.exact {
			live::<M, Exact>(&self.init, self.bounds, properties, observe)
		} else {
			live::<M, Wide>(&self.init, self.bounds, properties, observe)
		}
	}
}

fn live<M: Fair, K: Recall<M>>(
	init: &M,
	bounds: Bounds,
	properties: &[Property<M>],
	observe: impl FnMut(&M, bool, usize, u32) -> bool,
) -> Result<(Stats, Vec<Node>), Error<M>> {
	let mut recorder = Recorder::<M, K>::new(properties);
	let mut nodes = Vec::new();
	let done = search(init, bounds, true, observe, &Identity, &mut recorder, &mut nodes);
	let stats = verdict(init, &nodes, done)?;
	if properties.is_empty() {
		return Ok((stats, nodes));
	}

	let Recorder {
		index,
		mut graph,
		classes,
		..
	} = recorder;
	graph.end();
	// The analysis reads the graph alone, so free the tables before it allocates.
	let states = K::keep(index);
	let levels = Levels::new(nodes.iter().map(|node| node.parent));
	let shared = properties
		.iter()
		.any(|property| property.form().everywhere())
		.then(|| lasso::everywhere(&graph));
	for (i, property) in properties.iter().enumerate() {
		let search = lasso::Search {
			graph: &graph,
			property: i,
			form: property.form(),
			levels: &levels,
		};
		if let Some(lasso) = search.run(shared.as_ref()) {
			let hops = |edges: Vec<usize>| -> Vec<Hop> {
				edges
					.into_iter()
					.map(|e| Hop {
						to: graph.to(e),
						class: graph.class(e),
					})
					.collect()
			};
			let replay = Replay {
				start: lasso.start,
				stem: hops(lasso.stem),
				cycle: hops(lasso.cycle),
			};
			// Free the graph too before recalling the states may search again.
			drop((graph, shared, levels));
			let states = K::recall(states, init, bounds, replay.states());
			return Err(Error::Violation(replay.run::<M, K>(
				init,
				&nodes,
				&states,
				&classes,
				property.name,
			)));
		}
	}
	Ok((stats, nodes))
}

/// What a liveness search records of each state visited and step taken.
struct Recorder<'p, M: Fair, K: Recall<M>> {
	properties: &'p [Property<M>],
	/// Each visited state's index.
	index: Index<K::Key, K::Tag>,
	graph: Graph,
	/// Each class's index into `Graph::strong`.
	classes: HashMap<M::Class, usize>,
	/// The first classes by index, which comparing finds sooner than hashing. Most machines
	/// have no more.
	few: Vec<M::Class>,
}

/// How many classes a [`Recorder`] compares before hashing.
const FEW: usize = 8;

impl<'p, M: Fair, K: Recall<M>> Recorder<'p, M, K> {
	fn new(properties: &'p [Property<M>]) -> Self {
		Self {
			properties,
			index: Index::new(),
			graph: Graph::new(properties.len()),
			classes: HashMap::new(),
			few: Vec::new(),
		}
	}

	/// The index of `class`, added on first sight.
	fn class(&mut self, class: M::Class) -> usize {
		if let Some(index) = self.few.iter().position(|few| *few == class) {
			return index;
		}
		if let Some(&index) = self.classes.get(&class) {
			return index;
		}
		let index = self.graph.strong.len();
		if index < FEW {
			self.few.push(class.clone());
		}
		self.graph.strong.push(M::strong(&class));
		self.classes.insert(class, index);
		index
	}
}

impl<M: Fair, K: Recall<M>> Record<M, M, K> for Recorder<'_, M, K> {
	type Id = u32;

	fn visit(&mut self, state: &M, probe: K::Probe, index: u32) -> Result<u32, u32> {
		let visited = K::number(&mut self.index, state, probe);
		if let Ok(new) = visited {
			graph::admit(new as usize);
			debug_assert_eq!(new, index, "states are numbered as visited");
		}
		visited
	}

	fn seen(&self, state: &M, probe: K::Probe) -> Option<u32> {
		K::find(&self.index, state, probe)
	}

	fn expand(&mut self, state: &M) {
		self.graph.state();
		for (property, marks) in self.properties.iter().zip(&mut self.graph.marks) {
			marks.push(match &property.kind {
				Kind::Eventually(p) | Kind::Settles(p) => u32::from(p(state)),
				Kind::LeadsTo(p, q) => u32::from(p(state)) | u32::from(q(state)) << 1,
				Kind::StepsSettle(_) => 0,
			});
		}
	}

	fn step(&mut self, state: &M, event: &M::Event, next: &M, to: u32) {
		if to as usize + 1 == self.graph.begun() {
			return;
		}
		let class = state.fairness(event).map(|class| self.class(class));
		self.graph.edge(to, class);
		for (property, steps) in self.properties.iter().zip(&mut self.graph.steps) {
			if let Kind::StepsSettle(a) = &property.kind {
				steps.push(u32::from(a(state, next)));
			}
		}
	}
}

/// A recorded step to replay: the state it reaches, and the class it takes, if fair.
struct Hop {
	to: u32,
	class: Option<usize>,
}

/// A lasso, apart from the graph.
struct Replay {
	/// The state the stem leaves the search's tree at.
	start: u32,
	stem: Vec<Hop>,
	cycle: Vec<Hop>,
}

impl Replay {
	/// The state it leaves the tree at, then each it hops to.
	fn states(&self) -> impl Iterator<Item = u32> {
		[self.start]
			.into_iter()
			.chain(self.stem.iter().chain(&self.cycle).map(|hop| hop.to))
	}

	/// Replay from `init`, finding each hop's event by stepping into its state, whose key
	/// `states` recalls, with its class, so the violation holds the events alone and replays
	/// without the graph.
	fn run<M: Fair, K: Recall<M>>(
		self,
		init: &M,
		nodes: &[Node],
		states: &HashMap<u32, K::Key>,
		classes: &HashMap<M::Class, usize>,
		rule: &'static str,
	) -> Violation<M> {
		let is = |state: &M, index: u32| K::matches(&states[&index], state, K::probe(state));
		let (mut events, mut state) = path(init, nodes, self.start);
		assert!(
			is(&state, self.start),
			"a replayed path reached a different state: `events` or `step` is not deterministic"
		);
		let mut offered = Vec::new();
		let mut outputs = Vec::new();
		let mut hop = |hop: Hop| {
			offered.clear();
			state.events(&mut offered);
			for event in offered.drain(..) {
				let mut next = state.clone();
				outputs.clear();
				if next.step(event.clone(), &mut outputs).is_err() || !is(&next, hop.to) {
					continue;
				}
				if state.fairness(&event).map(|class| classes.get(&class).copied()) == hop.class.map(Some) {
					state = next;
					return event;
				}
			}
			panic!("a recorded step did not replay: `events`, `step`, or `fairness` is not deterministic");
		};
		events.extend(self.stem.into_iter().map(&mut hop));
		let cycle = self.cycle.into_iter().map(hop).collect();
		Violation {
			rule,
			trace: Trace {
				init: init.clone(),
				events,
			},
			cycle: Some(cycle),
		}
	}
}

mod fair;
mod graph;
mod lasso;
mod recall;
mod store;

#[cfg(test)]
mod test;
