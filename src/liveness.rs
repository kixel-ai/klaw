//! Liveness: properties of whole behaviors, checked under the environment's fairness.
//!
//! A behavior is an infinite path from the initial state. As in TLA+, it may stop stepping
//! (stutter) in any state forever, and fairness is what rules that out: a [`Fair`] machine
//! promises classes of its events weak or strong fairness, as `WF` and `SF` do. A step back
//! into the same state is a stutter too, so it neither takes a class nor enables one. A step into
//! another state that a [`quotient`](Checker::quotient) merges with the one it leaves is no
//! stutter: the graph records it, leading back where it began.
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

use crate::audit::Promises;
use crate::coverage::{Offer, require};
use crate::hash::Engine;
use crate::matching::{LiveCanonical, matching};
use crate::step::Taken;
use crate::{
	Check, Checker, Counterexample, End, Error, Machine, Node, Record, Report, Run, Stats, Trace, Violation, path,
	trace,
};

/// A machine whose environment promises some of its events fairness.
pub trait Fair: Machine {
	/// Names the class of events one promise covers, such as every step of one stream.
	type Class: Clone + fmt::Debug + Eq + Hash;

	/// The promise covering `event` offered in `self`. A class is enabled where one of its
	/// events steps to another state, and taken by such a step. One class must keep one
	/// strength in every state, or [`live`](Checker::live) panics.
	fn fairness(&self, event: &Self::Event) -> Fairness<Self::Class>;
}

/// What the environment promises an event, with the class `C` a promise covers.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Fairness<C = ()> {
	/// Nothing: the event may never be taken, however often it is enabled.
	Unfair,
	/// `WF`: a class enabled in every state from some point on is taken infinitely often.
	Weak(C),
	/// `SF`: a class enabled infinitely often is taken infinitely often.
	Strong(C),
}

impl<C> Fairness<C> {
	/// The class promised, if any, and whether strongly.
	pub(crate) fn promise(self) -> Option<(C, bool)> {
		match self {
			Self::Unfair => None,
			Self::Weak(class) => Some((class, false)),
			Self::Strong(class) => Some((class, true)),
		}
	}
}

type Predicate<'a, M> = Box<dyn Fn(&M) -> bool + 'a>;
type StepPredicate<'a, M> = Box<dyn Fn(&M, &M) -> bool + 'a>;

/// A temporal property of every fair behavior, named in a [`Violation`] as a rule is. Its
/// predicates may borrow for `'a`:
///
/// ```
/// # use klaw::{Disabled, Fair, Fairness, Machine, Property, Step};
/// # #[derive(Clone, Debug, PartialEq, Eq, Hash)]
/// # struct Counter(u8);
/// # impl Machine for Counter {
/// #     type Event = ();
/// #     fn events(&self, out: &mut Vec<()>) {
/// #         out.push(());
/// #     }
/// #     fn step(&self, (): (), cx: &mut Step<'_, Self>) -> Result<(), Disabled> {
/// #         if self.0 == 3 {
/// #             return Err(Disabled);
/// #         }
/// #         cx.mutate().0 += 1;
/// #         Ok(())
/// #     }
/// #     fn quiet(&self) -> Result<(), &'static str> {
/// #         Ok(())
/// #     }
/// # }
/// # impl Fair for Counter {
/// #     type Class = ();
/// #     fn fairness(&self, (): &()) -> Fairness {
/// #         Fairness::Weak(())
/// #     }
/// # }
/// let last = vec![3];
/// let done = Property::settles("Done", |c: &Counter| last.contains(&c.0));
/// klaw::checker(Counter(0)).live(&[done]).unwrap();
/// ```
pub struct Property<'a, M> {
	pub(crate) name: &'static str,
	kind: Kind<'a, M>,
}

enum Kind<'a, M> {
	Eventually(Predicate<'a, M>),
	Settles(Predicate<'a, M>),
	LeadsTo(Predicate<'a, M>, Predicate<'a, M>),
	StepsSettle(StepPredicate<'a, M>),
}

impl<'a, M> Property<'a, M> {
	fn form(&self) -> Form {
		match self.kind {
			Kind::Eventually(_) => Form::Eventually,
			Kind::Settles(_) => Form::Settles,
			Kind::LeadsTo(..) => Form::LeadsTo,
			Kind::StepsSettle(_) => Form::StepsSettle,
		}
	}

	/// `<>P`: every behavior reaches a state `p` holds in.
	pub fn eventually(name: &'static str, p: impl Fn(&M) -> bool + 'a) -> Self {
		Self {
			name,
			kind: Kind::Eventually(Box::new(p)),
		}
	}

	/// `<>[]P`: every behavior reaches a point from which `p` holds in every state.
	pub fn settles(name: &'static str, p: impl Fn(&M) -> bool + 'a) -> Self {
		Self {
			name,
			kind: Kind::Settles(Box::new(p)),
		}
	}

	/// `[](P => <>Q)`: every behavior through a state `p` holds in reaches one `q` holds in.
	/// With `p` always true it says `q` keeps coming back (`[]<>Q`): no livelock away from it.
	pub fn leads_to(name: &'static str, p: impl Fn(&M) -> bool + 'a, q: impl Fn(&M) -> bool + 'a) -> Self {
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
	pub fn steps_settle(name: &'static str, a: impl Fn(&M, &M) -> bool + 'a) -> Self {
		Self {
			name,
			kind: Kind::StepsSettle(Box::new(a)),
		}
	}

	/// What the state predicates say of `state`: bit 0 the first, bit 1 the second.
	pub(crate) fn mark(&self, state: &M) -> u32 {
		match &self.kind {
			Kind::Eventually(p) | Kind::Settles(p) => u32::from(p(state)),
			Kind::LeadsTo(p, q) => u32::from(p(state)) | u32::from(q(state)) << 1,
			Kind::StepsSettle(_) => 0,
		}
	}

	/// What the step predicate, if this has one, says of the step from `state` to `next`.
	pub(crate) fn holds(&self, state: &M, next: &M) -> Option<bool> {
		match &self.kind {
			Kind::StepsSettle(a) => Some(a(state, next)),
			Kind::Eventually(_) | Kind::Settles(_) | Kind::LeadsTo(..) => None,
		}
	}
}

impl<'a, M: Fair + 'a, C: LiveCanonical<M>> Checker<'a, M, crate::Full, C> {
	/// Visit every reachable state, checking every rule as [`check`](Checker::check) does,
	/// then check each property over every behavior the machine's fairness allows, and stop
	/// at the first broken one with a lasso: a shortest stem and a cycle it repeats forever.
	///
	/// A pass also requires every [`cover`](Checker::cover) goal. Its [`Report`] keeps each
	/// state's way in, so replaying a witness searches nothing.
	///
	/// It keeps the state graph, which a safety check does not: a step costs 4 bytes and the
	/// few bits naming its class, and a state about 20 bytes more than in
	/// [`check`](Checker::check). Like a [`check`](Checker::check) that stops, a broken property
	/// under [`fingerprint`](Checker::fingerprint) takes a second search to replay.
	///
	/// # Panics
	///
	/// If `properties` is empty, as [`check`](Checker::check) checks the rules alone. If
	/// [`fairness`](Fair::fairness) promises one class both weak and strong fairness. If
	/// [`step`](Machine::step) acts on an event it refuses, or if the second search or the
	/// replay ends somewhere else because [`events`](Machine::events), `step` or `fairness` is
	/// not deterministic. Also if the graph would hold more than 2^32 - 2 states, or a shortest
	/// stem would take 2^32 - 1 steps or more.
	///
	/// ```
	/// use klaw::{Disabled, Fair, Fairness, Machine, Property, Step};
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
	///
	///     fn events(&self, out: &mut Vec<Event>) {
	///         out.extend([Event::Send, Event::Drop, Event::Ack]);
	///     }
	///
	///     fn step(&self, event: Event, cx: &mut Step<'_, Self>) -> Result<(), Disabled> {
	///         match event {
	///             Event::Send if !self.sent && !self.acked => cx.mutate().sent = true,
	///             Event::Drop if self.sent && !self.acked => cx.mutate().sent = false,
	///             Event::Ack if self.sent => cx.mutate().acked = true,
	///             _ => return Err(Disabled),
	///         }
	///         Ok(())
	///     }
	/// }
	///
	/// #[derive(Clone, Debug, PartialEq, Eq, Hash)]
	/// enum Class {
	///     Send,
	///     Ack,
	/// }
	///
	/// impl Fair for Link {
	///     type Class = Class;
	///
	///     fn fairness(&self, event: &Event) -> Fairness<Class> {
	///         match event {
	///             Event::Send => Fairness::Weak(Class::Send),
	///             Event::Ack if self.strong => Fairness::Strong(Class::Ack),
	///             Event::Ack => Fairness::Weak(Class::Ack),
	///             // The link promises nothing about drops.
	///             Event::Drop => Fairness::Unfair,
	///         }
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
	/// assert!(violation.trace().events.is_empty());
	/// assert_eq!(violation.cycle().unwrap().len(), 2);
	/// ```
	pub fn live(self, properties: &[Property<'_, M>]) -> Result<Report<'a, M>, Error<Trace<M>>> {
		assert!(
			!properties.is_empty(),
			"`live` was given no properties: use `check` to check the rules alone"
		);
		self.validate(true, &self.goals.0, Some(&mut Promises::new(properties)));
		let goals = &self.goals.0;
		// Each goal's first hit, and the events to it.
		let mut hits: Vec<Option<(usize, End<M>)>> = goals.iter().map(|_| None).collect();
		let observe = |offer: &Offer<'_, M>, depth, index| {
			for ((_, holds), hit) in goals.iter().zip(&mut hits) {
				if hit.is_none() && holds(offer) {
					*hit = Some((depth, offer.end(index)));
				}
			}
			false
		};
		let (stats, nodes) = matching!(self.fingerprint, K => live::<M, C, K>(self.run(Check), properties, observe))?;
		let names = self.goals.names();
		let depths = hits.iter().map(|hit| hit.as_ref().map(|(depth, _)| *depth));
		require(stats, names.iter().copied().zip(depths)).map_err(Error::Uncovered)?;
		let init = self.init;
		Ok(Report::new(stats, names, move || {
			let ends = hits.into_iter().flatten();
			ends.map(|(_, end)| trace(&init, &nodes, end)).collect()
		}))
	}
}

fn live<M: Fair, C: LiveCanonical<M>, K: Recall<C::Key>>(
	run: Run<'_, M, C, Check>,
	properties: &[Property<'_, M>],
	observe: impl FnMut(&Offer<'_, M>, usize, u32) -> bool,
) -> Result<(Stats, Vec<Node>), Error<Trace<M>>> {
	let mut recorder = Recorder::<M, C::Key, K>::new(properties);
	let mut nodes = Vec::new();
	let done = run.search(observe, &mut recorder, &mut nodes);
	let stats = run.verdict(&nodes, done)?;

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
						holds: (property.form() == Form::StepsSettle).then(|| graph.holds(i, e)),
					})
					.collect()
			};
			let replay = Replay {
				start: lasso.start,
				stem: hops(lasso.stem),
				cycle: hops(lasso.cycle),
			};
			// Free the graph too before recalling the states may search again.
			let strong = std::mem::take(&mut graph.strong);
			drop((graph, shared, levels));
			let states = K::recall(states, run.init, run.bounds, run.canonical, replay.states());
			let engine = Engine::detect();
			let violation = replay.run(
				run.init,
				&nodes,
				|state, index| {
					let key = run.canonical.key(state);
					K::matches(&states[&index], &key, K::probe(engine, &key))
				},
				|class, promised| classes.known(class, promised, &strong),
				property,
			);
			return Err(Error::Violation(Box::new(violation)));
		}
	}
	Ok((stats, nodes))
}

/// What a liveness search records of each state visited and step taken.
struct Recorder<'p, M: Fair, Q, K: Recall<Q>> {
	properties: &'p [Property<'p, M>],
	/// Each visited state's index, by its key.
	index: Index<K::Key, K::Tag>,
	graph: Graph,
	classes: Classes<M::Class>,
}

/// Each class's index into `Graph::strong`.
struct Classes<C> {
	index: HashMap<C, usize>,
	/// The first classes by index, which comparing finds sooner than hashing. Most machines
	/// have no more.
	few: Vec<C>,
}

/// How many classes a [`Recorder`] compares before hashing.
const FEW: usize = 8;

impl<C: fmt::Debug + Eq + Hash> Classes<C> {
	/// The index of `class`, if seen, whose strength in `strong` must be the one `promised`.
	fn known(&self, class: &C, promised: bool, strong: &[bool]) -> Option<usize> {
		let index = match self.few.iter().position(|few| few == class) {
			Some(index) => index,
			None => *self.index.get(class)?,
		};
		assert!(
			strong[index] == promised,
			"`fairness` promises class {class:?} both weak and strong fairness"
		);
		Some(index)
	}
}

impl<'p, M: Fair, Q, K: Recall<Q>> Recorder<'p, M, Q, K> {
	fn new(properties: &'p [Property<'p, M>]) -> Self {
		Self {
			properties,
			index: Index::new(),
			graph: Graph::new(properties.len()),
			classes: Classes {
				index: HashMap::new(),
				few: Vec::new(),
			},
		}
	}

	/// The index of `class`, added on first sight, which must keep its strength.
	fn class(&mut self, class: M::Class, strong: bool) -> usize {
		if let Some(index) = self.classes.known(&class, strong, &self.graph.strong) {
			return index;
		}
		let index = self.graph.strong.len();
		if index < FEW {
			self.classes.few.push(class.clone());
		}
		self.graph.strong.push(strong);
		self.classes.index.insert(class, index);
		index
	}
}

impl<M: Fair, Q, K: Recall<Q>> Record<M, Q, K> for Recorder<'_, M, Q, K> {
	type Id = u32;

	fn visit(&mut self, key: &Q, probe: K::Probe, index: u32) -> Result<u32, u32> {
		let visited = K::number(&mut self.index, key, probe);
		if let Ok(new) = visited {
			graph::admit(new as usize);
			debug_assert_eq!(new, index, "states are numbered as visited");
		}
		visited
	}

	fn seen(&self, key: &Q, probe: K::Probe) -> Option<u32> {
		K::find(&self.index, key, probe)
	}

	fn expand(&mut self, state: &M) {
		self.graph.state();
		for (property, marks) in self.properties.iter().zip(&mut self.graph.marks) {
			marks.push(property.mark(state));
		}
	}

	fn step(&mut self, state: &M, event: &M::Event, next: &M, to: u32) {
		// A step into another state sharing this one's key is no stutter: it may take a class or
		// break a step predicate forever.
		if to as usize + 1 == self.graph.begun() && next == state {
			return;
		}
		let class = state
			.fairness(event)
			.promise()
			.map(|(class, strong)| self.class(class, strong));
		self.graph.edge(to, class);
		for (property, steps) in self.properties.iter().zip(&mut self.graph.steps) {
			if let Some(holds) = property.holds(state, next) {
				steps.push(u32::from(holds));
			}
		}
	}
}

/// A recorded step to replay: the state it reaches, the class it takes, if fair, and what the
/// property's step predicate, if it has one, says of it.
struct Hop {
	to: u32,
	class: Option<usize>,
	holds: Option<bool>,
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

	/// Replay from `init`, finding each hop's event by stepping into another state that `is` its
	/// own, with its class and step predicate, so the violation holds the events alone and
	/// replays without the graph. `known` numbers a class the search saw, given whether it is
	/// strong.
	fn run<M: Fair>(
		self,
		init: &M,
		nodes: &[Node],
		is: impl Fn(&M, u32) -> bool,
		known: impl Fn(&M::Class, bool) -> Option<usize>,
		property: &Property<'_, M>,
	) -> Violation<Trace<M>> {
		let (mut events, mut state) = path(init, nodes, self.start);
		assert!(
			is(&state, self.start),
			"a replayed path reached a different state: `events` or `step` is not deterministic"
		);
		let mut offered = Vec::new();
		let mut spare = None;
		let mut hop = |state: &mut M, hop: Hop| {
			offered.clear();
			state.events(&mut offered);
			for event in offered.drain(..) {
				// A step that leaves the machine in `state` is a stutter, so no edge records it.
				let Ok(Taken { next: Some(next), .. }) = Taken::new(state, &event, &mut spare, None) else {
					continue;
				};
				if *next == *state || !is(next, hop.to) {
					continue;
				}
				let class = state.fairness(&event).promise().map(|(class, strong)| {
					known(&class, strong).unwrap_or_else(|| {
						panic!(
							"a replayed step by {event:?} takes class {class:?}, which the search never saw: `fairness` is not deterministic"
						)
					})
				});
				if class == hop.class && property.holds(state, next) == hop.holds {
					*state = spare.take().expect("stepped");
					return event;
				}
			}
			panic!(
				"a recorded step did not replay: `events`, `step`, `fairness`, or a step predicate is not deterministic, or a quotient key merges states that behave differently"
			);
		};
		events.extend(self.stem.into_iter().map(|to| hop(&mut state, to)));
		let entry = state.clone();
		let cycle = self.cycle.into_iter().map(|to| hop(&mut state, to)).collect();
		Violation {
			rule: property.name,
			path: Counterexample::Lasso {
				stem: Trace {
					init: init.clone(),
					events,
				},
				cycle: Trace {
					init: entry,
					events: cycle,
				},
			},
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
