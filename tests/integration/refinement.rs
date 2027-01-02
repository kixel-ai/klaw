use std::cell::Cell;
use std::mem::size_of;

use klaw::{Error, Fair, Fairness, Machine, Property, Step, checker, refinement, walk};

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Abstract(u8);

#[derive(Clone, Debug, PartialEq, Eq)]
enum AbstractEvent {
	Inc,
}

impl Machine for Abstract {
	type Event = AbstractEvent;

	fn events(&self, out: &mut Vec<Self::Event>) {
		if self.0 < 2 {
			out.push(AbstractEvent::Inc);
		}
	}

	fn step(&self, event: &Self::Event, cx: Step<'_, Self>) -> klaw::Transition {
		match event {
			AbstractEvent::Inc if self.0 < 2 => cx.update(|next| next.0 += 1),
			_ => cx.refuse(),
		}
	}

	fn quiet(&self) -> Result<(), &'static str> {
		Ok(())
	}
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Concrete {
	value: u8,
	phase: bool,
	bad_step: bool,
	allow_leap: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum ConcreteEvent {
	Tick,
	Inc,
	Leap,
}

impl Machine for Concrete {
	type Event = ConcreteEvent;

	fn events(&self, out: &mut Vec<Self::Event>) {
		out.extend([ConcreteEvent::Tick, ConcreteEvent::Inc, ConcreteEvent::Leap]);
	}

	fn step(&self, event: &Self::Event, cx: Step<'_, Self>) -> klaw::Transition {
		match event {
			ConcreteEvent::Tick if !self.phase => cx.update(|next| next.phase = true),
			ConcreteEvent::Inc if self.value < 2 => {
				let (next, mut commit) = cx.mutate();
				next.value += 1;
				if self.bad_step {
					next.value += 1;
				}
				commit.emit(|| "inc");
				commit.done()
			}
			ConcreteEvent::Leap if self.allow_leap && self.value == 2 => cx.update(|next| next.value += 1),
			_ => cx.refuse(),
		}
	}

	fn quiet(&self) -> Result<(), &'static str> {
		if self.value == 2 {
			Ok(())
		} else {
			Err("ConcreteDeadlock")
		}
	}
}

fn project(concrete: &Concrete) -> Abstract {
	Abstract(concrete.value)
}

fn make(bad_step: bool) -> klaw::Refinement<Concrete, Abstract, fn(&Concrete) -> Abstract> {
	refinement(
		Concrete {
			value: 0,
			phase: false,
			bad_step,
			allow_leap: false,
		},
		Abstract(0),
		project,
	)
}

#[test]
fn checks_stutter_steps_and_reuses_checker_capabilities() {
	let one = checker(make(false)).audit().check().unwrap();
	let many = checker(make(false)).audit().threads(2).check().unwrap();
	assert_eq!(
		(one.stats.distinct, one.stats.generated),
		(many.stats.distinct, many.stats.generated)
	);
	assert_eq!(one.stats.distinct, 6);

	let mut cursor = walk(make(false));
	cursor
		.run([ConcreteEvent::Tick, ConcreteEvent::Inc, ConcreteEvent::Inc])
		.unwrap();
	assert_eq!(cursor.state().concrete().value, 2);
	cursor.check_quiet().unwrap();

	let mut cursor = walk(make(false));
	cursor.run([ConcreteEvent::Inc]).unwrap();
	assert_eq!(cursor.outputs(), [r#""inc""#]);
}

#[test]
fn rejects_a_concrete_step_without_an_abstract_match() {
	let error = checker(make(true)).check().unwrap_err();
	let Error::Violation(violation) = error else {
		panic!("expected violation");
	};
	assert_eq!(
		(violation.rule.as_ref(), violation.kind),
		("RefinementStep", klaw::ViolationKind::Transition)
	);
	assert_eq!(violation.trace().events, [ConcreteEvent::Inc]);
}

#[test]
fn validates_initial_projection_and_early_quiet_opt_out() {
	let bad = refinement(
		Concrete {
			value: 0,
			phase: false,
			bad_step: false,
			allow_leap: false,
		},
		Abstract(1),
		|concrete| Abstract(concrete.value),
	);
	let Error::Violation(violation) = checker(bad).check().unwrap_err() else {
		panic!("expected violation");
	};
	assert_eq!(violation.rule, "RefinementInit");

	let strict = refinement(
		Concrete {
			value: 0,
			phase: false,
			bad_step: false,
			allow_leap: false,
		},
		Abstract(0),
		|_| Abstract(0),
	);
	let Error::Violation(violation) = checker(strict).check().unwrap_err() else {
		panic!("expected violation");
	};
	assert_eq!(violation.rule, "RefinementQuiet");

	let early = refinement(
		Concrete {
			value: 0,
			phase: false,
			bad_step: false,
			allow_leap: false,
		},
		Abstract(0),
		|_| Abstract(0),
	)
	.allow_early_quiet();
	checker(early).check().unwrap();
}

#[test]
fn explicit_event_mapping_is_checked() {
	let mapped = make(false).map_event(|_, event, _| match event {
		ConcreteEvent::Tick => None,
		ConcreteEvent::Inc => Some(AbstractEvent::Inc),
		ConcreteEvent::Leap => None,
	});
	assert_eq!(checker(mapped).audit().check().unwrap().stats.distinct, 6);
}

#[test]
fn explicit_mapping_requires_an_offered_abstract_event() {
	let mapped = refinement(
		Concrete {
			value: 0,
			phase: false,
			bad_step: false,
			allow_leap: true,
		},
		Abstract(0),
		project,
	)
	.map_event(|_, event, _| match event {
		ConcreteEvent::Leap => Some(AbstractEvent::Inc),
		ConcreteEvent::Tick | ConcreteEvent::Inc => Some(AbstractEvent::Inc),
	});
	let Error::Violation(violation) = checker(mapped).check().unwrap_err() else {
		panic!("expected violation");
	};
	assert_eq!(violation.rule, "RefinementStep");
	assert_eq!(
		violation.trace().events,
		[ConcreteEvent::Inc, ConcreteEvent::Inc, ConcreteEvent::Leap]
	);
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct RuleConcrete {
	value: u8,
	kind: u8,
}

impl Machine for RuleConcrete {
	type Event = ();

	fn events(&self, out: &mut Vec<()>) {
		if self.value == 0 {
			out.push(());
		}
	}

	fn step(&self, _: &(), cx: Step<'_, Self>) -> klaw::Transition {
		cx.update(|next| next.value = 1)
	}

	fn transition(&self, _: &(), _: &Self) -> Result<(), &'static str> {
		if self.kind == 1 {
			Err("ConcreteTransition")
		} else {
			Ok(())
		}
	}

	fn invariant(&self) -> Result<(), &'static str> {
		if self.kind == 2 && self.value == 1 {
			Err("ConcreteInvariant")
		} else {
			Ok(())
		}
	}

	fn quiet(&self) -> Result<(), &'static str> {
		if self.value == 1 { Ok(()) } else { Err("Deadlock") }
	}
}

fn rule_project(concrete: &RuleConcrete) -> Abstract {
	Abstract(concrete.value)
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct StepRuleConcrete;

impl Machine for StepRuleConcrete {
	type Event = ();

	fn events(&self, out: &mut Vec<()>) {
		out.push(());
	}

	fn step(&self, _: &(), cx: Step<'_, Self>) -> klaw::Transition {
		let (_, mut commit) = cx.mutate();
		commit.require(false, "ConcreteStepRule");
		commit.done()
	}

	fn transition(&self, _: &(), _: &Self) -> Result<(), &'static str> {
		panic!("transition must not run after a failed step rule");
	}

	fn quiet(&self) -> Result<(), &'static str> {
		Ok(())
	}
}

#[test]
fn preserves_a_concrete_step_rule_before_transition() {
	let error = checker(refinement(StepRuleConcrete, Abstract(0), |_| Abstract(0)))
		.check()
		.unwrap_err();
	let Error::Violation(violation) = error else {
		panic!("expected violation");
	};
	assert_eq!(
		(violation.rule.as_ref(), violation.kind),
		("ConcreteStepRule", klaw::ViolationKind::StepRule)
	);
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct AbstractRule {
	value: u8,
	break_transition: bool,
	break_invariant: bool,
}

impl Machine for AbstractRule {
	type Event = ();

	fn events(&self, out: &mut Vec<()>) {
		if self.value == 0 {
			out.push(());
		}
	}

	fn step(&self, _: &(), cx: Step<'_, Self>) -> klaw::Transition {
		cx.update(|next| next.value = 1)
	}

	fn transition(&self, _: &(), _: &Self) -> Result<(), &'static str> {
		if self.break_transition {
			Err("AbstractTransition")
		} else {
			Ok(())
		}
	}

	fn invariant(&self) -> Result<(), &'static str> {
		if self.break_invariant && self.value == 1 {
			Err("AbstractInvariant")
		} else {
			Ok(())
		}
	}

	fn quiet(&self) -> Result<(), &'static str> {
		if self.value == 1 { Ok(()) } else { Err("Deadlock") }
	}
}

fn abstract_transition_project(concrete: &RuleConcrete) -> AbstractRule {
	AbstractRule {
		value: concrete.value,
		break_transition: true,
		break_invariant: false,
	}
}

fn abstract_invariant_project(concrete: &RuleConcrete) -> AbstractRule {
	AbstractRule {
		value: concrete.value,
		break_transition: false,
		break_invariant: true,
	}
}

#[test]
fn preserves_concrete_transition_and_invariant_kinds() {
	let transition = checker(refinement(
		RuleConcrete { value: 0, kind: 1 },
		Abstract(0),
		rule_project,
	))
	.check()
	.unwrap_err();
	let Error::Violation(transition) = transition else {
		panic!("expected violation");
	};
	assert_eq!(
		(transition.rule.as_ref(), transition.kind),
		("ConcreteTransition", klaw::ViolationKind::Transition)
	);

	let invariant = checker(refinement(
		RuleConcrete { value: 0, kind: 2 },
		Abstract(0),
		rule_project,
	))
	.check()
	.unwrap_err();
	let Error::Violation(invariant) = invariant else {
		panic!("expected violation");
	};
	assert_eq!(
		(invariant.rule.as_ref(), invariant.kind),
		("ConcreteInvariant", klaw::ViolationKind::Invariant)
	);

	let invariant_before_refinement = checker(refinement(
		RuleConcrete { value: 0, kind: 2 },
		AbstractRule {
			value: 0,
			break_transition: false,
			break_invariant: true,
		},
		abstract_invariant_project,
	))
	.check()
	.unwrap_err();
	let Error::Violation(invariant_before_refinement) = invariant_before_refinement else {
		panic!("expected violation");
	};
	assert_eq!(
		(
			invariant_before_refinement.rule.as_ref(),
			invariant_before_refinement.kind
		),
		("ConcreteInvariant", klaw::ViolationKind::Invariant)
	);
}

#[test]
fn concrete_initial_invariant_precedes_projected_initial_invariant() {
	let error = checker(refinement(
		RuleConcrete { value: 1, kind: 2 },
		AbstractRule {
			value: 1,
			break_transition: false,
			break_invariant: true,
		},
		abstract_invariant_project,
	))
	.check()
	.unwrap_err();
	let Error::Violation(violation) = error else {
		panic!("expected violation");
	};
	assert_eq!(
		(violation.rule.as_ref(), violation.kind),
		("ConcreteInvariant", klaw::ViolationKind::Invariant)
	);
}

#[test]
fn reports_abstract_transition_and_invariant_rules() {
	let transition = checker(refinement(
		RuleConcrete { value: 0, kind: 0 },
		AbstractRule {
			value: 0,
			break_transition: true,
			break_invariant: false,
		},
		abstract_transition_project,
	))
	.check()
	.unwrap_err();
	let Error::Violation(transition) = transition else {
		panic!("expected violation");
	};
	assert_eq!(
		(transition.rule.as_ref(), transition.kind),
		("AbstractTransition", klaw::ViolationKind::Transition)
	);

	let invariant = checker(refinement(
		RuleConcrete { value: 0, kind: 0 },
		AbstractRule {
			value: 0,
			break_transition: false,
			break_invariant: true,
		},
		abstract_invariant_project,
	))
	.check()
	.unwrap_err();
	let Error::Violation(invariant) = invariant else {
		panic!("expected violation");
	};
	assert_eq!(
		(invariant.rule.as_ref(), invariant.kind),
		("AbstractInvariant", klaw::ViolationKind::Invariant)
	);
}

thread_local! {
	static TRANSITION_CALLS: Cell<usize> = const { Cell::new(0) };
	static INVARIANT_CALLS: Cell<usize> = const { Cell::new(0) };
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct CallCountConcrete(u8);

impl Machine for CallCountConcrete {
	type Event = ();

	fn events(&self, out: &mut Vec<()>) {
		if self.0 == 0 {
			out.push(());
		}
	}

	fn step(&self, _: &(), cx: Step<'_, Self>) -> klaw::Transition {
		cx.update(|next| next.0 = 1)
	}

	fn transition(&self, _: &(), _: &Self) -> Result<(), &'static str> {
		TRANSITION_CALLS.with(|calls| calls.set(calls.get() + 1));
		Ok(())
	}

	fn invariant(&self) -> Result<(), &'static str> {
		INVARIANT_CALLS.with(|calls| calls.set(calls.get() + 1));
		Ok(())
	}

	fn quiet(&self) -> Result<(), &'static str> {
		Ok(())
	}
}

fn reset_call_counts() {
	TRANSITION_CALLS.with(|calls| calls.set(0));
	INVARIANT_CALLS.with(|calls| calls.set(0));
}

#[test]
fn valid_steps_check_concrete_transition_and_invariant_once() {
	let mut cursor = walk(refinement(
		CallCountConcrete(0),
		Abstract(0),
		|concrete: &CallCountConcrete| Abstract(concrete.0),
	));
	cursor.run([]).unwrap();
	reset_call_counts();
	cursor.step(()).unwrap();
	assert_eq!(TRANSITION_CALLS.with(Cell::get), 1);
	assert_eq!(INVARIANT_CALLS.with(Cell::get), 1);
}

#[test]
fn refinement_stores_a_compact_initialization_marker() {
	type Compact = klaw::Refinement<CallCountConcrete, Abstract, fn(&CallCountConcrete) -> Abstract>;
	assert_eq!(size_of::<Compact>(), 16);
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct FairConcrete {
	done: bool,
}

impl Machine for FairConcrete {
	type Event = ();

	fn events(&self, out: &mut Vec<()>) {
		if !self.done {
			out.push(());
		}
	}

	fn step(&self, _: &(), cx: Step<'_, Self>) -> klaw::Transition {
		if self.done {
			cx.refuse()
		} else {
			cx.update(|next| next.done = true)
		}
	}

	fn quiet(&self) -> Result<(), &'static str> {
		if self.done { Ok(()) } else { Err("Deadlock") }
	}
}

impl Fair for FairConcrete {
	type Class = ();

	fn fairness(&self, _: &(), _: &Self, out: &mut Vec<Fairness>) {
		out.push(Fairness::Weak(()));
	}
}

fn fair_project(concrete: &FairConcrete) -> Abstract {
	Abstract(if concrete.done { 2 } else { 1 })
}

#[test]
fn forwards_concrete_fairness_to_liveness() {
	let property = Property::eventually(
		"done",
		|state: &klaw::Refinement<FairConcrete, Abstract, fn(&FairConcrete) -> Abstract>| state.concrete().done,
	);
	checker(refinement(
		FairConcrete { done: false },
		Abstract(1),
		fair_project as fn(&FairConcrete) -> Abstract,
	))
	.property(property)
	.live()
	.unwrap();
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Cycle(bool);

impl Machine for Cycle {
	type Event = ();

	fn events(&self, out: &mut Vec<()>) {
		out.push(());
	}

	fn step(&self, _: &(), cx: Step<'_, Self>) -> klaw::Transition {
		cx.update(|next| next.0 = !next.0)
	}
}

#[test]
fn concrete_cycles_do_not_split_the_root() {
	let report = checker(refinement(Cycle(false), Abstract(0), |_| Abstract(0)))
		.check()
		.unwrap();
	assert_eq!(report.stats.distinct, 2);
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct GraphConcrete {
	node: u8,
	edges: Vec<Vec<u8>>,
	abstract_edges: Vec<Vec<u8>>,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct GraphAbstract {
	node: u8,
	edges: Vec<Vec<u8>>,
}

impl Machine for GraphConcrete {
	type Event = u8;

	fn events(&self, out: &mut Vec<u8>) {
		out.extend(0..self.edges.len() as u8);
	}

	fn step(&self, event: &u8, cx: Step<'_, Self>) -> klaw::Transition {
		if self.edges[self.node as usize].contains(event) {
			cx.update(|next| next.node = *event)
		} else {
			cx.refuse()
		}
	}

	fn quiet(&self) -> Result<(), &'static str> {
		if self.edges[self.node as usize].is_empty() {
			Ok(())
		} else {
			Err("ConcreteDeadlock")
		}
	}
}

impl Machine for GraphAbstract {
	type Event = u8;

	fn events(&self, out: &mut Vec<u8>) {
		out.extend(0..self.edges.len() as u8);
	}

	fn step(&self, event: &u8, cx: Step<'_, Self>) -> klaw::Transition {
		if self.edges[self.node as usize].contains(event) {
			cx.update(|next| next.node = *event)
		} else {
			cx.refuse()
		}
	}

	fn quiet(&self) -> Result<(), &'static str> {
		Ok(())
	}
}

fn graph_project(concrete: &GraphConcrete) -> GraphAbstract {
	GraphAbstract {
		node: concrete.node,
		edges: concrete.abstract_edges.clone(),
	}
}

fn graph_oracle(concrete: &[Vec<u8>], abstract_edges: &[Vec<u8>], early_quiet: bool) -> Option<(&'static str, usize)> {
	use std::collections::VecDeque;

	let mut seen = vec![false; concrete.len()];
	let mut queue = VecDeque::from([(0u8, 0usize)]);
	seen[0] = true;
	while let Some((node, depth)) = queue.pop_front() {
		for &target in &concrete[node as usize] {
			let next_depth = depth + 1;
			if target != node && !abstract_edges[node as usize].contains(&target) {
				return Some(("RefinementStep", next_depth));
			}
			if !seen[target as usize] {
				seen[target as usize] = true;
				queue.push_back((target, next_depth));
			}
		}
		if concrete[node as usize].is_empty() && !early_quiet && !abstract_edges[node as usize].is_empty() {
			return Some(("RefinementQuiet", depth));
		}
	}
	None
}

fn lcg(seed: &mut u32) -> u32 {
	*seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
	*seed
}

fn observed_verdict<M: Machine>(
	result: Result<klaw::Report<klaw::Trace<M>>, Error<klaw::Trace<M>>>,
) -> Option<(String, usize)> {
	match result {
		Ok(_) => None,
		Err(Error::Violation(violation)) => Some((violation.rule.to_string(), violation.trace().events.len())),
		Err(error) => panic!("unexpected refinement oracle error: {error}"),
	}
}

#[test]
fn random_graph_oracle_matches_refinement_modes() {
	for seed in 0..128 {
		let mut state = seed;
		let nodes = 2 + (lcg(&mut state) % 4) as usize;
		let make_edges = |state: &mut u32| {
			(0..nodes)
				.map(|_| {
					(0..nodes)
						.filter(|_| lcg(state) % 3 == 0)
						.map(|target| target as u8)
						.collect::<Vec<_>>()
				})
				.collect::<Vec<_>>()
		};
		let concrete_edges = make_edges(&mut state);
		let abstract_edges = make_edges(&mut state);
		for early in [false, true] {
			let init = GraphConcrete {
				node: 0,
				edges: concrete_edges.clone(),
				abstract_edges: abstract_edges.clone(),
			};
			let expected =
				graph_oracle(&concrete_edges, &abstract_edges, early).map(|(rule, depth)| (rule.to_owned(), depth));
			let build = || {
				refinement(
					init.clone(),
					GraphAbstract {
						node: 0,
						edges: abstract_edges.clone(),
					},
					graph_project,
				)
			};
			let observed = if early {
				observed_verdict(checker(build().allow_early_quiet()).check())
			} else {
				observed_verdict(checker(build()).check())
			};
			assert_eq!(observed, expected, "seed {seed}, early {early}");
			if seed % 16 == 0 {
				let observed = if early {
					observed_verdict(checker(build().allow_early_quiet()).threads(2).check())
				} else {
					observed_verdict(checker(build()).threads(2).check())
				};
				assert_eq!(observed, expected, "parallel seed {seed}, early {early}");
				let observed = if early {
					observed_verdict(checker(build().allow_early_quiet()).audit().check())
				} else {
					observed_verdict(checker(build()).audit().check())
				};
				assert_eq!(observed, expected, "audit seed {seed}, early {early}");
			}
		}
	}
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct RichConcreteEdge {
	label: u8,
	target: u8,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct RichAbstractEdge {
	label: u8,
	target: u8,
	step_rule: bool,
	transition_rule: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct RichConcrete {
	node: u8,
	edges: Vec<Vec<RichConcreteEdge>>,
	projection: Vec<u8>,
	abstract_edges: Vec<Vec<RichAbstractEdge>>,
	abstract_invariant_bad: Vec<bool>,
	mapping: Vec<Vec<Option<u8>>>,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct RichAbstract {
	node: u8,
	edges: Vec<Vec<RichAbstractEdge>>,
	invariant_bad: Vec<bool>,
}

impl Machine for RichConcrete {
	type Event = u8;

	fn events(&self, out: &mut Vec<Self::Event>) {
		out.extend(self.edges[self.node as usize].iter().map(|edge| edge.label));
	}

	fn step(&self, event: &Self::Event, cx: Step<'_, Self>) -> klaw::Transition {
		let Some(edge) = self.edges[self.node as usize].iter().find(|edge| edge.label == *event) else {
			return cx.refuse();
		};
		cx.update(|next| next.node = edge.target)
	}

	fn quiet(&self) -> Result<(), &'static str> {
		if self.edges[self.node as usize].is_empty() {
			Ok(())
		} else {
			Err("RichConcreteDeadlock")
		}
	}
}

impl Machine for RichAbstract {
	type Event = u8;

	fn events(&self, out: &mut Vec<Self::Event>) {
		out.extend(self.edges[self.node as usize].iter().map(|edge| edge.label));
	}

	fn step(&self, event: &Self::Event, cx: Step<'_, Self>) -> klaw::Transition {
		let Some(edge) = self.edges[self.node as usize].iter().find(|edge| edge.label == *event) else {
			return cx.refuse();
		};
		let (next, mut commit) = cx.mutate();
		next.node = edge.target;
		commit.require(!edge.step_rule, "RichAbstractStepRule");
		commit.done()
	}

	fn transition(&self, event: &Self::Event, _: &Self) -> Result<(), &'static str> {
		let edge = self.edges[self.node as usize]
			.iter()
			.find(|edge| edge.label == *event)
			.expect("abstract event was offered");
		if edge.transition_rule {
			Err("RichAbstractTransitionRule")
		} else {
			Ok(())
		}
	}

	fn invariant(&self) -> Result<(), &'static str> {
		if self.invariant_bad[self.node as usize] {
			Err("RichAbstractInvariantRule")
		} else {
			Ok(())
		}
	}

	fn quiet(&self) -> Result<(), &'static str> {
		Ok(())
	}
}

fn rich_project(concrete: &RichConcrete) -> RichAbstract {
	RichAbstract {
		node: concrete.projection[concrete.node as usize],
		edges: concrete.abstract_edges.clone(),
		invariant_bad: concrete.abstract_invariant_bad.clone(),
	}
}

fn rich_candidate_rule(edge: &RichAbstractEdge) -> Option<&'static str> {
	if edge.step_rule {
		Some("RichAbstractStepRule")
	} else if edge.transition_rule {
		Some("RichAbstractTransitionRule")
	} else {
		None
	}
}

fn rich_oracle(init: &RichConcrete, early_quiet: bool, explicit: bool) -> Option<(String, usize)> {
	let mut seen = vec![false; init.edges.len()];
	let mut level = vec![0u8];
	seen[0] = true;
	let mut depth = 0;
	while !level.is_empty() {
		let mut next_level = Vec::new();
		let mut deferred = None;
		for node in level {
			let before = init.projection[node as usize];
			let mut quiet = true;
			for edge in &init.edges[node as usize] {
				quiet = false;
				let after = init.projection[edge.target as usize];
				if before != after {
					let mut candidates = Vec::new();
					if explicit {
						if let Some(Some(mapped)) = init.mapping[node as usize].get(edge.label as usize)
							&& init.abstract_edges[before as usize]
								.iter()
								.any(|candidate| candidate.label == *mapped)
						{
							candidates.push(*mapped);
						}
					} else {
						candidates.extend(
							init.abstract_edges[before as usize]
								.iter()
								.map(|candidate| candidate.label),
						);
					}
					let mut matching_rule = None;
					let matched = candidates.into_iter().any(|label| {
						let candidate = init.abstract_edges[before as usize]
							.iter()
							.find(|candidate| candidate.label == label)
							.expect("candidate was offered");
						if candidate.target != after {
							return false;
						}
						if let Some(rule) = rich_candidate_rule(candidate) {
							matching_rule.get_or_insert(rule);
							false
						} else {
							true
						}
					});
					if !matched {
						deferred.get_or_insert((matching_rule.unwrap_or("RefinementStep").to_owned(), depth + 1));
						continue;
					}
				}
				if !seen[edge.target as usize] {
					seen[edge.target as usize] = true;
					if init.abstract_invariant_bad[after as usize] {
						deferred.get_or_insert(("RichAbstractInvariantRule".to_owned(), depth + 1));
					} else {
						next_level.push(edge.target);
					}
				}
			}
			if quiet && !early_quiet && !init.abstract_edges[before as usize].is_empty() {
				return Some(("RefinementQuiet".to_owned(), depth));
			}
		}
		if let Some(deferred) = deferred {
			return Some(deferred);
		}
		level = next_level;
		depth += 1;
	}
	None
}

fn rich_case(seed: u32) -> RichConcrete {
	let mut state = seed;
	let concrete_nodes = 4 + (lcg(&mut state) % 3) as usize;
	let abstract_nodes = 2 + (lcg(&mut state) % 2) as usize;
	let mut projection = vec![0; concrete_nodes];
	for (node, projected) in projection.iter_mut().enumerate().skip(2) {
		*projected = (lcg(&mut state) % abstract_nodes as u32) as u8;
		if node == 2 {
			*projected = 1;
		}
	}
	let mut abstract_invariant_bad = vec![false; abstract_nodes];
	for bad in abstract_invariant_bad.iter_mut().skip(1) {
		*bad = lcg(&mut state) % 4 == 0;
	}
	let mut abstract_edges = vec![Vec::new(); abstract_nodes];
	abstract_edges[0].extend([
		RichAbstractEdge {
			label: 0,
			target: 1,
			step_rule: true,
			transition_rule: false,
		},
		RichAbstractEdge {
			label: 1,
			target: 1,
			step_rule: false,
			transition_rule: false,
		},
		RichAbstractEdge {
			label: 2,
			target: 1,
			step_rule: false,
			transition_rule: true,
		},
	]);
	for (node, edges) in abstract_edges.iter_mut().enumerate().skip(1) {
		let count = (lcg(&mut state) % 4) as u8;
		for label in 0..count {
			edges.push(RichAbstractEdge {
				label,
				target: (lcg(&mut state) % abstract_nodes as u32) as u8,
				step_rule: lcg(&mut state) % 5 == 0,
				transition_rule: lcg(&mut state) % 5 == 0,
			});
		}
		if node == 1 && edges.len() == 1 {
			edges.push(RichAbstractEdge {
				label: 1,
				target: edges[0].target,
				step_rule: false,
				transition_rule: false,
			});
		}
	}
	let mut edges = vec![Vec::new(); concrete_nodes];
	edges[0].extend([
		RichConcreteEdge { label: 0, target: 1 },
		RichConcreteEdge { label: 1, target: 2 },
		RichConcreteEdge { label: 2, target: 3 },
	]);
	for (_node, node_edges) in edges.iter_mut().enumerate().skip(1) {
		let count = (lcg(&mut state) % 4) as u8;
		for label in 0..count {
			node_edges.push(RichConcreteEdge {
				label,
				target: (lcg(&mut state) % concrete_nodes as u32) as u8,
			});
		}
	}
	let mut mapping = vec![vec![None; 8]; concrete_nodes];
	for (node, node_edges) in edges.iter().enumerate() {
		let before = projection[node];
		for edge in node_edges {
			let after = projection[edge.target as usize];
			if before == after {
				continue;
			}
			mapping[node][edge.label as usize] = abstract_edges[before as usize]
				.iter()
				.find(|candidate| candidate.target == after && rich_candidate_rule(candidate).is_none())
				.or_else(|| abstract_edges[before as usize].first())
				.map(|candidate| candidate.label);
		}
	}
	RichConcrete {
		node: 0,
		edges,
		projection,
		abstract_edges,
		abstract_invariant_bad,
		mapping,
	}
}

fn observed_rich<I: Machine, M: Machine>(
	_: I,
	result: Result<klaw::Report<klaw::Trace<M>>, Error<klaw::Trace<M>>>,
) -> Option<(String, usize)> {
	match result {
		Ok(_) => None,
		Err(Error::Violation(violation)) => {
			let events = violation.trace().events.clone();
			let rule = violation.rule.to_string();
			let expected_kind = match rule.as_str() {
				"RichAbstractInvariantRule" => klaw::ViolationKind::Invariant,
				"RefinementQuiet" => klaw::ViolationKind::Quiet,
				"RefinementStep" | "RichAbstractStepRule" | "RichAbstractTransitionRule" => {
					klaw::ViolationKind::Transition
				}
				other => panic!("unexpected rule {other}"),
			};
			assert_eq!(violation.kind, expected_kind, "{rule} reported as {:?}", violation.kind);
			if violation.kind == klaw::ViolationKind::Quiet {
				let mut cursor = walk(violation.trace().init.clone());
				cursor.run(events).unwrap();
				assert!(cursor.check_quiet().is_err(), "quiet violation did not replay");
			} else {
				let mut cursor = walk(violation.trace().init.clone());
				let error = cursor.run(events).unwrap_err();
				assert_eq!(error.rule(), Some(rule.as_str()), "step violation did not replay");
			}
			Some((rule, violation.trace().events.len()))
		}
		Err(error) => panic!("unexpected refinement oracle error: {error}"),
	}
}

#[test]
fn rich_random_graph_oracle_matches_mapping_and_replays_traces() {
	for seed in 0..96 {
		let init = rich_case(seed);
		for early_quiet in [false, true] {
			for explicit in [false, true] {
				let expected = rich_oracle(&init, early_quiet, explicit);
				let observed = match (explicit, early_quiet) {
					(false, false) => observed_rich(
						init.clone(),
						checker(refinement(init.clone(), rich_project(&init), rich_project)).check(),
					),
					(false, true) => observed_rich(
						init.clone(),
						checker(refinement(init.clone(), rich_project(&init), rich_project).allow_early_quiet())
							.check(),
					),
					(true, false) => {
						let mapping = init.mapping.clone();
						let machine = refinement(init.clone(), rich_project(&init), rich_project)
							.map_event(move |concrete, event, _| mapping[concrete.node as usize][*event as usize]);
						observed_rich(init.clone(), checker(machine).check())
					}
					(true, true) => {
						let mapping = init.mapping.clone();
						let machine = refinement(init.clone(), rich_project(&init), rich_project)
							.map_event(move |concrete, event, _| mapping[concrete.node as usize][*event as usize])
							.allow_early_quiet();
						observed_rich(init.clone(), checker(machine).check())
					}
				};
				assert_eq!(
					observed, expected,
					"seed {seed}, early {early_quiet}, explicit {explicit}"
				);

				if seed % 16 == 0 {
					let parallel = match (explicit, early_quiet) {
						(false, false) => observed_rich(
							init.clone(),
							checker(refinement(init.clone(), rich_project(&init), rich_project))
								.threads(2)
								.check(),
						),
						(false, true) => observed_rich(
							init.clone(),
							checker(refinement(init.clone(), rich_project(&init), rich_project).allow_early_quiet())
								.threads(2)
								.check(),
						),
						(true, false) => {
							let mapping = init.mapping.clone();
							let machine = refinement(init.clone(), rich_project(&init), rich_project)
								.map_event(move |concrete, event, _| mapping[concrete.node as usize][*event as usize]);
							observed_rich(init.clone(), checker(machine).threads(2).check())
						}
						(true, true) => {
							let mapping = init.mapping.clone();
							let machine = refinement(init.clone(), rich_project(&init), rich_project)
								.map_event(move |concrete, event, _| mapping[concrete.node as usize][*event as usize])
								.allow_early_quiet();
							observed_rich(init.clone(), checker(machine).threads(2).check())
						}
					};
					assert_eq!(
						parallel, expected,
						"parallel seed {seed}, early {early_quiet}, explicit {explicit}"
					);

					let audit = match (explicit, early_quiet) {
						(false, false) => observed_rich(
							init.clone(),
							checker(refinement(init.clone(), rich_project(&init), rich_project))
								.audit()
								.check(),
						),
						(false, true) => observed_rich(
							init.clone(),
							checker(refinement(init.clone(), rich_project(&init), rich_project).allow_early_quiet())
								.audit()
								.check(),
						),
						(true, false) => {
							let mapping = init.mapping.clone();
							let machine = refinement(init.clone(), rich_project(&init), rich_project)
								.map_event(move |concrete, event, _| mapping[concrete.node as usize][*event as usize]);
							observed_rich(init.clone(), checker(machine).audit().check())
						}
						(true, true) => {
							let mapping = init.mapping.clone();
							let machine = refinement(init.clone(), rich_project(&init), rich_project)
								.map_event(move |concrete, event, _| mapping[concrete.node as usize][*event as usize])
								.allow_early_quiet();
							observed_rich(init.clone(), checker(machine).audit().check())
						}
					};
					assert_eq!(
						audit, expected,
						"audit seed {seed}, early {early_quiet}, explicit {explicit}"
					);
				}
			}
		}
	}
}

#[derive(Debug, PartialEq, Eq)]
enum Verdict {
	Holds,
	Exceeded,
	Broken(&'static str, klaw::ViolationKind, usize),
}

fn verdict<M: Machine>(result: Result<klaw::Report<klaw::Trace<M>>, Error<klaw::Trace<M>>>) -> Verdict {
	match result {
		Ok(_) => Verdict::Holds,
		Err(Error::Exceeded(_)) => Verdict::Exceeded,
		Err(Error::Violation(violation)) => {
			let std::borrow::Cow::Borrowed(rule) = violation.rule else {
				panic!("expected a machine rule");
			};
			Verdict::Broken(rule, violation.kind, violation.trace().events.len())
		}
		Err(error) => panic!("unexpected error: {error}"),
	}
}

/// Two nodes joined by the edges set in `edges`, bit `2 * from + to`, each event naming its target.
/// An edge from a node to itself stays.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct Small {
	node: u8,
	edges: u8,
	/// A bit for each node breaking the invariant.
	bad: u8,
	/// The rule broken by stopping.
	quiet: Option<&'static str>,
	name: &'static str,
}

impl Small {
	fn steps(self, from: u8, to: u8) -> bool {
		self.edges >> (2 * from + to) & 1 == 1
	}

	fn stuck(self, from: u8) -> bool {
		!self.steps(from, 0) && !self.steps(from, 1)
	}

	fn breaks(self, node: u8) -> bool {
		self.bad >> node & 1 == 1
	}
}

impl Machine for Small {
	type Event = u8;

	fn events(&self, out: &mut Vec<u8>) {
		out.extend([0, 1]);
	}

	fn step(&self, to: &u8, cx: Step<'_, Self>) -> klaw::Transition {
		if !self.steps(self.node, *to) {
			cx.refuse()
		} else if *to == self.node {
			cx.stay().done()
		} else {
			cx.update(|next| next.node = *to)
		}
	}

	fn invariant(&self) -> Result<(), &'static str> {
		if self.breaks(self.node) { Err(self.name) } else { Ok(()) }
	}

	fn quiet(&self) -> Result<(), &'static str> {
		self.quiet.map_or(Ok(()), Err)
	}
}

/// The one shortest verdict, by definition rather than by search. A `bounded` check
/// admits only the initial state.
fn small_oracle(concrete: Small, spec: Small, project: [u8; 2], early: bool, bounded: bool) -> Verdict {
	use klaw::ViolationKind::{Invariant, Quiet, Transition};

	let invariant = |node: u8| {
		if concrete.breaks(node) {
			Some(concrete.name)
		} else {
			spec.breaks(project[node as usize]).then_some(spec.name)
		}
	};
	if let Some(rule) = invariant(0) {
		return Verdict::Broken(rule, Invariant, 0);
	}
	let simulates = |from: u8, to: u8| {
		let (from, to) = (project[from as usize], project[to as usize]);
		from == to || spec.steps(from, to)
	};
	let quiet = |node: u8| {
		let node = project[node as usize];
		if spec.stuck(node) {
			spec.quiet
		} else {
			(!early).then_some("RefinementQuiet")
		}
	};
	if concrete.stuck(0) {
		return quiet(0).map_or(Verdict::Holds, |rule| Verdict::Broken(rule, Quiet, 0));
	}
	if concrete.steps(0, 1) {
		if !simulates(0, 1) {
			return Verdict::Broken("RefinementStep", Transition, 1);
		}
		if bounded {
			return Verdict::Exceeded;
		}
		if let Some(rule) = invariant(1) {
			return Verdict::Broken(rule, Invariant, 1);
		}
		if concrete.stuck(1)
			&& let Some(rule) = quiet(1)
		{
			return Verdict::Broken(rule, Quiet, 1);
		}
		if concrete.steps(1, 0) && !simulates(1, 0) {
			return Verdict::Broken("RefinementStep", Transition, 2);
		}
	}
	Verdict::Holds
}

#[test]
fn every_two_node_pair_matches_brute_force() {
	for case in 0..1u32 << 13 {
		let bits = |at: u32, width: u32| (case >> at & ((1 << width) - 1)) as u8;
		let concrete = Small {
			node: 0,
			edges: bits(0, 4),
			bad: bits(4, 1) << 1,
			quiet: None,
			name: "SmallConcrete",
		};
		let projected = [bits(5, 1), bits(6, 1)];
		let spec = Small {
			node: projected[0],
			edges: bits(7, 4),
			bad: bits(11, 1) << 1,
			quiet: (bits(12, 1) == 1).then_some("Deadlock"),
			name: "SmallAbstract",
		};
		let build = || {
			refinement(concrete, spec, move |concrete: &Small| Small {
				node: projected[concrete.node as usize],
				..spec
			})
		};
		macro_rules! compare {
			($machine:expr, $early:expr) => {
				let expected = small_oracle(concrete, spec, projected, $early, false);
				let told = format!("{concrete:?} {spec:?} {projected:?} early {}", $early);
				assert_eq!(verdict(checker($machine).check()), expected, "{told}");
				assert_eq!(
					verdict(checker($machine).audit().check()),
					expected,
					"audit {told}"
				);
				let expected = small_oracle(concrete, spec, projected, $early, true);
				assert_eq!(
					verdict(checker($machine).max_depth(0).check()),
					expected,
					"depth {told}"
				);
				assert_eq!(
					verdict(checker($machine).max_states(1).check()),
					expected,
					"states {told}"
				);
			};
		}
		compare!(build(), false);
		compare!(build().allow_early_quiet(), true);
	}
}

/// An [`Abstract`] whose every state rejects stopping.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct NeverQuiet(u8);

impl Machine for NeverQuiet {
	type Event = ();

	fn events(&self, out: &mut Vec<()>) {
		out.push(());
	}

	fn step(&self, _: &(), cx: Step<'_, Self>) -> klaw::Transition {
		if self.0 < 2 {
			cx.update(|next| next.0 += 1)
		} else {
			cx.refuse()
		}
	}
}

#[test]
fn early_quiet_skips_the_abstract_quiet_rule_only_while_an_abstract_event_is_enabled() {
	use klaw::ViolationKind::Quiet;

	// The concrete machine stops at 1, where the abstract one can still step.
	let build = |init: u8| {
		refinement(
			RuleConcrete { value: 0, kind: 0 },
			NeverQuiet(init),
			move |concrete: &RuleConcrete| NeverQuiet(init + concrete.value),
		)
	};
	assert_eq!(
		verdict(checker(build(0)).check()),
		Verdict::Broken("RefinementQuiet", Quiet, 1)
	);
	assert_eq!(
		verdict(checker(build(0).allow_early_quiet()).audit().check()),
		Verdict::Holds
	);
	// Here neither can, so the abstract rule applies.
	assert_eq!(
		verdict(checker(build(1).allow_early_quiet()).check()),
		Verdict::Broken("Deadlock", Quiet, 1)
	);
}

#[test]
fn an_unmatched_step_is_reported_at_any_bound_before_a_broken_concrete_invariant() {
	for kind in [0, 2] {
		// The projection leaps by two, which no abstract step does.
		let build = || {
			checker(refinement(
				RuleConcrete { value: 0, kind },
				Abstract(0),
				|concrete: &RuleConcrete| Abstract(2 * concrete.value),
			))
		};
		let expected = Verdict::Broken("RefinementStep", klaw::ViolationKind::Transition, 1);
		assert_eq!(verdict(build().check()), expected);
		assert_eq!(verdict(build().max_depth(0).check()), expected);
		assert_eq!(verdict(build().max_states(1).check()), expected);
		assert_eq!(verdict(build().threads(2).max_depth(0).check()), expected);
	}
}

thread_local! {
	static STAY_CALLS: Cell<[usize; 4]> = const { Cell::new([0; 4]) };
}

fn count_stay(call: usize) {
	STAY_CALLS.with(|calls| {
		let mut counts = calls.get();
		counts[call] += 1;
		calls.set(counts);
	});
}

#[derive(Debug, PartialEq, Eq, Hash)]
struct Stays;

impl Clone for Stays {
	fn clone(&self) -> Self {
		count_stay(0);
		Self
	}
}

impl Machine for Stays {
	type Event = ();

	fn events(&self, out: &mut Vec<()>) {
		out.push(());
	}

	fn step(&self, _: &(), cx: Step<'_, Self>) -> klaw::Transition {
		count_stay(1);
		let mut commit = cx.stay();
		commit.emit(|| "stay");
		commit.done()
	}

	fn invariant(&self) -> Result<(), &'static str> {
		count_stay(2);
		Ok(())
	}
}

#[test]
fn a_concrete_stay_clones_projects_and_rechecks_nothing() {
	let mut cursor = walk(refinement(Stays, Abstract(0), |_| {
		count_stay(3);
		Abstract(0)
	}));
	cursor.run([]).unwrap();
	STAY_CALLS.with(|calls| calls.set([0; 4]));
	cursor.step(()).unwrap();
	assert_eq!(STAY_CALLS.with(Cell::get), [0, 1, 0, 0]);
	assert_eq!(cursor.outputs(), [r#""stay""#]);
}

thread_local! {
	/// Calls of [`Flaky::step`], and the [`Flaky`] hook that answers differently each time.
	static FLAKY: Cell<(usize, Hook)> = const { Cell::new((0, Hook::None)) };
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Hook {
	None,
	Project,
	Map,
	Events,
	Step,
}

/// Count up each time `hook` is asked while it is the one that is not deterministic.
fn flaky(hook: Hook) -> u8 {
	FLAKY.with(|flaky| {
		let (calls, broken) = flaky.get();
		if hook == broken {
			flaky.set((calls + 1, broken));
			calls as u8
		} else {
			0
		}
	})
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Flaky(u8);

impl Machine for Flaky {
	type Event = u8;

	fn events(&self, out: &mut Vec<u8>) {
		out.push(0);
		// An event that never matches, so only an audit of every abstract step can notice it.
		out.push(1 + flaky(Hook::Events));
	}

	fn step(&self, event: &u8, cx: Step<'_, Self>) -> klaw::Transition {
		if self.0 != 0 {
			cx.refuse()
		} else if *event == 0 {
			cx.update(|next| next.0 = 1)
		} else {
			cx.update(|next| next.0 = 10 + flaky(Hook::Step))
		}
	}

	fn quiet(&self) -> Result<(), &'static str> {
		Ok(())
	}
}

/// How auditing a refinement of [`Flaky`] panics if only `hook` is not deterministic, where the
/// concrete machine starts at `value` and is projected to `offset` more.
fn audit_flaky(hook: Hook, value: u8, offset: u8, abstract_init: Flaky) -> String {
	FLAKY.with(|flaky| flaky.set((0, Hook::None)));
	let machine = refinement(
		RuleConcrete { value, kind: 0 },
		abstract_init,
		move |concrete: &RuleConcrete| Flaky(concrete.value - offset + flaky(Hook::Project)),
	)
	.map_event(|_, _, _| Some(flaky(Hook::Map)))
	.allow_early_quiet();
	FLAKY.with(|flaky| flaky.set((0, hook)));
	let payload = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
		let _ = checker(machine).audit().check();
	}))
	.expect_err("the audit missed it");
	payload.downcast_ref::<String>().expect("a message").clone()
}

#[test]
fn an_audit_catches_every_hook_that_is_not_deterministic() {
	let cases = [
		// Of the concrete step from 0 to 1.
		(Hook::Project, 0, 0, Flaky(0), "projection is not deterministic"),
		(Hook::Map, 0, 0, Flaky(0), "event mapping is not deterministic"),
		(Hook::Events, 0, 0, Flaky(0), "abstract events are not deterministic"),
		(Hook::Step, 0, 0, Flaky(0), "abstract step is not deterministic"),
		// Of a concrete state that is already quiet.
		(Hook::Events, 1, 1, Flaky(0), "abstract events are not deterministic"),
		(Hook::Step, 1, 1, Flaky(0), "abstract step is not deterministic"),
		// Where the initial projection does not match.
		(Hook::Project, 0, 0, Flaky(9), "projection is not deterministic"),
	];
	for (hook, value, offset, init, expected) in cases {
		let message = audit_flaky(hook, value, offset, init);
		assert!(message.contains(expected), "{hook:?} from {value}: {message}");
	}
}

thread_local! {
	static ABSTRACT_STEPS: Cell<usize> = const { Cell::new(0) };
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct CountedAbstract(u8);

impl Machine for CountedAbstract {
	type Event = ();

	fn events(&self, out: &mut Vec<()>) {
		if self.0 == 0 {
			out.push(());
		}
	}

	fn step(&self, _: &(), cx: Step<'_, Self>) -> klaw::Transition {
		ABSTRACT_STEPS.with(|calls| calls.set(calls.get() + 1));
		cx.update(|next| next.0 = 1)
	}

	fn quiet(&self) -> Result<(), &'static str> {
		Ok(())
	}
}

#[test]
fn an_audit_takes_each_abstract_step_twice_per_concrete_step() {
	ABSTRACT_STEPS.with(|calls| calls.set(0));
	checker(refinement(
		RuleConcrete { value: 0, kind: 0 },
		CountedAbstract(0),
		|concrete: &RuleConcrete| CountedAbstract(concrete.value),
	))
	.audit()
	.check()
	.unwrap();
	// The audit takes the one concrete step twice, and the search once more.
	assert_eq!(ABSTRACT_STEPS.with(Cell::get), 2 * 2 + 1);
}

/// Steps 0, 1, 2, where the abstract machine has no step to 2 and `transition` panics on it.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct PanicsInTransition(u8);

impl Machine for PanicsInTransition {
	type Event = u8;

	fn events(&self, out: &mut Vec<u8>) {
		out.extend((self.0 < 2).then_some(self.0 + 1));
	}

	fn step(&self, event: &u8, cx: Step<'_, Self>) -> klaw::Transition {
		cx.update(|next| next.0 = *event)
	}

	fn transition(&self, _: &u8, next: &Self) -> Result<(), &'static str> {
		assert!(next.0 != 2, "transition boom");
		Ok(())
	}

	fn quiet(&self) -> Result<(), &'static str> {
		Ok(())
	}
}

#[test]
fn a_panicking_transition_is_blamed_where_no_abstract_step_matches() {
	let build = || {
		refinement(PanicsInTransition(0), Abstract(0), |concrete: &PanicsInTransition| {
			Abstract([0, 1, 3][usize::from(concrete.0)])
		})
	};
	let told = |run: &dyn Fn()| {
		let error = std::panic::catch_unwind(std::panic::AssertUnwindSafe(run)).expect_err("did not panic");
		*error.downcast::<String>().expect("a message")
	};
	let runs: [(&str, &dyn Fn()); 4] = [
		("check", &|| drop(checker(build()).check())),
		("audit", &|| drop(checker(build()).audit().check())),
		("parallel", &|| drop(checker(build()).threads(2).check())),
		("walk", &|| drop(walk(build()).run([1, 2]))),
	];
	for (name, run) in runs {
		assert_eq!(
			told(run),
			"klaw: `transition` panicked on 2 after events [1]: transition boom",
			"{name}"
		);
	}
	// A find checks no rules, so it asks `transition` nothing.
	assert!(checker(build()).find(|_| false).unwrap().is_none());
}

thread_local! {
	/// How many [`Heap`]s were cloned afresh rather than over another.
	static FRESH: Cell<usize> = const { Cell::new(0) };
}

/// A ring whose first node is reached again and again, and whose last event is refused once tried.
#[derive(Debug, PartialEq, Eq, Hash)]
struct Heap(Vec<u8>);

impl Clone for Heap {
	fn clone(&self) -> Self {
		FRESH.with(|fresh| fresh.set(fresh.get() + 1));
		Self(self.0.clone())
	}

	fn clone_from(&mut self, source: &Self) {
		self.0.clone_from(&source.0);
	}
}

impl Machine for Heap {
	type Event = u8;

	fn events(&self, out: &mut Vec<u8>) {
		out.extend([0, (self.0[0] + 1) % 50, 0, 200, 0, u8::MAX]);
	}

	fn step(&self, event: &u8, cx: Step<'_, Self>) -> klaw::Transition {
		match *event {
			200 => cx.stay().done(),
			event => cx.try_update(|next| {
				next.0[0] = event;
				event != u8::MAX
			}),
		}
	}
}

/// A refused, repeated or unchanged step leaves its spare for the next, as it does unrefined.
#[test]
fn a_refinement_clones_its_concrete_state_no_more_often_than_a_bare_machine() {
	#[derive(Clone, Debug, PartialEq, Eq, Hash)]
	struct Anywhere(u8);

	impl Machine for Anywhere {
		type Event = u8;

		fn events(&self, out: &mut Vec<u8>) {
			out.extend(0..50);
		}

		fn step(&self, event: &u8, cx: Step<'_, Self>) -> klaw::Transition {
			cx.update(|next| next.0 = *event)
		}
	}

	let fresh = |run: &dyn Fn() -> klaw::Stats| {
		FRESH.with(|fresh| fresh.set(0));
		let stats = run();
		(stats, FRESH.with(Cell::get))
	};
	let heap = || Heap(vec![0; 64]);
	let bare = fresh(&|| checker(heap()).check().unwrap().stats);
	let once = || refinement(heap(), Anywhere(0), |heap: &Heap| Anywhere(heap.0[0]));
	assert_eq!(fresh(&|| checker(once()).check().unwrap().stats), bare);
	// Nested, each layer hands its spare to the next.
	let twice = || refinement(once(), Anywhere(0), |once| Anywhere(once.concrete().0[0]));
	assert_eq!(fresh(&|| checker(twice()).check().unwrap().stats), bare);
}

#[test]
fn find_skips_projection_and_abstract_transition() {
	use std::sync::Arc;
	use std::sync::atomic::{AtomicUsize, Ordering};

	#[derive(Clone, Debug, PartialEq, Eq, Hash)]
	struct CountingAbstract {
		value: u8,
	}

	thread_local! {
		static ABSTRACT_TRANSITIONS: Cell<usize> = const { Cell::new(0) };
	}

	impl Machine for CountingAbstract {
		type Event = ();

		fn events(&self, out: &mut Vec<()>) {
			if self.value < 2 {
				out.push(());
			}
		}

		fn step(&self, _: &(), cx: Step<'_, Self>) -> klaw::Transition {
			if self.value < 2 {
				cx.update(|next| next.value += 1)
			} else {
				cx.refuse()
			}
		}

		fn transition(&self, _: &(), _: &Self) -> Result<(), &'static str> {
			ABSTRACT_TRANSITIONS.with(|calls| calls.set(calls.get() + 1));
			Ok(())
		}

		fn quiet(&self) -> Result<(), &'static str> {
			Ok(())
		}
	}

	let projections = Arc::new(AtomicUsize::new(0));
	let build = || {
		let count = Arc::clone(&projections);
		let machine = refinement(
			Concrete {
				value: 0,
				phase: false,
				bad_step: true,
				allow_leap: false,
			},
			CountingAbstract { value: 0 },
			move |concrete: &Concrete| {
				count.fetch_add(1, Ordering::Relaxed);
				CountingAbstract { value: concrete.value }
			},
		);
		// Reset after the initial projection check during construction.
		projections.store(0, Ordering::Relaxed);
		ABSTRACT_TRANSITIONS.with(|calls| calls.set(0));
		machine
	};

	let found = checker(build()).find(|s| s.concrete().value == 2).unwrap();
	assert!(found.is_some());
	assert_eq!(projections.load(Ordering::Relaxed), 0);
	assert_eq!(ABSTRACT_TRANSITIONS.with(Cell::get), 0);

	let found = checker(build())
		.find_step(|_, event, _| *event == ConcreteEvent::Inc)
		.unwrap();
	assert!(found.is_some());
	assert_eq!(projections.load(Ordering::Relaxed), 0);
	assert_eq!(ABSTRACT_TRANSITIONS.with(Cell::get), 0);

	let found = checker(build()).find_quiet(|s| s.concrete().value == 2).unwrap();
	assert!(found.is_some());
	assert_eq!(projections.load(Ordering::Relaxed), 0);
	assert_eq!(ABSTRACT_TRANSITIONS.with(Cell::get), 0);

	let found = checker(build()).threads(2).find(|s| s.concrete().value == 2).unwrap();
	assert!(found.is_some());
	assert_eq!(projections.load(Ordering::Relaxed), 0);
	assert_eq!(ABSTRACT_TRANSITIONS.with(Cell::get), 0);
}

#[test]
fn concrete_transition_failure_runs_before_projecting_next() {
	use std::sync::Arc;
	use std::sync::atomic::{AtomicUsize, Ordering};

	let projected_next = Arc::new(AtomicUsize::new(0));
	let build = || {
		let projected_next = Arc::clone(&projected_next);
		projected_next.store(0, Ordering::Relaxed);
		refinement(
			RuleConcrete { value: 0, kind: 1 },
			Abstract(0),
			move |concrete: &RuleConcrete| {
				if concrete.value == 1 {
					projected_next.fetch_add(1, Ordering::Relaxed);
				}
				Abstract(concrete.value)
			},
		)
	};

	for (name, result) in [
		("check", checker(build()).check()),
		("audit", checker(build()).audit().check()),
		("parallel", checker(build()).threads(2).check()),
	] {
		let Error::Violation(violation) = result.unwrap_err() else {
			panic!("{name}: expected violation");
		};
		assert_eq!(
			(violation.rule.as_ref(), violation.kind),
			("ConcreteTransition", klaw::ViolationKind::Transition),
			"{name}"
		);
		assert_eq!(projected_next.load(Ordering::Relaxed), 0, "{name}");
	}

	let error = walk(build()).step(()).unwrap_err();
	let violation = error.violation().expect("walk violation");
	assert_eq!(
		(violation.rule.as_ref(), violation.kind),
		("ConcreteTransition", klaw::ViolationKind::Transition)
	);
	assert_eq!(projected_next.load(Ordering::Relaxed), 0);
}

#[test]
fn refinement_clone_from_reuses_concrete_storage() {
	fn project_heap(heap: &Heap) -> Abstract {
		Abstract(heap.0[0])
	}
	let src = refinement(Heap(vec![1; 64]), Abstract(1), project_heap);
	let mut dst = refinement(Heap(vec![0; 64]), Abstract(0), project_heap);
	FRESH.with(|fresh| fresh.set(0));
	dst.clone_from(&src);
	assert_eq!(dst.concrete().0, src.concrete().0);
	assert_eq!(FRESH.with(Cell::get), 0);
}

#[test]
fn abstract_mismatch_is_reported_under_audit_reductions_coverage_properties_liveness_and_parallel() {
	#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
	struct MismatchConcrete {
		step: u8,
		tag: bool,
	}

	impl Machine for MismatchConcrete {
		type Event = bool;

		fn events(&self, out: &mut Vec<bool>) {
			if self.step == 0 {
				out.extend([false, true]);
			}
		}

		fn step(&self, flip: &bool, cx: Step<'_, Self>) -> klaw::Transition {
			if self.step != 0 {
				return cx.refuse();
			}
			cx.update(|next| {
				next.step = 1;
				next.tag = *flip;
			})
		}

		fn quiet(&self) -> Result<(), &'static str> {
			if self.step == 1 { Ok(()) } else { Err("Deadlock") }
		}
	}

	impl Fair for MismatchConcrete {
		type Class = ();

		fn fairness(&self, _: &bool, _: &Self, out: &mut Vec<Fairness>) {
			out.push(Fairness::Weak(()));
		}
	}

	type Refined = klaw::Refinement<MismatchConcrete, Abstract, fn(&MismatchConcrete) -> Abstract>;

	fn mismatch_project(c: &MismatchConcrete) -> Abstract {
		// Concrete jumps from 0 to 2, which Abstract cannot take in one step.
		Abstract(if c.step == 0 { 0 } else { 2 })
	}

	let build = || -> Refined {
		refinement(
			MismatchConcrete { step: 0, tag: false },
			Abstract(0),
			mismatch_project as fn(&MismatchConcrete) -> Abstract,
		)
	};

	let assert_mismatch =
		|name: &str, result: Result<klaw::Report<klaw::Trace<Refined>>, Error<klaw::Trace<Refined>>>| {
			let Error::Violation(violation) = result.unwrap_err() else {
				panic!("{name}: expected violation");
			};
			assert_eq!(
				(violation.rule.as_ref(), violation.kind, violation.trace().events.len()),
				("RefinementStep", klaw::ViolationKind::Transition, 1),
				"{name}"
			);
		};

	// Key collapses `tag` (sound) and even merges the bad step's target with the source key.
	let collapse_tag = |s: &Refined| s.concrete().step;
	let collapse_all = |_: &Refined| 0u8;

	assert_mismatch("serial", checker(build()).check());
	assert_mismatch("audit", checker(build()).audit().check());
	assert_mismatch("parallel", checker(build()).parallel().check());
	assert_mismatch("threads(2)+audit", checker(build()).threads(2).audit().check());
	assert_mismatch(
		"quotient+audit",
		checker(build()).quotient(collapse_tag).audit().check(),
	);
	assert_mismatch(
		"quotient+assume_sound",
		checker(build()).quotient(collapse_all).assume_sound().check(),
	);
	assert_mismatch(
		"quotient+audit_merges",
		checker(build()).quotient(collapse_tag).audit_merges().check(),
	);
	assert_mismatch(
		"quotient+parallel",
		checker(build()).quotient(collapse_tag).audit().parallel().check(),
	);
	assert_mismatch(
		"canonical+audit",
		checker(build()).canonical(collapse_tag).audit().check(),
	);
	assert_mismatch(
		"canonical+assume_sound",
		checker(build()).canonical(collapse_all).assume_sound().check(),
	);
	assert_mismatch(
		"canonical+parallel",
		checker(build()).canonical(collapse_tag).audit().parallel().check(),
	);
	assert_mismatch(
		"cover+serial",
		checker(build()).cover("init", |s| s.concrete().step == 0).check(),
	);
	assert_mismatch(
		"cover+parallel",
		checker(build())
			.cover("init", |s| s.concrete().step == 0)
			.parallel()
			.check(),
	);
	assert_mismatch(
		"properties+serial",
		checker(build())
			.property(Property::<_, klaw::Graph>::recoverable("done", |s: &Refined| {
				s.concrete().step == 1
			}))
			.properties(),
	);
	assert_mismatch(
		"properties+parallel",
		checker(build())
			.property(Property::<_, klaw::Graph>::recoverable("done", |s: &Refined| {
				s.concrete().step == 1
			}))
			.parallel()
			.properties(),
	);
	assert_mismatch(
		"live+serial",
		checker(build())
			.property(Property::eventually("done", |s: &Refined| s.concrete().step == 1))
			.live(),
	);
	assert_mismatch(
		"live+parallel",
		checker(build())
			.property(Property::eventually("done", |s: &Refined| s.concrete().step == 1))
			.parallel()
			.live(),
	);

	let walk_err = walk(build()).step(false).unwrap_err();
	let walk_violation = walk_err.violation().expect("walk violation");
	assert_eq!(
		(walk_violation.rule.as_ref(), walk_violation.kind),
		("RefinementStep", klaw::ViolationKind::Transition)
	);
}

/// Wide graph reaching >= 256 states at depth 1 and > 4096 distinct states so `.threads(2)`
/// actually splits levels across multiple workers in integration tests.
#[test]
fn multi_worker_parallel_matches_serial_on_passing_and_failing_refinements() {
	#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
	struct Wide {
		depth: u8,
		branch: u16,
		bad: bool,
	}

	impl Machine for Wide {
		type Event = u16;

		fn events(&self, out: &mut Vec<u16>) {
			match self.depth {
				0 => out.extend(0..260),
				1 => out.extend(0..16),
				_ => {}
			}
		}

		fn step(&self, event: &u16, cx: Step<'_, Self>) -> klaw::Transition {
			match self.depth {
				0 => cx.update(|next| {
					next.depth = 1;
					next.branch = *event;
				}),
				1 => cx.update(|next| {
					next.depth = 2;
					next.branch = self.branch * 16 + *event;
				}),
				_ => cx.refuse(),
			}
		}

		fn quiet(&self) -> Result<(), &'static str> {
			if self.depth == 2 { Ok(()) } else { Err("Deadlock") }
		}
	}

	fn wide_project(w: &Wide) -> Abstract {
		if w.bad && w.depth == 2 && w.branch == 259 * 16 + 15 {
			// Invalid leap from 1 to 3 at depth 2.
			Abstract(3)
		} else {
			Abstract(w.depth)
		}
	}

	let ok_init = || {
		refinement(
			Wide {
				depth: 0,
				branch: 0,
				bad: false,
			},
			Abstract(0),
			wide_project,
		)
	};
	let serial_ok = checker(ok_init())
		.cover("leaf", |s| s.concrete().depth == 2)
		.check()
		.unwrap();
	let parallel_ok = checker(ok_init())
		.threads(2)
		.cover("leaf", |s| s.concrete().depth == 2)
		.check()
		.unwrap();
	assert_eq!(serial_ok.stats.distinct, 1 + 260 + 260 * 16);
	assert!(serial_ok.stats.distinct > 4096);
	assert_eq!(
		(
			serial_ok.stats.distinct,
			serial_ok.stats.generated,
			serial_ok.stats.quiet
		),
		(
			parallel_ok.stats.distinct,
			parallel_ok.stats.generated,
			parallel_ok.stats.quiet
		)
	);
	assert_eq!(
		serial_ok.witness("leaf").unwrap().events.len(),
		parallel_ok.witness("leaf").unwrap().events.len()
	);

	let bad_init = || {
		refinement(
			Wide {
				depth: 0,
				branch: 0,
				bad: true,
			},
			Abstract(0),
			wide_project,
		)
	};
	let Error::Violation(serial_err) = checker(bad_init()).check().unwrap_err() else {
		panic!("expected serial violation");
	};
	let Error::Violation(parallel_err) = checker(bad_init()).threads(2).check().unwrap_err() else {
		panic!("expected parallel violation");
	};
	assert_eq!(
		(
			serial_err.rule.as_ref(),
			serial_err.kind,
			serial_err.trace().events.len()
		),
		("RefinementStep", klaw::ViolationKind::Transition, 2)
	);
	assert_eq!(
		(
			parallel_err.rule.as_ref(),
			parallel_err.kind,
			parallel_err.trace().events.len()
		),
		("RefinementStep", klaw::ViolationKind::Transition, 2)
	);
}

#[test]
fn panics_in_projection_and_abstract_transition_are_blamed_on_transition_and_skipped_by_find() {
	let build = || {
		refinement(
			RuleConcrete { value: 0, kind: 0 },
			Abstract(0),
			|concrete: &RuleConcrete| {
				assert!(concrete.value == 0, "project boom");
				Abstract(concrete.value)
			},
		)
	};
	let told = |run: &dyn Fn()| {
		let error = std::panic::catch_unwind(std::panic::AssertUnwindSafe(run)).expect_err("did not panic");
		*error.downcast::<String>().expect("a message")
	};
	let runs: [(&str, &dyn Fn()); 4] = [
		("check", &|| drop(checker(build()).check())),
		("audit", &|| drop(checker(build()).audit().check())),
		("parallel", &|| drop(checker(build()).threads(2).check())),
		("walk", &|| drop(walk(build()).step(()))),
	];
	for (name, run) in runs {
		assert_eq!(
			told(run),
			"klaw: `transition` panicked on () after events []: project boom",
			"{name}"
		);
	}
	assert!(checker(build()).find(|s| s.concrete().value == 1).unwrap().is_some());
}

#[test]
fn trace_replay_does_not_invoke_projection() {
	use std::sync::Arc;
	use std::sync::atomic::{AtomicUsize, Ordering};

	let projections = Arc::new(AtomicUsize::new(0));
	let count = Arc::clone(&projections);
	let machine = refinement(
		Concrete {
			value: 0,
			phase: false,
			bad_step: true,
			allow_leap: false,
		},
		Abstract(0),
		move |concrete: &Concrete| {
			count.fetch_add(1, Ordering::Relaxed);
			Abstract(concrete.value)
		},
	);
	let Error::Violation(violation) = checker(machine).check().unwrap_err() else {
		panic!("expected violation");
	};
	assert_eq!(
		(violation.rule.as_ref(), violation.kind),
		("RefinementStep", klaw::ViolationKind::Transition)
	);
	projections.store(0, Ordering::Relaxed);
	let final_state = violation.trace().replay().finish();
	assert_eq!(final_state.concrete().value, 2);
	assert_eq!(projections.load(Ordering::Relaxed), 0);
}

#[test]
fn public_builder_refinement_traits_compose_in_both_orders() {
	type MapFn<C, A> = fn(&C, &<C as Machine>::Event, &C) -> Option<<A as Machine>::Event>;

	fn add_map<C, A, P, E>(
		machine: klaw::Refinement<C, A, P, E>,
		map: MapFn<C, A>,
	) -> klaw::Refinement<C, A, P, klaw::Mapped<E, MapFn<C, A>>>
	where
		C: Machine,
		A: Machine,
		P: Clone + Fn(&C) -> A,
		E: klaw::EventMapping<C, A> + klaw::builder::CanMapEvent,
	{
		machine.map_event(map)
	}

	fn add_early<C, A, P, E>(machine: klaw::Refinement<C, A, P, E>) -> klaw::Refinement<C, A, P, klaw::EarlyQuiet<E>>
	where
		C: Machine,
		A: Machine,
		P: Clone + Fn(&C) -> A,
		E: klaw::EventMapping<C, A> + klaw::builder::CanAllowEarlyQuiet,
	{
		machine.allow_early_quiet()
	}

	fn map_inc(_: &Concrete, event: &ConcreteEvent, _: &Concrete) -> Option<AbstractEvent> {
		matches!(event, ConcreteEvent::Inc).then_some(AbstractEvent::Inc)
	}

	let a = add_early(add_map(make(false), map_inc));
	let b = add_map(add_early(make(false)), map_inc);
	assert_eq!(checker(a).check().unwrap().stats.distinct, 6);
	assert_eq!(checker(b).check().unwrap().stats.distinct, 6);
}
