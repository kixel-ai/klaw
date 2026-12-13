//! Liveness: properties of whole behaviors, checked under the environment's fairness.
//!
//! A behavior is an infinite path from the initial state. As in TLA+, it may stop stepping
//! (stutter) in any state forever, and fairness is what rules that out: a [`Fair`] machine
//! promises classes of its events weak or strong fairness, as `WF` and `SF` do. A step back
//! into the same state is a stutter too, so it neither takes a class nor enables one.
//!
//! [`Checker::live`] records the state graph while it searches, then finds the strongly connected
//! components (Tarjan) of the states a counterexample may stay in. A component where a weakly
//! fair class is enabled in every state and never taken inside holds no fair cycle, and the
//! states of a component that enable a strongly fair class never taken inside cannot be on
//! one, so they are removed and what remains is split again, until each component left is fair
//! or empty. A fair component that breaks the property yields a lasso: a shortest stem into
//! it and a cycle inside it that takes every class it must, the TLC way.

use std::collections::{HashMap, VecDeque};
use std::fmt;
use std::hash::Hash;
use std::num::{NonZeroU32, NonZeroU64};

use crate::matching::{Exact, Matching, States, Wide};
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
	/// It keeps the state graph, which a safety check does not: a step costs 8 bytes, and a
	/// state about 100 more than in [`check`](Checker::check).
	///
	/// # Panics
	///
	/// If [`step`](crate::Machine::step) changes a machine it refuses an event in, or if a
	/// replay ends somewhere else because [`events`](Explore::events) or `step` is not
	/// deterministic. Also if the graph would hold more than 2^32 states, or a shortest stem
	/// would take 2^32 steps or more.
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

fn live<M: Fair, K: Matching<M>>(
	init: &M,
	bounds: Bounds,
	properties: &[Property<M>],
	observe: impl FnMut(&M, bool, usize, u32) -> bool,
) -> Result<(Stats, Vec<Node>), Error<M>> {
	let mut graph = Graph::<M, K>::new(properties);
	let mut nodes = Vec::new();
	let done = search(init, bounds, true, observe, &Identity, &mut graph, &mut nodes);
	let stats = verdict(init, &nodes, done)?;
	graph.offsets.push(graph.edges.len());

	// Nodes are in visiting order, so a parent precedes each child.
	let mut depth = vec![0u32; nodes.len()];
	for (i, node) in nodes.iter().enumerate().skip(1) {
		depth[i] = depth[node.parent as usize] + 1;
	}
	for (i, property) in properties.iter().enumerate() {
		if let Some(lasso) = graph.lasso(i, &property.kind, &depth) {
			return Err(Error::Violation(graph.replay(init, &nodes, lasso, property.name)));
		}
	}
	Ok((stats, nodes))
}

/// A fairness class's index into `Graph::strong`, stored one up so an edge's
/// `Option<Class>` packs into 4 bytes.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Class(NonZeroU32);

impl Class {
	fn index(self) -> usize {
		self.0.get() as usize - 1
	}
}

/// The states `0..n` as graph indices. `search` admits at most 2^32 states, indexed up to
/// `u32::MAX`, so every index fits; a larger `n` is a broken graph.
fn states(n: usize) -> impl DoubleEndedIterator<Item = u32> + ExactSizeIterator {
	(0..n).map(|s| u32::try_from(s).expect("a state index fits in u32"))
}

/// A state's group in `Graph::lasso`: a component, or a set awaiting a split. Each component
/// found gets a fresh one. Each split drops a state from every later component, so there are
/// at most as many components as states, plus the first group: one too many for a `u32` at
/// 2^32 states.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Group(NonZeroU64);

impl Group {
	const FIRST: Self = Self(NonZeroU64::MIN);

	fn next(self) -> Self {
		Self(self.0.checked_add(1).expect("fewer than 2^64 groups"))
	}
}

/// A step between two different states.
#[derive(Clone, Copy)]
struct Edge {
	to: u32,
	/// The class it takes, if fair.
	class: Option<Class>,
}

/// The state graph of a liveness search, with what each property reads of it.
struct Graph<'p, M: Fair, K: Matching<M>> {
	properties: &'p [Property<M>],
	/// Each visited state's index.
	index: States<M, K, u32>,
	/// Each state's first edge, then the end of the last state's.
	offsets: Vec<usize>,
	edges: Vec<Edge>,
	classes: HashMap<M::Class, Class>,
	/// Whether each class is strongly fair.
	strong: Vec<bool>,
	/// Per property, per state: bit 0 its first predicate, bit 1 its second.
	marks: Vec<Vec<u8>>,
	/// Per property, per edge: whether its step predicate holds; empty for state properties.
	steps: Vec<Vec<bool>>,
}

impl<M: Fair, K: Matching<M>> Record<M, M, K> for Graph<'_, M, K> {
	fn visit(&mut self, state: &M, probe: K::Probe, index: u32) -> bool {
		self.index.insert(state, probe, index)
	}

	fn seen(&self, state: &M, probe: K::Probe) -> bool {
		self.index.get(state, probe).is_some()
	}

	fn expand(&mut self, state: &M) {
		self.offsets.push(self.edges.len());
		for (property, marks) in self.properties.iter().zip(&mut self.marks) {
			marks.push(match &property.kind {
				Kind::Eventually(p) | Kind::Settles(p) => u8::from(p(state)),
				Kind::LeadsTo(p, q) => u8::from(p(state)) | u8::from(q(state)) << 1,
				Kind::StepsSettle(_) => 0,
			});
		}
	}

	fn step(&mut self, state: &M, event: &M::Event, next: &M, probe: K::Probe) {
		let from = self.offsets.len() - 1;
		let to = *self.index.get(next, probe).expect("a step's target is visited");
		if to as usize == from {
			return;
		}
		let class = state.fairness(event).map(|class| self.class(class));
		self.edges.push(Edge { to, class });
		for (property, steps) in self.properties.iter().zip(&mut self.steps) {
			if let Kind::StepsSettle(a) = &property.kind {
				steps.push(a(state, next));
			}
		}
	}
}

/// What a cycle must pass through to break a property, beyond staying in its region.
enum Need {
	Nothing,
	/// A state whose mark this holds of.
	State(fn(u8) -> bool),
	/// An edge the property's step predicate fails on.
	Edge,
}

/// How a lasso's stem reaches its cycle's component. On equal length, through a trigger,
/// whose cycle needs nothing more.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Stem {
	/// The search's shortest path to a trigger, then the region.
	Triggered,
	/// The search's shortest path, for a cycle that passes a trigger itself.
	Direct,
}

/// A requirement a cycle meets by passing through it.
#[derive(Clone, Copy, PartialEq)]
enum Visit {
	/// A step taking this class.
	Takes(Class),
	/// A state not enabling this class.
	Disables(Class),
	/// What the property needs.
	Needed,
}

/// A counterexample as hops along recorded edges: each the state it leaves and the edge's index.
struct Lasso {
	/// The state the stem leaves the search's tree at, reached by its shortest path.
	start: u32,
	stem: Vec<(u32, usize)>,
	cycle: Vec<(u32, usize)>,
}

impl<'p, M: Fair, K: Matching<M>> Graph<'p, M, K> {
	fn new(properties: &'p [Property<M>]) -> Self {
		Self {
			properties,
			index: States::default(),
			offsets: Vec::new(),
			edges: Vec::new(),
			classes: HashMap::new(),
			strong: Vec::new(),
			marks: properties.iter().map(|_| Vec::new()).collect(),
			steps: properties.iter().map(|_| Vec::new()).collect(),
		}
	}

	/// The index of `class`, added on first sight.
	fn class(&mut self, class: M::Class) -> Class {
		if let Some(&index) = self.classes.get(&class) {
			return index;
		}
		self.strong.push(M::strong(&class));
		let count = u32::try_from(self.strong.len()).expect("fewer than 2^32 classes");
		let index = Class(NonZeroU32::new(count).expect("counted one"));
		self.classes.insert(class, index);
		index
	}

	fn out(&self, state: u32) -> std::ops::Range<usize> {
		self.offsets[state as usize]..self.offsets[state as usize + 1]
	}

	fn enables(&self, state: u32, class: Class) -> bool {
		self.out(state).any(|e| self.edges[e].class == Some(class))
	}

	/// A shortest-stemmed lasso breaking property `i`, if any.
	fn lasso(&self, i: usize, kind: &Kind<M>, depth: &[u32]) -> Option<Lasso> {
		let marks = &self.marks[i];
		let n = marks.len();
		// The states a counterexample stays in once started, and what its cycle needs.
		let (region, need): (Box<dyn Fn(u32) -> bool>, Need) = match kind {
			Kind::Eventually(_) => (Box::new(|s| marks[s as usize] & 1 == 0), Need::Nothing),
			Kind::Settles(_) => (Box::new(|_| true), Need::State(|mark| mark & 1 == 0)),
			Kind::LeadsTo(..) => (Box::new(|s| marks[s as usize] & 2 == 0), Need::Nothing),
			Kind::StepsSettle(_) => (Box::new(|_| true), Need::Edge),
		};
		// Where it may start, in index order, which is depth order.
		let starts: Vec<u32> = match kind {
			Kind::LeadsTo(..) => states(n).filter(|&s| marks[s as usize] == 1).collect(),
			_ if region(0) => vec![0],
			_ => Vec::new(),
		};

		// Breadth first through the region, joined by each start once the search's shortest
		// path reaches it, so `dist` is a shortest stem's length and `via` its last hop's state.
		let mut dist: Vec<Option<u32>> = vec![None; n];
		let mut via: Vec<Option<u32>> = vec![None; n];
		let mut queue: VecDeque<u32> = VecDeque::new();
		let mut seeds = starts.iter().copied().peekable();
		loop {
			let seed = match (seeds.peek(), queue.front()) {
				(Some(&s), Some(&q)) => Some(depth[s as usize]) <= dist[q as usize],
				(Some(_), None) => true,
				(None, Some(_)) => false,
				(None, None) => break,
			};
			if seed {
				let s = seeds.next().expect("peeked");
				if dist[s as usize].is_none() {
					dist[s as usize] = Some(depth[s as usize]);
					queue.push_back(s);
				}
				continue;
			}
			let u = queue.pop_front().expect("nonempty");
			let d = dist[u as usize].expect("queued");
			for e in self.out(u) {
				let to = self.edges[e].to;
				if dist[to as usize].is_none() && region(to) {
					// A stem may pass a state twice, once on the search's path and once in the
					// region, so it can outgrow the state count.
					dist[to as usize] = Some(d.checked_add(1).expect("a stem shorter than 2^32 steps"));
					via[to as usize] = Some(u);
					queue.push_back(to);
				}
			}
		}

		// Each state's group: the component, or the set awaiting a split, it is in.
		let mut group: Vec<Option<Group>> = dist.iter().map(|d| d.map(|_| Group::FIRST)).collect();
		let mut work: Vec<Vec<u32>> = vec![states(n).filter(|&s| group[s as usize].is_some()).collect()];
		let mut groups = Group::FIRST;
		let mut tarjan = Tarjan::new(n);
		let mut tally = Tally::new(self.strong.len());
		// The fair component breaking the property with the shortest stem: its length, how it
		// gets there, and the entry.
		let mut best: Option<(Group, (u32, Stem, u32))> = None;
		while let Some(set) = work.pop() {
			let Some(&first) = set.first() else {
				continue;
			};
			let id = group[first as usize].expect("grouped");
			let (states, ends) = tarjan.run(self, &set, id, &group);
			let mut begin = 0;
			for &end in &ends {
				let scc = &states[begin..end];
				begin = end;
				groups = groups.next();
				let g = groups;
				for &s in scc {
					group[s as usize] = Some(g);
				}
				tally.count(self, scc, g, &group);
				let weak_starved = tally.touched.iter().any(|&c| {
					!self.strong[c.index()] && !tally.taken[c.index()] && tally.enabled[c.index()] == scc.len()
				});
				let starved: Vec<Class> = tally
					.touched
					.iter()
					.copied()
					.filter(|&c| self.strong[c.index()] && !tally.taken[c.index()])
					.collect();
				tally.clear();
				if weak_starved {
					// Every subcycle starves the class too.
					for &s in scc {
						group[s as usize] = None;
					}
					continue;
				}
				if !starved.is_empty() {
					// No fair cycle passes a state enabling a starved strong class; split the rest.
					let (out, rest): (Vec<u32>, Vec<u32>) =
						scc.iter().partition(|&&s| starved.iter().any(|&c| self.enables(s, c)));
					for s in out {
						group[s as usize] = None;
					}
					work.push(rest);
					continue;
				}
				let breaks = match need {
					Need::Nothing => true,
					Need::State(holds) => scc.iter().any(|&s| holds(marks[s as usize])),
					Need::Edge => scc.iter().any(|&s| {
						self.out(s)
							.any(|e| group[self.edges[e].to as usize] == Some(g) && !self.steps[i][e])
					}),
				};
				if !breaks {
					continue;
				}
				let entry = *scc.iter().min_by_key(|&&s| (dist[s as usize], s)).expect("nonempty");
				let mut stem = (dist[entry as usize].expect("grouped"), Stem::Triggered, entry);
				// A cycle may pass the trigger itself, which every later state leaves
				// unanswered, so a component holding one is reached by any shortest path.
				// Each such component is here: its trigger is a start, from which the
				// region reaches all of it.
				if matches!(kind, Kind::LeadsTo(..)) && scc.iter().any(|&s| marks[s as usize] & 1 == 1) {
					let entry = *scc.iter().min_by_key(|&&s| (depth[s as usize], s)).expect("nonempty");
					stem = stem.min((depth[entry as usize], Stem::Direct, entry));
				}
				if best.is_none_or(|(_, b)| stem < b) {
					best = Some((g, stem));
				}
			}
		}

		let (g, (_, how, entry)) = best?;
		let mut stem = Vec::new();
		let mut start = entry;
		let need = match how {
			Stem::Triggered => {
				while let Some(from) = via[start as usize] {
					let e = self.out(from).find(|&e| self.edges[e].to == start).expect("a step in");
					stem.push((from, e));
					start = from;
				}
				stem.reverse();
				need
			}
			Stem::Direct => Need::State(|mark| mark & 1 == 1),
		};
		let cycle = self.cycle(i, g, entry, &need, &group);
		Some(Lasso { start, stem, cycle })
	}

	/// A cycle from `entry` through fair component `g` that meets every requirement: a step
	/// of each fair class taken inside, a state disabling each weakly fair class enabled
	/// somewhere inside but never taken there, and what the property needs.
	fn cycle(&self, i: usize, g: Group, entry: u32, need: &Need, group: &[Option<Group>]) -> Vec<(u32, usize)> {
		let inside = |s: u32| group[s as usize] == Some(g);
		let members: Vec<u32> = states(group.len()).filter(|&s| inside(s)).collect();
		let mut taken = vec![false; self.strong.len()];
		let mut enabled = vec![false; self.strong.len()];
		for &s in &members {
			for e in self.out(s) {
				let Edge { to, class: Some(c) } = self.edges[e] else {
					continue;
				};
				enabled[c.index()] = true;
				taken[c.index()] |= inside(to);
			}
		}
		// In class order, not the map's, so a run is reproducible.
		// `class` keeps the count within `u32`.
		let mut todo: Vec<Visit> = (1..=self.strong.len() as u32)
			.map(|c| Class(NonZeroU32::new(c).expect("from one")))
			.filter_map(|c| match (taken[c.index()], enabled[c.index()]) {
				(true, _) => Some(Visit::Takes(c)),
				// Only weak classes are left enabled but untaken in a fair component.
				(false, true) => Some(Visit::Disables(c)),
				(false, false) => None,
			})
			.collect();
		if !matches!(need, Need::Nothing) {
			todo.push(Visit::Needed);
		}

		let at_state = |s: u32, v: Visit| match v {
			Visit::Disables(c) => !self.enables(s, c),
			Visit::Needed => matches!(need, Need::State(holds) if holds(self.marks[i][s as usize])),
			Visit::Takes(_) => false,
		};
		let at_edge = |e: usize, v: Visit| match v {
			Visit::Takes(c) => self.edges[e].class == Some(c),
			Visit::Needed => matches!(need, Need::Edge) && !self.steps[i][e],
			Visit::Disables(_) => false,
		};

		let mut cycle = Vec::new();
		let mut at = entry;
		todo.retain(|&v| !at_state(at, v));
		let mut parent: Vec<Option<(u32, usize)>> = vec![None; group.len()];
		while !(todo.is_empty() && at == entry) {
			// Breadth first from `at` to the nearest state or step meeting something left, or
			// back to `entry` once nothing is.
			for &s in &members {
				parent[s as usize] = None;
			}
			let mut queue = VecDeque::from([at]);
			let mut end = None;
			'search: while let Some(u) = queue.pop_front() {
				let done = if todo.is_empty() {
					u == entry
				} else {
					todo.iter().any(|&v| at_state(u, v))
				};
				if u != at && done {
					end = Some((u, None));
					break;
				}
				for e in self.out(u) {
					let to = self.edges[e].to;
					if !inside(to) {
						continue;
					}
					if todo.iter().any(|&v| at_edge(e, v)) {
						end = Some((u, Some(e)));
						break 'search;
					}
					if to != at && parent[to as usize].is_none() {
						parent[to as usize] = Some((u, e));
						queue.push_back(to);
					}
				}
			}
			let (u, last) = end.expect("a fair component is strongly connected and meets every requirement");
			let mut hops = Vec::new();
			let mut s = u;
			while s != at {
				let (from, e) = parent[s as usize].expect("on the search's path");
				hops.push((from, e));
				s = from;
			}
			hops.reverse();
			hops.extend(last.map(|e| (u, e)));
			for &(from, e) in &hops {
				let to = self.edges[e].to;
				todo.retain(|&v| !at_state(from, v) && !at_edge(e, v) && !at_state(to, v));
				at = to;
			}
			cycle.extend(hops);
		}
		cycle
	}

	/// Replay a lasso from `init`, finding each hop's event by stepping into its edge's state
	/// with its edge's class, so the violation holds the events alone and replays without the
	/// graph.
	fn replay(&self, init: &M, nodes: &[Node], lasso: Lasso, rule: &'static str) -> Violation<M> {
		let (mut events, mut state) = path(init, nodes, lasso.start);
		assert!(
			self.index.get(&state, K::probe(&state)) == Some(&lasso.start),
			"a replayed path reached a different state: `events` or `step` is not deterministic"
		);
		let mut offered = Vec::new();
		let mut outputs = Vec::new();
		let mut hop = |state: &mut M, e: usize| {
			let Edge { to, class } = self.edges[e];
			offered.clear();
			state.events(&mut offered);
			for event in offered.drain(..) {
				let mut next = state.clone();
				outputs.clear();
				if next.step(event.clone(), &mut outputs).is_err()
					|| self.index.get(&next, K::probe(&next)) != Some(&to)
				{
					continue;
				}
				let recorded = state.fairness(&event).map(|c| self.classes[&c]);
				if recorded == class {
					*state = next;
					return event;
				}
			}
			unreachable!("a recorded step replays");
		};
		for (_, e) in lasso.stem {
			events.push(hop(&mut state, e));
		}
		let cycle = lasso.cycle.into_iter().map(|(_, e)| hop(&mut state, e)).collect();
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

/// Per class, what one component's states and internal steps show.
struct Tally {
	/// States enabling it.
	enabled: Vec<usize>,
	/// Whether a step inside takes it.
	taken: Vec<bool>,
	/// The last state counted as enabling it.
	last: Vec<Option<u32>>,
	/// The classes seen, to clear.
	touched: Vec<Class>,
}

impl Tally {
	fn new(classes: usize) -> Self {
		Self {
			enabled: vec![0; classes],
			taken: vec![false; classes],
			last: vec![None; classes],
			touched: Vec::new(),
		}
	}

	fn count<M: Fair>(
		&mut self,
		graph: &Graph<'_, M, impl Matching<M>>,
		scc: &[u32],
		g: Group,
		group: &[Option<Group>],
	) {
		for &s in scc {
			for e in graph.out(s) {
				let Edge { to, class: Some(class) } = graph.edges[e] else {
					continue;
				};
				let c = class.index();
				if self.last[c].is_none() {
					self.touched.push(class);
				}
				if self.last[c] != Some(s) {
					self.last[c] = Some(s);
					self.enabled[c] += 1;
				}
				self.taken[c] |= group[to as usize] == Some(g);
			}
		}
	}

	fn clear(&mut self) {
		for c in self.touched.drain(..) {
			self.enabled[c.index()] = 0;
			self.taken[c.index()] = false;
			self.last[c.index()] = None;
		}
	}
}

/// Tarjan's strongly connected components, iteratively, over one group's states.
struct Tarjan {
	index: Vec<Option<u32>>,
	low: Vec<u32>,
	on_stack: Vec<bool>,
	stack: Vec<u32>,
	/// Each open state and its next edge to follow.
	calls: Vec<(u32, usize)>,
	/// States opened this run; one past the last index, so up to 2^32.
	counter: usize,
}

impl Tarjan {
	fn new(n: usize) -> Self {
		Self {
			index: vec![None; n],
			low: vec![0; n],
			on_stack: vec![false; n],
			stack: Vec::new(),
			calls: Vec::new(),
			counter: 0,
		}
	}

	/// The components of `set`, whose states are all in group `id`, along edges inside it:
	/// their states one after another, and where each ends.
	fn run<M: Fair>(
		&mut self,
		graph: &Graph<'_, M, impl Matching<M>>,
		set: &[u32],
		id: Group,
		group: &[Option<Group>],
	) -> (Vec<u32>, Vec<usize>) {
		for &s in set {
			self.index[s as usize] = None;
		}
		self.counter = 0;
		let mut states = Vec::with_capacity(set.len());
		let mut ends = Vec::new();
		for &root in set {
			if self.index[root as usize].is_some() {
				continue;
			}
			self.open(root, graph);
			while let Some(&(v, pos)) = self.calls.last() {
				let v = v as usize;
				if pos < graph.offsets[v + 1] {
					self.calls.last_mut().expect("nonempty").1 += 1;
					let w = graph.edges[pos].to;
					if group[w as usize] != Some(id) {
						continue;
					}
					match self.index[w as usize] {
						None => self.open(w, graph),
						Some(index) if self.on_stack[w as usize] => self.low[v] = self.low[v].min(index),
						Some(_) => {}
					}
					continue;
				}
				self.calls.pop();
				if let Some(&(u, _)) = self.calls.last() {
					self.low[u as usize] = self.low[u as usize].min(self.low[v]);
				}
				if Some(self.low[v]) == self.index[v] {
					// The component is the stack from `v` up.
					let at = self
						.stack
						.iter()
						.rposition(|&w| w as usize == v)
						.expect("v is on the stack");
					for w in self.stack.drain(at..) {
						self.on_stack[w as usize] = false;
						states.push(w);
					}
					ends.push(states.len());
				}
			}
		}
		(states, ends)
	}

	fn open<M: Fair>(&mut self, v: u32, graph: &Graph<'_, M, impl Matching<M>>) {
		let index = u32::try_from(self.counter).expect("a run opens each of at most 2^32 states once");
		self.index[v as usize] = Some(index);
		self.low[v as usize] = index;
		self.counter += 1;
		self.stack.push(v);
		self.on_stack[v as usize] = true;
		self.calls.push((v, graph.offsets[v as usize]));
	}
}

#[cfg(test)]
mod test;
