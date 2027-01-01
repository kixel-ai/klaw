//! Liveness: properties of whole behaviors, checked under the environment's fairness.
//!
//! A behavior is an infinite path from the initial state. As in TLA+, it may stop stepping
//! (stutter) in any state forever, and fairness is what rules that out: a [`Fair`] machine
//! promises classes of its events weak or strong fairness, as `WF` and `SF` do. A step back
//! into the same state is a stutter too, so it neither takes a class nor enables one. A step into
//! another state sharing its [`canonical`](Checker::canonical) or [`quotient`](Checker::quotient)
//! key still counts. The graph records it as a loop.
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
//! Recoverability asks what some path can reach rather than what every fair one does, so it reads
//! no fairness: [`Checker::properties`] records the same graph for any [`Machine`], and a search
//! backward from the target's states finds the nearest state that cannot reach one. A rule about
//! the past reads none either: a search forward from the states whose past fails it finds the
//! nearest state it breaks in.
//!
//! A deadline asks what every path does, fair or not, but only of its steps: a path misses one by
//! taking too many, or by reaching a state no step leaves, before the target. Going backward
//! through the states short of the target finds the longest path left from each, unbounded where
//! it can reach a cycle, and the nearest such dead end, in time that the deadline does not grow.
//!
//! On several threads, `threads` appends each level to one graph as the parallel
//! search numbers its frontier. Ties within a level can differ between runs.
//!
//! Everything past the recording is apart from the machine: `store` holds the graph's arrays,
//! `graph` the graph, `flood` goes through it on several threads, `fair` finds its fair components,
//! `lasso` a counterexample among them, `recover` a state that cannot recover, `deadline` a path
//! that misses a deadline, `past` a state whose past breaks a rule, and `recall` the states a
//! counterexample passes, to replay it.

use std::borrow::Cow;
use std::collections::HashMap;
use std::convert::Infallible;
use std::fmt;
use std::hash::Hash;
use std::marker::PhantomData;
use std::sync::LazyLock;
use std::sync::atomic::{AtomicUsize, Ordering};

use graph::StateGraph;
use lasso::{Form, Levels};
use past::Past;
use recall::Recall;
use recover::Reverse;
use store::Index;

use crate::audit::Promises;
use crate::builder::{AuditReady, Parallel};
use crate::coverage::{Hits, Offer, Seen};
use crate::hash::Engine;
use crate::matching::{FairCanonical, GraphCanonical, matching};
use crate::progress::Hook;
use crate::search::{At, Check, Names, Node, Record, Run, What, path};
use crate::step::Taken;
use crate::{
	Bound, Checker, Counterexample, Error, Exceeded, LassoFairness, LassoFairnessDisabledWeak,
	LassoFairnessNeverEnabled, LassoFairnessTaken, Machine, Report, SearchPhase, Stats, Trace, Vacuous, Violation,
	ViolationKind,
};

/// A machine whose environment promises some of its events fairness.
pub trait Fair: Machine {
	/// Names the class of events one promise covers, such as every step of one stream.
	type Class: Clone + fmt::Debug + Eq + Hash;

	/// Push onto `out`, which starts empty, each promise covering the step from `self` by `event`
	/// into `next`, or nothing if none does.
	///
	/// A class is TLA+'s action: the steps promised under it. It is enabled where one of them
	/// leaves for another state, and taken by such a step; no other step is asked about. One class
	/// must keep one strength in every state, or [`live`](Checker::live) panics. Promising it
	/// twice for one step says no more than once.
	///
	/// Actions may overlap, so promise a step under every formula that covers it. In
	/// `WF_vars(Next) /\ SF_vars(Deliver)` a delivery is a step of both. Promising it `Deliver`
	/// alone would leave `Next` owed while deliveries keep coming, which rules out behaviors the
	/// formula allows, and so may pass a broken property.
	///
	/// An action may also depend on where its step leads, as a send does that the link may drop:
	///
	/// ```
	/// use klaw::{Fair, Fairness, Machine, Property, Step};
	///
	/// /// A link that delivers or drops each message, until the receiver has one.
	/// #[derive(Clone, Debug, PartialEq, Eq, Hash)]
	/// struct Link {
	///     drops: u8,
	///     delivered: bool,
	/// }
	///
	/// #[derive(Clone, Debug, PartialEq, Eq)]
	/// enum Event {
	///     Send { lost: bool },
	/// }
	///
	/// impl Machine for Link {
	///     type Event = Event;
	///
	///     fn events(&self, out: &mut Vec<Event>) {
	///         out.extend([Event::Send { lost: false }, Event::Send { lost: true }]);
	///     }
	///
	///     fn step(&self, event: &Event, cx: Step<'_, Self>) -> klaw::Transition {
	///         if self.delivered {
	///             return cx.refuse();
	///         }
	///         let (next, commit) = cx.mutate();
	///         let lost = match event { Event::Send { lost } => *lost };
	///         next.delivered = !lost;
	///         // Count drops around a ring, so that they may go on forever.
	///         next.drops = (self.drops + u8::from(lost)) % 2;
	///         commit.done()
	///     }
	///
	///     fn quiet(&self) -> Result<(), &'static str> {
	///         Ok(())
	///     }
	/// }
	///
	/// #[derive(Clone, Debug, PartialEq, Eq, Hash)]
	/// enum Class {
	///     Next,
	///     Deliver,
	/// }
	///
	/// impl Fair for Link {
	///     type Class = Class;
	///
	///     /// `WF_vars(Next) /\ SF_vars(Deliver)`
	///     fn fairness(&self, _: &Event, next: &Self, out: &mut Vec<Fairness<Class>>) {
	///         out.push(Fairness::Weak(Class::Next));
	///         if next.delivered {
	///             out.push(Fairness::Strong(Class::Deliver));
	///         }
	///     }
	/// }
	///
	/// let link = Link { drops: 0, delivered: false };
	/// let delivers = Property::eventually("Delivers", |l: &Link| l.delivered);
	/// klaw::checker(link).property(delivers).live().unwrap();
	/// ```
	fn fairness(&self, event: &Self::Event, next: &Self, out: &mut Vec<Fairness<Self::Class>>);
}

/// What the environment promises of a step, with the class `C` a promise covers.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Fairness<C = ()> {
	/// Nothing, as if not pushed: the step may never be taken, however often it is enabled.
	Unfair,
	/// `WF`: a class enabled in every state from some point on is taken infinitely often.
	Weak(C),
	/// `SF`: a class enabled infinitely often is taken infinitely often.
	Strong(C),
}

impl<C> Fairness<C> {
	/// The same promise of a borrowed class.
	fn as_ref(&self) -> Fairness<&C> {
		match self {
			Self::Unfair => Fairness::Unfair,
			Self::Weak(class) => Fairness::Weak(class),
			Self::Strong(class) => Fairness::Strong(class),
		}
	}

	/// The class promised, if any, and whether strongly.
	pub(crate) fn promise(self) -> Option<(C, bool)> {
		match self {
			Self::Unfair => None,
			Self::Weak(class) => Some((class, false)),
			Self::Strong(class) => Some((class, true)),
		}
	}
}

/// The scope of a [`Property`] of every fair behavior, which [`Checker::live`] checks.
#[derive(Clone, Copy, Debug)]
pub struct Liveness;

/// The scope of a [`Property`] of the state graph alone, which [`Checker::properties`] checks
/// without a [`Fair`] machine.
#[derive(Clone, Copy, Debug)]
pub struct Graph;

/// What a search for properties of one scope reads of the machine's fairness.
pub(crate) trait Scope<M: Machine> {
	type Class: Clone + fmt::Debug + Eq + Hash;

	/// Push each promise covering the step of `state` by `event` into `next`, another state.
	fn promise(state: &M, event: &M::Event, next: &M, out: &mut Vec<Fairness<Self::Class>>);
}

impl<M: Fair> Scope<M> for Liveness {
	type Class = M::Class;

	#[inline]
	fn promise(state: &M, event: &M::Event, next: &M, out: &mut Vec<Fairness<M::Class>>) {
		state.fairness(event, next, out);
	}
}

impl<M: Machine> Scope<M> for Graph {
	type Class = Infallible;

	#[inline]
	fn promise(_: &M, _: &M::Event, _: &M, _: &mut Vec<Fairness<Infallible>>) {}
}

type Predicate<'a, M> = std::sync::Arc<dyn Fn(&M) -> bool + Send + Sync + 'a>;
type StepPredicate<'a, M> = std::sync::Arc<dyn Fn(&M, &M) -> bool + Send + Sync + 'a>;

/// A property of the machine's behaviors, named in a [`Violation`] as a rule is. Its scope `F`
/// says what checks it.
///
/// [`eventually`](Property::eventually), [`settles`](Property::settles),
/// [`leads_to`](Property::leads_to) and [`steps_settle`](Property::steps_settle) hold of every
/// fair behavior, so they are [`Liveness`], for [`Checker::live`] on a [`Fair`] machine.
///
/// [`recoverable`](Property::recoverable), [`can_reach`](Property::can_reach) and their `within`
/// forms ask only what some path can reach,
/// [`eventually_within`](Property::eventually_within) and
/// [`leads_to_within`](Property::leads_to_within) bound the steps of every path, fair or not, and
/// [`once`](Property::once), [`historically`](Property::historically) and
/// [`since`](Property::since) ask only what came before a state, so they need no fairness. The
/// fairness-dependent constructors return [`Liveness`] properties. The path and past-time
/// constructors return [`Graph`] properties. Graph properties can also be registered in a
/// [`Checker::live`] search beside fairness-dependent properties.
///
/// Give each property in a check a unique name. A conditional property requires its first state
/// predicate to hold in at least one reachable state, even if the target already holds there.
/// See [`allow_vacuous`](Property::allow_vacuous) for the conditional forms and how to opt out.
///
/// Predicates must be `Send + Sync` even on one thread. They may borrow for `'a`.
///
/// ```
/// # use klaw::{Fair, Fairness, Machine, Property, Step};
/// # #[derive(Clone, Debug, PartialEq, Eq, Hash)]
/// # struct Counter(u8);
/// # impl Machine for Counter {
/// #     type Event = ();
/// #     fn events(&self, out: &mut Vec<()>) {
/// #         out.push(());
/// #     }
/// #     fn step(&self, _: &(), cx: Step<'_, Self>) -> klaw::Transition {
/// #         if self.0 == 3 {
/// #             return cx.refuse();
/// #         }
/// #         cx.update(|next| next.0 += 1)
/// #     }
/// #     fn quiet(&self) -> Result<(), &'static str> {
/// #         Ok(())
/// #     }
/// # }
/// # impl Fair for Counter {
/// #     type Class = ();
/// #     fn fairness(&self, (): &(), _: &Self, out: &mut Vec<Fairness>) {
/// #         out.push(Fairness::Weak(()));
/// #     }
/// # }
/// let last = vec![3];
/// let done = Property::settles("Done", |c: &Counter| last.contains(&c.0));
/// klaw::checker(Counter(0)).property(done).live().unwrap();
/// ```
///
/// For example, borrowing a `Cell` fails because it is not `Sync`.
///
/// ```compile_fail,E0277
/// let asked = std::cell::Cell::new(false);
/// let _ = klaw::Property::<u8>::settles("Asked", |_| asked.replace(true));
/// ```
pub struct Property<'a, M, F = Liveness> {
	pub(crate) name: Cow<'static, str>,
	kind: Kind<'a, M>,
	allow_vacuous: bool,
	scope: PhantomData<F>,
}

impl<M, F> Clone for Property<'_, M, F> {
	fn clone(&self) -> Self {
		Self {
			name: self.name.clone(),
			kind: self.kind.clone(),
			allow_vacuous: self.allow_vacuous,
			scope: PhantomData,
		}
	}
}

/// A scope-neutral property stored by a checker builder.
pub(crate) struct PropertyData<'a, M> {
	name: Cow<'static, str>,
	kind: Kind<'a, M>,
	allow_vacuous: bool,
}

impl<'a, M, F> From<Property<'a, M, F>> for PropertyData<'a, M> {
	fn from(property: Property<'a, M, F>) -> Self {
		Self {
			name: property.name,
			kind: property.kind,
			allow_vacuous: property.allow_vacuous,
		}
	}
}

impl<'a, M> PropertyData<'a, M> {
	pub(crate) fn name(&self) -> &Cow<'static, str> {
		&self.name
	}
	pub(crate) fn into_property<F>(self) -> Property<'a, M, F> {
		Property {
			name: self.name,
			kind: self.kind,
			allow_vacuous: self.allow_vacuous,
			scope: PhantomData,
		}
	}
}

impl<'a, M, F> Property<'a, M, F> {
	pub(crate) fn into_data(self) -> PropertyData<'a, M> {
		self.into()
	}
}

enum Kind<'a, M> {
	/// Within a number of steps, if some, rather than under fairness.
	Eventually(Predicate<'a, M>, Option<usize>),
	Settles(Predicate<'a, M>),
	/// Bounded as `Eventually` is.
	LeadsTo(Predicate<'a, M>, Predicate<'a, M>, Option<usize>),
	StepsSettle(StepPredicate<'a, M>),
	/// From each state matching `from` (all states if absent), some path reaches `target`.
	Reaches {
		from: Option<Predicate<'a, M>>,
		target: Predicate<'a, M>,
		steps: Option<usize>,
	},
	/// Where the first holds, the second held in some state so far.
	Once(Predicate<'a, M>, Predicate<'a, M>),
	/// Where the first holds, the second held in every state so far.
	Historically(Predicate<'a, M>, Predicate<'a, M>),
	/// Where the first holds, the third held in some state so far, and the second in every one after.
	Since(Predicate<'a, M>, Predicate<'a, M>, Predicate<'a, M>),
}

impl<M> Clone for Kind<'_, M> {
	fn clone(&self) -> Self {
		match self {
			Self::Eventually(a, b) => Self::Eventually(a.clone(), *b),
			Self::Settles(a) => Self::Settles(a.clone()),
			Self::LeadsTo(a, b, c) => Self::LeadsTo(a.clone(), b.clone(), *c),
			Self::StepsSettle(a) => Self::StepsSettle(a.clone()),
			Self::Reaches { from, target, steps } => Self::Reaches {
				from: from.clone(),
				target: target.clone(),
				steps: *steps,
			},
			Self::Once(a, b) => Self::Once(a.clone(), b.clone()),
			Self::Historically(a, b) => Self::Historically(a.clone(), b.clone()),
			Self::Since(a, b, c) => Self::Since(a.clone(), b.clone(), c.clone()),
		}
	}
}

/// How to search a state graph for what breaks a property.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Query {
	Lasso(Form),
	/// A state that cannot reach the target, within this many steps if bounded.
	Wedged(Option<usize>),
	/// A path that takes this many steps, or gets stuck, before the target.
	Missed(Form, usize),
	/// A state whose past breaks the rule.
	Past(Past),
}

impl Query {
	fn everywhere(self) -> bool {
		matches!(self, Self::Lasso(form) if form.everywhere())
	}
}

/// Convert a graph-scoped property into the builder's scope-neutral default.
impl<'a, M> From<Property<'a, M, Graph>> for Property<'a, M> {
	fn from(property: Property<'a, M, Graph>) -> Self {
		Self {
			name: property.name,
			kind: property.kind,
			allow_vacuous: property.allow_vacuous,
			scope: PhantomData,
		}
	}
}

impl<'a, M> Property<'a, M, Liveness> {
	/// `<>P`: every behavior reaches a state `p` holds in.
	pub fn eventually(name: impl Into<Cow<'static, str>>, p: impl Fn(&M) -> bool + Send + Sync + 'a) -> Self {
		Self::new(name, Kind::Eventually(std::sync::Arc::new(p), None))
	}

	/// `<>[]P`: every behavior reaches a point from which `p` holds in every state.
	pub fn settles(name: impl Into<Cow<'static, str>>, p: impl Fn(&M) -> bool + Send + Sync + 'a) -> Self {
		Self::new(name, Kind::Settles(std::sync::Arc::new(p)))
	}

	/// `[](P => <>Q)`: every behavior through a state `p` holds in reaches one `q` holds in.
	/// With `p` always true it says `q` keeps coming back (`[]<>Q`): no livelock away from it.
	pub fn leads_to(
		name: impl Into<Cow<'static, str>>,
		p: impl Fn(&M) -> bool + Send + Sync + 'a,
		q: impl Fn(&M) -> bool + Send + Sync + 'a,
	) -> Self {
		Self::new(
			name,
			Kind::LeadsTo(std::sync::Arc::new(p), std::sync::Arc::new(q), None),
		)
	}

	/// `<>[][A]_vars`: every behavior reaches a point after which `a` holds on every step from
	/// a state to the next, such as one that leaves a field alone.
	///
	/// A step back into the same state is a stutter that `a` never sees, whatever outputs it
	/// emits, as in TLA+, where outputs are part of the state. A machine whose outputs must
	/// settle too records what it emits in its state.
	pub fn steps_settle(name: impl Into<Cow<'static, str>>, a: impl Fn(&M, &M) -> bool + Send + Sync + 'a) -> Self {
		Self::new(name, Kind::StepsSettle(std::sync::Arc::new(a)))
	}
}

impl<'a, M, F> Property<'a, M, F> {
	fn new(name: impl Into<Cow<'static, str>>, kind: Kind<'a, M>) -> Self {
		Self {
			name: name.into(),
			kind,
			allow_vacuous: false,
			scope: PhantomData,
		}
	}

	/// Allow this property to pass when no reachable state triggers it. By default that gives
	/// [`Error::Vacuous`]. This never suppresses a counterexample.
	///
	/// The trigger is `p` for [`leads_to`](Self::leads_to), `from` for [`leads_to_within`](Self::leads_to_within),
	/// [`can_reach`](Self::can_reach) and [`can_reach_within`](Self::can_reach_within), and `when` for
	/// [`once`](Self::once), [`historically`](Self::historically) and [`since`](Self::since).
	///
	/// This has no effect on unconditional properties. `eventually`, `eventually_within`, `settles`,
	/// `steps_settle`, `recoverable` and `recoverable_within` are never vacuous.
	pub fn allow_vacuous(mut self) -> Self {
		self.allow_vacuous = true;
		self
	}
}

impl<'a, M> Property<'a, M, Graph> {
	/// `AG EF P`: from every reachable state, some path reaches a state `target` holds in, so
	/// nothing the machine does leaves it wedged.
	///
	/// It promises that a way back remains, not that any behavior takes it, as
	/// [`leads_to`](Property::leads_to) does under fairness. The counterexample is a shortest
	/// trace to a state with no way to the target.
	pub fn recoverable(name: impl Into<Cow<'static, str>>, target: impl Fn(&M) -> bool + Send + Sync + 'a) -> Self {
		Self::reaches(name, None, None, target)
	}

	/// `AG(P => EF Q)`: from every reachable state `from` holds in, some path reaches a state
	/// `target` holds in, as [`recoverable`](Property::recoverable) says of every state.
	pub fn can_reach(
		name: impl Into<Cow<'static, str>>,
		from: impl Fn(&M) -> bool + Send + Sync + 'a,
		target: impl Fn(&M) -> bool + Send + Sync + 'a,
	) -> Self {
		Self::reaches(name, None, Some(std::sync::Arc::new(from)), target)
	}

	/// [`recoverable`](Property::recoverable) in at most `steps` steps from every state. With
	/// zero, `target` holds in every state.
	///
	/// A step back into the same state is a stutter, which no shortest path takes.
	pub fn recoverable_within(
		name: impl Into<Cow<'static, str>>,
		steps: usize,
		target: impl Fn(&M) -> bool + Send + Sync + 'a,
	) -> Self {
		Self::reaches(name, Some(steps), None, target)
	}

	/// [`can_reach`](Property::can_reach) in at most `steps` steps from every state `from` holds
	/// in, counted as [`recoverable_within`](Property::recoverable_within) does.
	pub fn can_reach_within(
		name: impl Into<Cow<'static, str>>,
		steps: usize,
		from: impl Fn(&M) -> bool + Send + Sync + 'a,
		target: impl Fn(&M) -> bool + Send + Sync + 'a,
	) -> Self {
		Self::reaches(name, Some(steps), Some(std::sync::Arc::new(from)), target)
	}

	/// [`eventually`](Property::eventually) in at most `steps` steps: every path from the initial
	/// state reaches a state `target` holds in by then. With zero, `target` holds in the initial
	/// state.
	///
	/// A deadline counts steps, not time, and reads no fairness: every path must meet it, even by
	/// steps the environment never promises. A step back into the same state is a stutter, which
	/// counts for nothing. A step into a different state with the same [`canonical`](Checker::canonical)
	/// or [`quotient`](Checker::quotient) key counts. A state short of the target with only stutters or no steps
	/// misses the deadline however many steps remain.
	///
	/// So a pass says that a behavior that keeps stepping gets there in time, not that it keeps
	/// stepping: check `eventually` beside it in [`live`](Checker::live) to rule out one that
	/// stops, or stutters, forever.
	///
	/// The counterexample is a shortest trace that misses the deadline. It holds up to `steps`
	/// events past where the deadline starts, though checking one that is met takes no longer for
	/// more steps.
	///
	/// ```
	/// use klaw::{Machine, Property, Step};
	///
	/// /// A queue drained one item, or a pair, at a time.
	/// #[derive(Clone, Debug, PartialEq, Eq, Hash)]
	/// struct Queue(u8);
	///
	/// impl Machine for Queue {
	///     type Event = u8;
	///
	///     fn events(&self, out: &mut Vec<u8>) {
	///         out.extend([1, 2]);
	///     }
	///
	///     fn step(&self, taken: &u8, cx: Step<'_, Self>) -> klaw::Transition {
	///         let Some(left) = self.0.checked_sub(*taken) else { return cx.refuse(); };
	///         cx.update(|next| next.0 = left)
	///     }
	///
	///     fn quiet(&self) -> Result<(), &'static str> {
	///         Ok(())
	///     }
	/// }
	///
	/// let drains = |steps| Property::eventually_within("Drains", steps, |q: &Queue| q.0 == 0);
	/// klaw::checker(Queue(4)).property(drains(4)).properties().unwrap();
	///
	/// // Taking pairs would do it in two, but not every path does.
	/// let violation = klaw::checker(Queue(4)).property(drains(3)).properties().unwrap_err().into_violation().unwrap();
	/// assert_eq!(violation.trace().events, [1, 1, 1]);
	/// ```
	pub fn eventually_within(
		name: impl Into<Cow<'static, str>>,
		steps: usize,
		target: impl Fn(&M) -> bool + Send + Sync + 'a,
	) -> Self {
		Self::new(name, Kind::Eventually(std::sync::Arc::new(target), Some(steps)))
	}

	/// [`leads_to`](Property::leads_to) in at most `steps` steps: every path from a reachable
	/// state `from` holds in reaches one `target` holds in by then, counted as
	/// [`eventually_within`](Property::eventually_within) does. With zero, `target` holds
	/// wherever `from` does.
	///
	/// Check `leads_to` beside it in [`live`](Checker::live) to rule out a behavior that stops
	/// stepping short of the target.
	pub fn leads_to_within(
		name: impl Into<Cow<'static, str>>,
		steps: usize,
		from: impl Fn(&M) -> bool + Send + Sync + 'a,
		target: impl Fn(&M) -> bool + Send + Sync + 'a,
	) -> Self {
		Self::new(
			name,
			Kind::LeadsTo(std::sync::Arc::new(from), std::sync::Arc::new(target), Some(steps)),
		)
	}

	fn reaches(
		name: impl Into<Cow<'static, str>>,
		steps: Option<usize>,
		from: Option<Predicate<'a, M>>,
		target: impl Fn(&M) -> bool + Send + Sync + 'a,
	) -> Self {
		Self::new(
			name,
			Kind::Reaches {
				from,
				target: std::sync::Arc::new(target),
				steps,
			},
		)
	}

	/// `[](P => O Q)`: wherever `when` holds, `earlier` holds in that state or held in one before
	/// it, on every path there.
	///
	/// This and the other rules about the past need no witness of it in the machine, which would
	/// multiply its states. Each asks of every path from the initial state, fair or not, and its
	/// counterexample is a shortest trace to a state `when` holds in whose past breaks it. A step
	/// back into the same state changes no answer.
	///
	/// ```
	/// use klaw::{Machine, Property, Step};
	///
	/// /// A connection that drains before it closes, unless aborted.
	/// #[derive(Clone, Debug, PartialEq, Eq, Hash)]
	/// enum Connection {
	///     Open,
	///     Draining,
	///     Closed,
	/// }
	///
	/// #[derive(Clone, Debug, PartialEq, Eq)]
	/// enum Event {
	///     Drain,
	///     Close,
	///     Abort,
	/// }
	///
	/// impl Machine for Connection {
	///     type Event = Event;
	///
	///     fn events(&self, out: &mut Vec<Event>) {
	///         out.extend([Event::Drain, Event::Close, Event::Abort]);
	///     }
	///
	///     fn step(&self, event: &Event, cx: Step<'_, Self>) -> klaw::Transition {
	///         let next = match (self, event) {
	///             (Self::Open, Event::Drain) => Self::Draining,
	///             (Self::Draining, Event::Close) | (Self::Open, Event::Abort) => Self::Closed,
	///             _ => return cx.refuse(),
	///         };
	///         cx.replace(next).done()
	///     }
	///
	///     fn quiet(&self) -> Result<(), &'static str> {
	///         Ok(())
	///     }
	/// }
	///
	/// let closed = |c: &Connection| *c == Connection::Closed;
	/// let opened = Property::once("Opened", closed, |c| *c == Connection::Open);
	/// klaw::checker(Connection::Open).property(opened).properties().unwrap();
	///
	/// // An abort skips the drain.
	/// let drained = Property::once("Drained", closed, |c| *c == Connection::Draining);
	/// let error = klaw::checker(Connection::Open).property(drained).properties().unwrap_err();
	/// assert_eq!(error.rule(), Some("Drained"));
	/// assert_eq!(error.into_violation().unwrap().trace().events.len(), 1);
	/// ```
	pub fn once(
		name: impl Into<Cow<'static, str>>,
		when: impl Fn(&M) -> bool + Send + Sync + 'a,
		earlier: impl Fn(&M) -> bool + Send + Sync + 'a,
	) -> Self {
		Self::new(
			name,
			Kind::Once(std::sync::Arc::new(when), std::sync::Arc::new(earlier)),
		)
	}

	/// `[](P => H Q)`: wherever `when` holds, `always_so_far` holds in that state and held in every
	/// one before it, on every path there, checked as [`once`](Property::once) is.
	pub fn historically(
		name: impl Into<Cow<'static, str>>,
		when: impl Fn(&M) -> bool + Send + Sync + 'a,
		always_so_far: impl Fn(&M) -> bool + Send + Sync + 'a,
	) -> Self {
		Self::new(
			name,
			Kind::Historically(std::sync::Arc::new(when), std::sync::Arc::new(always_so_far)),
		)
	}

	/// `[](P => Q S R)`: wherever `when` holds, `since_when` holds in that state or held in one
	/// before it, and `kept` held in every state after that one up to and including this, on every
	/// path there, checked as [`once`](Property::once) is.
	///
	/// `kept` need not hold where `since_when` does, and where it fails, `since_when` holding again
	/// makes up for it.
	pub fn since(
		name: impl Into<Cow<'static, str>>,
		when: impl Fn(&M) -> bool + Send + Sync + 'a,
		kept: impl Fn(&M) -> bool + Send + Sync + 'a,
		since_when: impl Fn(&M) -> bool + Send + Sync + 'a,
	) -> Self {
		Self::new(
			name,
			Kind::Since(
				std::sync::Arc::new(when),
				std::sync::Arc::new(kept),
				std::sync::Arc::new(since_when),
			),
		)
	}
}

impl<'a, M, F> Property<'a, M, F> {
	fn query(&self) -> Query {
		let bounded = |form, steps: Option<usize>| match steps {
			Some(steps) => Query::Missed(form, steps),
			None => Query::Lasso(form),
		};
		match self.kind {
			Kind::Eventually(_, steps) => bounded(Form::Eventually, steps),
			Kind::Settles(_) => Query::Lasso(Form::Settles),
			Kind::LeadsTo(_, _, steps) => bounded(Form::LeadsTo, steps),
			Kind::StepsSettle(_) => Query::Lasso(Form::StepsSettle),
			Kind::Reaches { steps, .. } => Query::Wedged(steps),
			Kind::Once(..) => Query::Past(Past::Once),
			Kind::Historically(..) => Query::Past(Past::Historically),
			Kind::Since(..) => Query::Past(Past::Since),
		}
	}

	/// Whether this property has a trigger predicate whose absence can be vacuous.
	fn is_conditional(&self) -> bool {
		match &self.kind {
			Kind::LeadsTo(..) | Kind::Once(..) | Kind::Historically(..) | Kind::Since(..) => true,
			Kind::Reaches { from, .. } => from.is_some(),
			Kind::Eventually(..) | Kind::Settles(_) | Kind::StepsSettle(_) => false,
		}
	}

	/// What the state predicates say of `state`: bit 0 the first, bit 1 the second,
	/// bit 2 the third.
	pub(crate) fn mark(&self, state: &M) -> u32 {
		match &self.kind {
			Kind::Eventually(p, _) | Kind::Settles(p) => u32::from(p(state)),
			Kind::LeadsTo(p, q, _) | Kind::Once(p, q) | Kind::Historically(p, q) => {
				u32::from(p(state)) | u32::from(q(state)) << 1
			}
			Kind::Reaches { from, target, .. } => {
				u32::from(from.as_ref().is_none_or(|p| p(state))) | u32::from(target(state)) << 1
			}
			Kind::Since(p, q, r) => u32::from(p(state)) | u32::from(q(state)) << 1 | u32::from(r(state)) << 2,
			Kind::StepsSettle(_) => 0,
		}
	}

	/// Whether this has a step predicate.
	fn judges(&self) -> bool {
		matches!(self.kind, Kind::StepsSettle(_))
	}

	/// What the step predicate, if this has one, says of the step from `state` to `next`.
	pub(crate) fn holds(&self, state: &M, next: &M) -> Option<bool> {
		match &self.kind {
			Kind::StepsSettle(a) => Some(a(state, next)),
			Kind::Eventually(..)
			| Kind::Settles(_)
			| Kind::LeadsTo(..)
			| Kind::Reaches { .. }
			| Kind::Once(..)
			| Kind::Historically(..)
			| Kind::Since(..) => None,
		}
	}
}

impl<'a, M: Fair + 'a, C: FairCanonical<M>, A: AuditReady, G, P: crate::builder::LiveProperties>
	Checker<'a, M, crate::builder::Full, C, A, G, P>
{
	/// Visit every reachable state, checking every rule as [`check`](Checker::check) does,
	/// then check each property over every behavior the machine's fairness allows, and stop
	/// at the first broken one with a lasso: a shortest stem and a cycle it repeats forever.
	///
	/// [`recoverable`](Property::recoverable) and the other properties that need no fairness mix
	/// in, checked over the same graph, and break with a trace, as in
	/// [`properties`](Checker::properties).
	///
	/// After checking for counterexamples, [`Error::Vacuous`] lists properties whose triggers
	/// were unreachable unless they [allow vacuity](Property::allow_vacuous). A pass also
	/// requires every [`cover`](Checker::cover) goal. The search builds each witness
	/// from the graph's parent links and returns the paths in its [`Report`].
	///
	/// It keeps the state graph, which a safety check does not: a step costs 4 bytes and the
	/// few bits naming its classes, and a state about 20 bytes more than in
	/// [`check`](Checker::check). Like a [`check`](Checker::check) that stops, a broken property
	/// under [`fingerprint`](Checker::fingerprint) takes a second search to replay.
	///
	/// # Panics
	///
	/// If [`fairness`](Fair::fairness) promises one class both weak and strong fairness. If
	/// [`step`](Machine::step) leads back to an equal state that
	/// `Hash` or a key tells apart, or if the second search or the
	/// replay ends somewhere else because [`events`](Machine::events), `step` or `fairness` is
	/// not deterministic. Also if the graph would hold more than 2^32 - 2 states, or a shortest
	/// stem would take 2^32 - 1 steps or more.
	///
	/// ```
	/// use klaw::{Fair, Fairness, Machine, Property, Step};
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
	/// #[derive(Clone, Debug, PartialEq, Eq)]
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
	///     fn step(&self, event: &Event, cx: Step<'_, Self>) -> klaw::Transition {
	///         match event {
	///             Event::Send if !self.sent && !self.acked => cx.update(|next| next.sent = true),
	///             Event::Drop if self.sent && !self.acked => cx.update(|next| next.sent = false),
	///             Event::Ack if self.sent => cx.update(|next| next.acked = true),
	///             _ => return cx.refuse(),
	///         }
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
	///     fn fairness(&self, event: &Event, _: &Self, out: &mut Vec<Fairness<Class>>) {
	///         out.push(match event {
	///             Event::Send => Fairness::Weak(Class::Send),
	///             Event::Ack if self.strong => Fairness::Strong(Class::Ack),
	///             Event::Ack => Fairness::Weak(Class::Ack),
	///             // The link promises nothing about drops.
	///             Event::Drop => Fairness::Unfair,
	///         });
	///     }
	/// }
	///
	/// let acked = || Property::eventually("Acked", |l: &Link| l.acked);
	/// let link = |strong| Link { sent: false, acked: false, strong };
	/// klaw::checker(link(true)).property(acked()).live().unwrap();
	///
	/// // A weakly fair ack is enabled only every other step of send, drop, send, drop, ...
	/// let Err(klaw::Error::Violation(violation)) = klaw::checker(link(false)).property(acked()).live() else {
	///     panic!("expected a broken property");
	/// };
	/// assert_eq!(violation.rule, "Acked");
	/// assert!(violation.trace().events.is_empty());
	/// assert_eq!(violation.cycle().unwrap().len(), 2);
	/// ```
	pub fn live(self) -> Result<Report<Trace<M>>, Error<Trace<M>>> {
		let (checker, properties) = self.take_properties::<Liveness>();
		checker.temporal(&properties)
	}
}

impl<'a, M, C, A: AuditReady, G, P: crate::builder::LiveProperties> Checker<'a, M, Parallel, C, A, G, P>
where
	M: Fair + Send + Sync + 'a,
	M::Class: Send,
	C: FairCanonical<M> + Sync,
	C::Key: Send,
{
	/// As [`live`](Checker::live) on one thread, on the [threads](Checker::threads) set, with the
	/// same verdict, shortest-stem lassos, and shortest witnesses. Ties may differ.
	///
	/// The threads visit the states, record the graph, and analyze it, several properties at once,
	/// though one thread alone splits what lies on cycles. The graph grows one level
	/// at a time. A broken property replays against the recorded keys or fingerprints.
	/// A model panic can require a serial search to name the events.
	///
	/// # Panics
	///
	/// As on one thread. A goal that is not deterministic, or that answers differently for states
	/// sharing a key, can panic while witnesses are built before the report returns.
	pub fn live(self) -> Result<Report<Trace<M>>, Error<Trace<M>>> {
		let (checker, properties) = self.take_properties::<Liveness>();
		checker.temporal(&properties)
	}
}

impl<'a, M, C, A: AuditReady, G> Checker<'a, M, Parallel, C, A, G, crate::builder::GraphProperties>
where
	M: Machine + Send + Sync + 'a,
	C: GraphCanonical<M> + Sync,
	C::Key: Send,
{
	/// As [`properties`](Checker::properties) on one thread, on the [threads](Checker::threads)
	/// set, as [`live`](Checker::live) runs on them.
	///
	/// # Panics
	///
	/// As on one thread. A goal that is not deterministic, or that answers differently for states
	/// sharing a key, can panic while witnesses are built before the report returns.
	pub fn properties(self) -> Result<Report<Trace<M>>, Error<Trace<M>>> {
		let (checker, properties) = self.take_properties::<Graph>();
		checker.temporal(&properties)
	}

	fn temporal<F>(mut self, properties: &[Property<'_, M, F>]) -> Result<Report<Trace<M>>, Error<Trace<M>>>
	where
		F: Scope<M> + Sync,
		F::Class: Send,
	{
		self.validate(
			true,
			&self.goals.0,
			self.goals.has_step_goals(),
			Some(&mut Promises::new(properties)),
		);
		let progress = std::mem::take(&mut self.progress);
		let mut seen = Seen::new(&self.goals);
		let run = self.run(Check);
		let names = Names {
			goal: &|i| &self.goals.0[i].0,
			property: &|i| &properties[i].name,
		};
		let (stats, nodes) = matching!(self.fingerprint, K => threads::search::<_, _, _, K>(
			run,
			self.searches,
			properties,
			names,
			&mut seen,
			progress
		))?;
		seen.report(stats, &self.init, &nodes)
	}
}

impl<'a, M: Machine + 'a, C: GraphCanonical<M>, A: AuditReady, G>
	Checker<'a, M, crate::builder::Full, C, A, G, crate::builder::GraphProperties>
{
	/// Visit every reachable state, checking every rule as [`check`](Checker::check) does,
	/// then check each property of the state graph, such as that every state
	/// [can recover](Property::recoverable), that every path meets
	/// [a deadline](Property::eventually_within), or that one state comes only
	/// [after another](Property::once), and stop at the first broken one with a shortest trace that
	/// breaks it.
	///
	/// The machine need not be [`Fair`]; one that is checks these in [`live`](Checker::live)
	/// beside its other properties, in one search. As there, counterexamples take precedence over
	/// [`Error::Vacuous`], which takes precedence over missing [`cover`](Checker::cover) goals.
	/// A step costs 4 bytes, and a broken property under
	/// [`fingerprint`](Checker::fingerprint) takes a second search to replay. Searching backward
	/// for a target takes 4 bytes a step and about 13 a state more once the search is done, or
	/// about 20 a state for a deadline, and searching for a broken past at most about 16 a state.
	///
	/// ```
	/// use klaw::{Machine, Property, Step};
	///
	/// /// A client that may retry a failed connection, but only so many times.
	/// #[derive(Clone, Debug, PartialEq, Eq, Hash)]
	/// struct Client {
	///     connected: bool,
	///     retries: u8,
	/// }
	///
	/// #[derive(Clone, Debug, PartialEq, Eq)]
	/// enum Event {
	///     Connect,
	///     Fail,
	/// }
	///
	/// impl Machine for Client {
	///     type Event = Event;
	///
	///     fn events(&self, out: &mut Vec<Event>) {
	///         out.extend([Event::Connect, Event::Fail]);
	///     }
	///
	///     fn step(&self, event: &Event, cx: Step<'_, Self>) -> klaw::Transition {
	///         match event {
	///             Event::Connect if !self.connected && self.retries > 0 => {
	///                 let (next, commit) = cx.mutate();
	///                 next.connected = true;
	///                 next.retries -= 1;
	///                 return commit.done();
	///             }
	///             Event::Fail if self.connected => cx.update(|next| next.connected = false),
	///             _ => return cx.refuse(),
	///         }
	///     }
	///
	///     fn quiet(&self) -> Result<(), &'static str> {
	///         Ok(())
	///     }
	/// }
	///
	/// let client = || klaw::checker(Client { connected: false, retries: 2 });
	/// let retries = Property::can_reach("Retries", |c: &Client| c.retries > 0, |c| c.connected);
	/// client().property(retries).properties().unwrap();
	///
	/// // Out of retries, a second failure is for good.
	/// let recovers = Property::recoverable("Recovers", |c: &Client| c.connected);
	/// let violation = client().property(recovers).properties().unwrap_err().into_violation().unwrap();
	/// assert_eq!(violation.rule, "Recovers");
	/// assert!(!violation.is_lasso());
	/// assert_eq!(violation.trace().events.len(), 4);
	/// ```
	///
	/// A liveness property needs a [`Fair`] machine and [`live`](Checker::live). This example's
	/// `Idle` machine is not fair, so the call is rejected:
	///
	/// ```compile_fail,E0599
	/// # use klaw::{Machine, Property, Step};
	/// # #[derive(Clone, Debug, PartialEq, Eq, Hash)]
	/// # struct Idle;
	/// # impl Machine for Idle {
	/// #     type Event = ();
	/// #     fn events(&self, _: &mut Vec<()>) {}
	/// #     fn step(&self, _: &(), cx: Step<'_, Self>) -> klaw::Transition {
	/// #         cx.refuse()
	/// #     }
	/// # }
	/// let _ = klaw::checker(Idle).property(Property::eventually("Idle", |_: &Idle| true)).live();
	/// ```
	///
	/// On one or several threads, [`canonical`](Checker::canonical) can merge symmetric
	/// states. Each predicate must agree across states sharing a key. [`audit`](Checker::audit)
	/// compares their answers on the concrete states it visits.
	///
	/// ```
	/// # use klaw::{Graph, Machine, Property, Step};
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
	/// let idle = || Property::<_, Graph>::recoverable("Idle", |_: &Idle| true);
	/// klaw::checker(Idle).canonical(|_| ()).audit().property(idle()).properties().unwrap();
	/// klaw::checker(Idle).parallel().canonical(|_| ()).audit().property(idle()).properties().unwrap();
	/// ```
	///
	/// # Panics
	///
	/// As [`live`](Checker::live) does, fairness aside.
	pub fn properties(self) -> Result<Report<Trace<M>>, Error<Trace<M>>> {
		let (checker, properties) = self.take_properties::<Graph>();
		checker.temporal(&properties)
	}

	fn temporal<F: Scope<M>>(mut self, properties: &[Property<'_, M, F>]) -> Result<Report<Trace<M>>, Error<Trace<M>>> {
		self.validate(
			true,
			&self.goals.0,
			self.goals.has_step_goals(),
			Some(&mut Promises::new(properties)),
		);
		let progress = std::mem::take(&mut self.progress);
		let goals = &self.goals.0;
		let names = Names {
			goal: &|i| &goals[i].0,
			property: &|i| &properties[i].name,
		};
		let mut hits = Hits::new(&self.goals);
		let observe = |offer: &Offer<'_, M>, depth, index, at: Option<&At>| hits.observe(offer, depth, index, at);
		let (stats, nodes) = matching!(self.fingerprint, K => search::<M, F, C, K>(
			self.run(Check), properties, names, (!goals.is_empty()).then_some(observe), progress
		))?;
		hits.report(stats, &self.init, &nodes)
	}
}

fn search<M: Machine, F: Scope<M>, C: GraphCanonical<M>, K: Recall<C::Key>>(
	run: Run<'_, M, C, Check>,
	properties: &[Property<'_, M, F>],
	names: Names<'_>,
	observe: Option<impl FnMut(&Offer<'_, M>, usize, u32, Option<&At>) -> bool>,
	mut progress: Hook<'_>,
) -> Result<(Stats, Vec<Node>), Error<Trace<M>>> {
	let recorded = record::<M, F, C, K>(run, properties, names, observe, &mut progress)?;
	finish::<M, F, C, K>(run, properties, recorded, progress)
}

fn finish<M: Machine, F: Scope<M>, C: GraphCanonical<M>, K: Recall<C::Key>>(
	run: Run<'_, M, C, Check>,
	properties: &[Property<'_, M, F>],
	recorded: Recorded<F::Class, Index<K::Key, K::Tag>>,
	mut progress: Hook<'_>,
) -> Result<(Stats, Vec<Node>), Error<Trace<M>>> {
	let Recorded {
		stats,
		nodes,
		graph,
		classes,
		visited,
	} = recorded;
	analyze(run.init, &nodes, stats, &mut progress)?;
	// The analysis reads the graph alone, so free the tables before it allocates.
	let kept = K::keep(visited);
	broken::<M, F, C, K>(run, properties, &nodes, stats, graph, &classes, 1, |states| {
		if K::SEARCHES {
			progress.tell(stats, SearchPhase::Replay);
		}
		K::recall(kept, run.init, run.bounds, run.canonical, states.into_iter())
	})?;
	Ok((stats, nodes))
}

/// Give the caller a chance to stop before analyzing the complete graph.
fn analyze<M: Machine>(init: &M, nodes: &[Node], stats: Stats, progress: &mut Hook<'_>) -> Result<(), Error<Trace<M>>> {
	if progress.tell(stats, SearchPhase::Analyze) {
		// Every state was visited, so the last is the deepest.
		let (events, _) = path(init, nodes, nodes.len() as u32 - 1);
		return Err(Error::Exceeded(Box::new(Exceeded {
			bound: Bound::Stopped,
			stats,
			levels: std::mem::take(progress).into_levels(),
			trace: Trace {
				init: init.clone(),
				events,
			},
		})));
	}
	Ok(())
}

/// What a search that visited every state, breaking no rule, recorded.
struct Recorded<C, V> {
	stats: Stats,
	nodes: Vec<Node>,
	graph: StateGraph,
	classes: Classes<C>,
	/// The tables of the visited states.
	visited: V,
}

#[expect(clippy::type_complexity, reason = "what was recorded, or a verdict")]
fn record<M: Machine, F: Scope<M>, C: GraphCanonical<M>, K: Recall<C::Key>>(
	run: Run<'_, M, C, Check>,
	properties: &[Property<'_, M, F>],
	names: Names<'_>,
	observe: Option<impl FnMut(&Offer<'_, M>, usize, u32, Option<&At>) -> bool>,
	progress: &mut Hook<'_>,
) -> Result<Recorded<F::Class, Index<K::Key, K::Tag>>, Error<Trace<M>>> {
	let mut recorder = Recorder::<M, F, C::Key, K>::new(properties);
	let mut nodes = Vec::new();
	let done = run.search(observe, names, &mut recorder, &mut nodes, progress);
	let stats = run.verdict(&nodes, done)?;
	let Recorder {
		index: visited,
		mut graph,
		classes,
		..
	} = recorder;
	graph.end();
	Ok(Recorded {
		stats,
		nodes,
		graph,
		classes,
		visited,
	})
}

/// `Err` of the first of `properties` that `graph` breaks. `recall` is what the index kept of the
/// key of each state given it, once the graph is freed. The analysis runs on up to `threads`
/// threads. `stats` is what the search covered.
#[expect(clippy::too_many_arguments, reason = "all that the search recorded")]
fn broken<M: Machine, F: Scope<M>, C: GraphCanonical<M>, K: Recall<C::Key>>(
	run: Run<'_, M, C, Check>,
	properties: &[Property<'_, M, F>],
	nodes: &[Node],
	stats: Stats,
	mut graph: StateGraph,
	classes: &Classes<F::Class>,
	threads: usize,
	recall: impl FnOnce(Vec<u32>) -> HashMap<u32, K::Key>,
) -> Result<(), Error<Trace<M>>> {
	let levels = LazyLock::new(|| Levels::new(nodes.iter().map(|node| node.parent)));
	let reverse = LazyLock::new(|| Reverse::new(&graph));
	let queries: Vec<_> = properties.iter().map(Property::query).collect();
	let everywhere = queries.iter().any(|query| query.everywhere());
	let shared = everywhere.then(|| lasso::everywhere(&graph, threads));

	let together = if flood::spreads(&graph, threads) { threads } else { 1 };
	// Only some take more than one thread, which share what the rest leave.
	let wide = (queries.iter())
		.filter(|query| matches!(query, Query::Lasso(form) if !form.everywhere()))
		.count();
	let each = (threads.saturating_sub(queries.len() - wide) / wide.max(1)).max(1);
	let find = |i: usize| {
		let search = |form| lasso::Search {
			graph: &graph,
			property: i,
			form,
			levels: &levels,
			threads: each,
		};
		match queries[i] {
			Query::Lasso(form) => search(form).run(shared.as_ref()),
			Query::Missed(form, steps) => deadline::missed(&search(form), steps, || &reverse),
			Query::Wedged(steps) => recover::wedged(&graph, i, steps, || &reverse).map(|start| lasso::Path {
				start,
				stem: Vec::new(),
				cycle: None,
			}),
			Query::Past(past) => past::broken(&graph, i, past, &levels),
		}
	};
	// The first property known to be broken. Each is begun after those before it, so all of those
	// are searched, and only later ones, which say nothing more, are skipped.
	let first = AtomicUsize::new(usize::MAX);
	let paths = crate::chunks::collect(together, queries.len(), |i| {
		if first.load(Ordering::Relaxed) < i {
			return None;
		}
		let path = find(i)?;
		first.fetch_min(i, Ordering::Relaxed);
		Some(path)
	});
	let Some((i, path)) = (0..).zip(paths).find_map(|(i, path)| Some((i, path?))) else {
		let properties: Vec<_> = properties
			.iter()
			.zip(&graph.marks)
			.filter(|(property, _)| property.is_conditional() && !property.allow_vacuous)
			.filter(|(_, marks)| !graph.states().any(|s| marks.get(s as usize) & 1 != 0))
			.map(|(property, _)| property.name.clone())
			.collect();
		if !properties.is_empty() {
			return Err(Error::Vacuous(Box::new(Vacuous { stats, properties })));
		}
		return Ok(());
	};
	let fairness = path.cycle.as_ref().map(|cycle| {
		lasso_fairness(
			&graph,
			path.start,
			&path.stem,
			cycle,
			levels.depth(path.start) as usize + path.stem.len(),
			classes,
		)
	});

	let hops = |edges: Vec<usize>| -> Vec<Hop> {
		edges
			.into_iter()
			.map(|e| Hop {
				to: graph.to(e),
				classes: graph.classes(e).collect(),
				holds: (queries[i] == Query::Lasso(Form::StepsSettle)).then(|| graph.holds(i, e)),
			})
			.collect()
	};
	let replay = Replay {
		start: path.start,
		stem: hops(path.stem),
		cycle: path.cycle.map(hops),
	};
	// Free the graph too before recalling the states may search again.
	drop((reverse, shared, levels));
	let strong = std::mem::take(&mut graph.strong);
	drop(graph);
	let states = recall(replay.states().collect());
	let engine = Engine::detect();
	let mut violation = replay.run(
		run.init,
		nodes,
		|state, index| {
			let key = run.canonical.key(state);
			K::matches(&states[&index], &key, K::probe(engine, &key))
		},
		|class, promised| classes.known(class, promised, &strong),
		&properties[i],
		stats,
	);
	violation.set_lasso_fairness(fairness.map(Box::new));
	Err(Error::Violation(Box::new(violation)))
}

fn lasso_fairness<C: fmt::Debug + Eq + Hash>(
	graph: &StateGraph,
	start: u32,
	stem: &[usize],
	cycle: &[usize],
	stem_len: usize,
	classes: &Classes<C>,
) -> LassoFairness {
	let entry = stem.last().map_or(start, |&edge| graph.to(edge));
	let mut states = Vec::with_capacity(cycle.len().max(1));
	states.push(entry);
	for &edge in cycle.iter().take(cycle.len().saturating_sub(1)) {
		states.push(graph.to(edge));
	}

	let mut taken = vec![None; graph.strong.len()];
	for (offset, &edge) in cycle.iter().enumerate() {
		for class in graph.classes(edge) {
			taken[class].get_or_insert(stem_len + offset + 1);
		}
	}
	let mut enabled = vec![false; graph.strong.len()];
	let mut disabled = vec![None; graph.strong.len()];
	let mut here = vec![false; graph.strong.len()];
	for (offset, &state) in states.iter().enumerate() {
		here.fill(false);
		for class in graph.out(state).flat_map(|edge| graph.classes(edge)) {
			here[class] = true;
		}
		for (class, &here) in here.iter().enumerate() {
			if here {
				enabled[class] = true;
			} else {
				disabled[class].get_or_insert(stem_len + offset);
			}
		}
	}

	let mut report = LassoFairness {
		taken: Vec::new(),
		disabled_weak: Vec::new(),
		never_enabled: Vec::new(),
	};
	let mut names = vec![String::new(); graph.strong.len()];
	for (class, &index) in &classes.index {
		names[index] = format!("{class:?}");
	}
	for class in 0..graph.strong.len() {
		let name = std::mem::take(&mut names[class]);
		if let Some(step) = taken[class] {
			report.taken.push(LassoFairnessTaken {
				class: name,
				strong: graph.strong[class],
				step,
			});
		} else if !enabled[class] {
			report.never_enabled.push(LassoFairnessNeverEnabled {
				class: name,
				strong: graph.strong[class],
			});
		} else if !graph.strong[class] {
			report.disabled_weak.push(LassoFairnessDisabledWeak {
				class: name,
				step: disabled[class].expect("an enabled class is disabled in a fair cycle"),
			});
		} else {
			unreachable!("a fair cycle cannot starve a strong class");
		}
	}
	// Threads race to number the classes. Entries alike in every field may tie.
	(report.taken).sort_unstable_by(|a, b| (a.step, &a.class, a.strong).cmp(&(b.step, &b.class, b.strong)));
	(report.disabled_weak).sort_unstable_by(|a, b| (a.step, &a.class).cmp(&(b.step, &b.class)));
	(report.never_enabled).sort_unstable_by(|a, b| (&a.class, a.strong).cmp(&(&b.class, b.strong)));
	report
}

/// Why a search refuses a step back into an equal state that it matches as another.
const TOLD_APART: &str = "a step led back to an equal state that was told apart: equal states must feed `Hash` the same input and share a key";

/// What a liveness search records of each state visited and step taken.
struct Recorder<'p, M: Machine, F: Scope<M>, Q, K: Recall<Q>> {
	properties: &'p [Property<'p, M, F>],
	/// Which properties have a step predicate.
	judges: Vec<usize>,
	/// Each visited state's index, by its key.
	index: Index<K::Key, K::Tag>,
	graph: StateGraph,
	classes: Classes<F::Class>,
	/// The last step's promises, then the classes they name, kept to reuse.
	promised: Vec<Fairness<F::Class>>,
	taken: Vec<usize>,
}

/// Each class's index into `StateGraph::strong`.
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
		same_strength(class, strong[index], promised);
		Some(index)
	}

	fn new() -> Self {
		Self {
			index: HashMap::new(),
			few: Vec::new(),
		}
	}

	/// Add `class`, not seen before, as the next of `strong`, returning its index. Every call of
	/// `C` comes before the first change, so one that panics adds nothing: another thread may
	/// still read both.
	fn add(&mut self, class: C, promised: bool, strong: &mut Vec<bool>) -> usize
	where
		C: Clone,
	{
		let index = strong.len();
		if index < FEW {
			self.index.insert(class.clone(), index);
			self.few.push(class);
		} else {
			self.index.insert(class, index);
		}
		strong.push(promised);
		index
	}
}

/// # Panics
///
/// If `class` was promised strong fairness, or weak, and now is `promised` the other.
fn same_strength(class: &impl fmt::Debug, strong: bool, promised: bool) {
	assert!(
		strong == promised,
		"`fairness` promises class {class:?} both weak and strong fairness"
	);
}

impl<'p, M: Machine, F: Scope<M>, Q, K: Recall<Q>> Recorder<'p, M, F, Q, K> {
	fn new(properties: &'p [Property<'p, M, F>]) -> Self {
		Self {
			properties,
			judges: judges(properties),
			index: Index::new(),
			graph: StateGraph::new(properties.len()),
			classes: Classes::new(),
			promised: Vec::new(),
			taken: Vec::new(),
		}
	}
}

impl<M: Machine, F: Scope<M>, Q, K: Recall<Q>> Record<M, Q, K> for Recorder<'_, M, F, Q, K> {
	type Id = u32;

	const LIMIT: Option<u32> = Some(graph::MOST as u32);
	const OVERFLOW: &'static str = graph::OVERFLOW;

	fn visit(&mut self, key: &Q, probe: K::Probe, index: u32, at: &At) -> Result<u32, u32> {
		let visited = K::number(&mut self.index, key, probe);
		if let Ok(new) = visited {
			if new as usize >= graph::MOST {
				at.overflow(graph::OVERFLOW);
			}
			debug_assert_eq!(new, index, "states are numbered as visited");
		}
		visited
	}

	fn seen(&self, key: &Q, probe: K::Probe) -> Option<u32> {
		K::number_of(&self.index, key, probe)
	}

	fn expand(&mut self, state: &M, at: &At) {
		self.graph.state();
		for (index, (property, marks)) in self.properties.iter().zip(&mut self.graph.marks).enumerate() {
			at.what.set(What::Property(index));
			marks.push(property.mark(state));
		}
	}

	/// A step into another state sharing this one's key is no stutter: it may take a class or
	/// break a step predicate forever.
	///
	/// # Panics
	///
	/// If the states are equal but told apart, as an edge between them would read as progress
	/// no behavior makes.
	fn stutters(&self, state: &M, next: &M, to: &u32) -> bool {
		let equal = next == state;
		assert!(!equal || *to as usize + 1 == self.graph.begun(), "{TOLD_APART}");
		equal
	}

	fn step(&mut self, state: &M, event: &M::Event, next: &M, to: u32, at: &At) {
		at.what.set(What::Fairness);
		F::promise(state, event, next, &mut self.promised);
		self.taken.clear();
		// Borrowed rather than drained, and only the properties that judge steps visited, as a dev
		// build compiles this unoptimized, where each iterator adapter costs calls a step.
		for promise in &self.promised {
			if let Some((class, strong)) = promise.as_ref().promise() {
				let strengths = &mut self.graph.strong;
				let index = (self.classes.known(class, strong, strengths))
					.unwrap_or_else(|| self.classes.add(class.clone(), strong, strengths));
				self.taken.push(index);
			}
		}
		self.promised.clear();
		canonical(&mut self.taken);
		self.graph.edge(to, &self.taken);
		for &i in &self.judges {
			let property = &self.properties[i];
			at.what.set(What::Property(i));
			let holds = property.holds(state, next).expect("a step predicate");
			self.graph.steps[i].push(u32::from(holds));
		}
	}
}

/// Which of `properties` have a step predicate.
fn judges<M: Machine, F: Scope<M>>(properties: &[Property<'_, M, F>]) -> Vec<usize> {
	(0..properties.len()).filter(|&i| properties[i].judges()).collect()
}

/// Order the classes one step takes, each once.
#[inline]
fn canonical(classes: &mut Vec<usize>) {
	if classes.len() > 1 {
		classes.sort_unstable();
		classes.dedup();
	}
}

/// A recorded step to replay: the state it reaches, the classes it takes, ascending, and what
/// the property's step predicate, if it has one, says of it.
struct Hop {
	to: u32,
	classes: Vec<usize>,
	holds: Option<bool>,
}

/// A counterexample, apart from the graph.
struct Replay {
	/// The state the stem leaves the search's tree at.
	start: u32,
	stem: Vec<Hop>,
	/// `None` for a trace, which the stem ends.
	cycle: Option<Vec<Hop>>,
}

impl Replay {
	/// The state it leaves the tree at, then each it hops to.
	fn states(&self) -> impl Iterator<Item = u32> {
		[self.start]
			.into_iter()
			.chain(self.stem.iter().chain(self.cycle.iter().flatten()).map(|hop| hop.to))
	}

	/// Replay from `init`, finding each hop's event by stepping into another state that `is` its
	/// own, with its classes and step predicate, so the violation holds the events alone and
	/// replays without the graph. `known` numbers a class the search saw, given whether it is
	/// strong.
	fn run<M: Machine, F: Scope<M>>(
		self,
		init: &M,
		nodes: &[Node],
		is: impl Fn(&M, u32) -> bool,
		known: impl Fn(&F::Class, bool) -> Option<usize>,
		property: &Property<'_, M, F>,
		stats: Stats,
	) -> Violation<Trace<M>> {
		let (mut events, mut state) = path(init, nodes, self.start);
		assert!(
			is(&state, self.start),
			"a replayed path reached a different state: `events` or `step` is not deterministic"
		);
		let mut offered = Vec::new();
		let mut spare = None;
		let mut promised = Vec::new();
		let mut classes = Vec::new();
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
				F::promise(state, &event, next, &mut promised);
				classes.clear();
				classes.extend(promised.drain(..).filter_map(Fairness::promise).map(|(class, strong)| {
					known(&class, strong).unwrap_or_else(|| {
						panic!(
							"a replayed step by {event:?} takes class {class:?}, which the search never saw: `fairness` is not deterministic"
						)
					})
				}));
				canonical(&mut classes);
				if classes == hop.classes && property.holds(state, next) == hop.holds {
					*state = spare.take().expect("stepped");
					return event;
				}
			}
			panic!(
				"a recorded step did not replay: `events`, `step`, `fairness`, or a step predicate is not deterministic, or a canonical or quotient key merges states that behave differently"
			);
		};
		events.extend(self.stem.into_iter().map(|to| hop(&mut state, to)));
		let stem = Trace {
			init: init.clone(),
			events,
		};
		let path = match self.cycle {
			None => Counterexample::Trace(stem),
			Some(cycle) => Counterexample::Lasso {
				stem,
				cycle: Trace {
					init: state.clone(),
					events: cycle.into_iter().map(|to| hop(&mut state, to)).collect(),
				},
			},
		};
		Violation {
			rule: property.name.clone(),
			kind: match property.query() {
				Query::Lasso(_) => ViolationKind::Liveness,
				Query::Missed(..) => ViolationKind::Deadline,
				Query::Wedged(_) => ViolationKind::Recoverability,
				Query::Past(_) => ViolationKind::Past,
			},
			path,
			lasso_fairness: None,
			stats: Some(stats),
		}
	}
}

mod deadline;
mod fair;
mod flood;
mod graph;
mod lasso;
mod past;
mod recall;
mod recover;
mod store;
mod threads;

#[cfg(test)]
mod test;
