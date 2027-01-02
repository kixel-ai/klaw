//! Verdicts checked against TLC, which shares no code or assumption with klaw or its in-crate oracles.
//!
//! Each case is a small random graph, given to klaw as a [`Machine`] and to TLC as a TLA+ module.
//! Both must agree on every rule and temporal property, on the distinct states of a pass, and on the
//! length of a shortest trace to a broken rule, and each klaw counterexample must hold on the graph.
//! `just tlc-oracle` runs the comparison; the other tests use the same TLC verdicts from a snapshot.
//!
//! Three more kinds of case follow: every rule and property of a graph in one search, graphs whose
//! states pair a key with an inner state for klaw to match by key, and refinements.
//!
//! TLA+ tells steps apart only by their states, so parallel edges are one step to TLC. klaw may ask
//! a cycle to take each of them, which leaves every verdict the same: a cycle through one can go
//! around again through another.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::{env, fs, thread};

use klaw::{Checker, Error, Machine, Property, Report, Trace, checker, refinement};

#[path = "common/tlc.rs"]
mod tlc;
use tlc::{
	ACTION, At, CASES, CLASSES, DEADLOCK, Edge, Graph, INVARIANT, Lift, PROPERTIES, REFINEMENT, Simulation, Turn,
	controls, has,
};

/// The nodes in `mask`, as a TLA+ set.
fn set(mask: u8) -> String {
	let nodes: Vec<_> = (0..8)
		.filter(|&node| has(mask, node))
		.map(|node| node.to_string())
		.collect();
	format!("{{{}}}", nodes.join(", "))
}

impl Graph {
	/// The TLA+ module `Case`, with the rules and properties under the names klaw reports.
	fn module(&self) -> String {
		let action = |within: &dyn Fn(&Edge) -> bool| {
			let edges = self.edges.iter().filter(|edge| within(edge));
			let steps: String = edges
				.map(|edge| format!(" \\/ (s = {} /\\ s' = {})", edge.from, edge.to))
				.collect();
			format!("FALSE{steps}")
		};
		let nodes = |mask| format!("s \\in {}", set(mask));
		let never = |steps: &[(u8, u8)]| {
			let steps: Vec<_> = steps.iter().map(|(from, to)| format!("<<{from}, {to}>>")).collect();
			format!("[][<<s, s'>> \\notin {{{}}}]_s", steps.join(", "))
		};
		let mut out = String::from("---- MODULE Case ----\nVARIABLE s\n");
		let mut next = String::from("Free");
		let mut fair = String::new();
		for (class, strong) in self.strong.into_iter().enumerate() {
			out += &format!("Class{class} == {}\n", action(&|edge| self.covers(class, edge)));
			next += &format!(" \\/ Class{class}");
			fair += &format!(" /\\ {}F_s(Class{class})", if strong { 'S' } else { 'W' });
		}
		let (p, q) = (nodes(self.p), nodes(self.q));
		let free = action(&|edge| (0..CLASSES).all(|class| !self.covers(class, edge)));
		out += &format!("Free == {free}\nNext == {next}\n");
		out += &format!("Safe == s = 0 /\\ [][Next]_s\nLive == Safe{fair}\n");
		out += &format!(
			"{INVARIANT} == ~({})\n{ACTION} == {}\n",
			nodes(self.broken),
			never(&self.banned)
		);
		out += &format!("Eventually == <>({p})\nSettles == <>[]({p})\nLeadsTo == ({p}) ~> ({q})\n");
		out += &format!("StepsSettle == <>{}\n====\n", never(&self.busy));
		out
	}
}

impl Lift {
	/// The TLA+ module `Case`, which keeps the key and the inner state in variables of their own.
	fn module(&self) -> String {
		let action = |within: &dyn Fn(&Turn) -> bool| {
			let turns = self.turns.iter().filter(|turn| within(turn));
			// Spelled out, as `%` is in a standard module, which every TLC unpacks to the same file.
			let steps: String = turns
				.flat_map(|turn| (0..self.copies).map(move |inner| (turn, inner)))
				.map(|(turn, inner)| {
					let (Turn { from, to, .. }, next) = (turn, (inner + turn.shift) % self.copies);
					format!(" \\/ (s = {from} /\\ p = {inner} /\\ s' = {to} /\\ p' = {next})")
				})
				.collect();
			format!("FALSE{steps}")
		};
		let never = |within: &dyn Fn(&Turn) -> bool| format!("[][~({})]_<<s, p>>", action(within));
		let mut out = String::from("---- MODULE Case ----\nVARIABLES s, p\n");
		let mut fair = String::new();
		for (class, strong) in self.flat.strong.into_iter().enumerate() {
			out += &format!("Class{class} == {}\n", action(&|turn| has(turn.classes, class as u8)));
			fair += &format!(" /\\ {}F_<<s, p>>(Class{class})", if strong { 'S' } else { 'W' });
		}
		let (p, q) = (set(self.p), set(self.q));
		out += &format!("Next == {}\n", action(&|_| true));
		out += &format!("Safe == s = 0 /\\ p = 0 /\\ [][Next]_<<s, p>>\nLive == Safe{fair}\n");
		out += &format!("{INVARIANT} == s \\notin {}\n", set(self.broken));
		out += &format!("{ACTION} == {}\n", never(&|turn| turn.banned));
		out += &format!("Eventually == <>(s \\in {p})\nSettles == <>[](s \\in {p})\n");
		out += &format!("LeadsTo == (s \\in {p}) ~> (s \\in {q})\n");
		out += &format!("StepsSettle == <>{}\n====\n", never(&|turn| turn.busy));
		out
	}
}

impl Simulation {
	/// The TLA+ module `Case`. The specification is `[][Abstract]_a` of the node `a` that `s`
	/// stands for, and klaw's rules about stopping are invariants of it.
	fn module(&self) -> String {
		let steps = |graph: &Graph, at: &str| -> String {
			let steps = graph.edges.iter();
			steps
				.map(|edge| format!(" \\/ ({at} = {} /\\ {at}' = {})", edge.from, edge.to))
				.collect()
		};
		let map: Vec<_> = (0..)
			.zip(&self.map)
			.map(|(node, to)| format!("s = {node} -> {to}"))
			.collect();
		let specification = &self.specification;
		let enabled = specification.edges.iter().fold(0, |set, edge| set | 1 << edge.from);
		let banned: Vec<_> = (specification.banned.iter())
			.map(|(from, to)| format!("<<{from}, {to}>>"))
			.collect();
		let stuck = if specification.deadlock { "FALSE" } else { "TRUE" };
		format!(
			"---- MODULE Case ----\nVARIABLE s\na == CASE {}\n\
			 Next == FALSE{}\nAbstract == FALSE{}\nSafe == s = 0 /\\ [][Next]_s\n\
			 RefinementInit == s = 0 => a = {}\nRefinementStep == [][Abstract]_a\n\
			 RefinementQuiet == ENABLED Next \\/ a \\notin {enabled}\n\
			 {DEADLOCK} == ENABLED Next \\/ a \\in {enabled} \\/ {stuck}\n\
			 {INVARIANT} == a \\notin {}\n{ACTION} == [][<<a, a'>> \\notin {{{}}}]_a\n====\n",
			map.join(" [] "),
			steps(&self.concrete, "s"),
			steps(specification, "a"),
			self.start,
			set(specification.broken),
			banned.join(", "),
			enabled = set(enabled),
		)
	}

	const CONFIG: &str = "SPECIFICATION Safe\nCHECK_DEADLOCK FALSE\n\
		INVARIANT RefinementInit\nINVARIANT RefinementQuiet\nINVARIANT Invariant\nINVARIANT Deadlock\n\
		PROPERTY RefinementStep\nPROPERTY Action\n";
}

/// A checker's answer.
#[must_use]
#[derive(Clone, Debug, PartialEq, Eq)]
enum Verdict {
	Pass {
		distinct: usize,
	},
	/// A rule broken, and after how many steps, or a property by a lasso.
	Broken {
		rule: String,
		steps: Option<usize>,
	},
}

type Outcome<M> = Result<Report<Trace<M>>, Error<Trace<M>>>;

/// Run klaw, whose every counterexample must hold on the graph.
fn klaw<'g>(graph: &'g Graph, result: Outcome<At<'g>>) -> Verdict {
	answer(result, |violation| graph.validate(violation))
}

/// Read klaw's verdict, which `validate` checks any counterexample of.
fn answer<M: Machine>(result: Outcome<M>, validate: impl Fn(&klaw::Violation<Trace<M>>)) -> Verdict {
	match result {
		Ok(report) => Verdict::Pass {
			distinct: report.stats.distinct,
		},
		Err(Error::Violation(violation)) => {
			validate(&violation);
			Verdict::Broken {
				steps: (!violation.is_lasso()).then(|| violation.trace().events.len()),
				rule: violation.rule.into_owned(),
			}
		}
		Err(error) => panic!("no verdict: {error}"),
	}
}

/// The verdict every mode gives. `validate` checked each one's own rule, so which of several broken
/// equally soon a mode reports may differ.
fn agreed(verdicts: Vec<Verdict>) -> Verdict {
	assert!(
		verdicts.iter().all(|verdict| match (&verdicts[0], verdict) {
			(Verdict::Broken { steps: Some(a), .. }, Verdict::Broken { steps: Some(b), .. }) => a == b,
			_ => *verdict == verdicts[0],
		}),
		"modes disagree: {verdicts:?}"
	);
	verdicts.into_iter().next().unwrap()
}

/// The trace length of a broken rule.
fn steps(verdict: &Verdict) -> Option<usize> {
	match verdict {
		Verdict::Broken { steps, .. } => *steps,
		Verdict::Pass { .. } => None,
	}
}

fn plain(graph: &Graph) -> Checker<'_, At<'_>> {
	checker(At {
		node: 0,
		graph,
		parity: None,
	})
}

fn expanded(graph: &Graph) -> Checker<'_, At<'_>> {
	checker(At {
		node: 0,
		graph,
		parity: Some(false),
	})
}

/// A strict conditional property must agree with its permissive version exactly when
/// there is a reachable trigger. TLC accepts implications with unreachable triggers.
fn strict<'g>(graph: &'g Graph, result: Outcome<At<'g>>, allowed: &Verdict) {
	let reachable = graph.closure(1);
	if reachable & graph.p == 0 {
		let distinct = reachable.count_ones() as usize;
		let vacuous = result.unwrap_err().into_vacuous().expect("unreachable trigger");
		assert_eq!(vacuous.properties, ["LeadsTo"]);
		assert_eq!(vacuous.stats.distinct, distinct);
		assert_eq!(*allowed, Verdict::Pass { distinct });
	} else {
		assert_eq!(&klaw(graph, result), allowed);
	}
}

/// klaw's verdict on the safety rules, or on `property` alone, the same in every mode that checks it.
fn check(graph: &Graph, property: Option<&'static str>) -> Verdict {
	let verdicts = if let Some(name) = property {
		// Leave the safety rules out as TLC's configuration does.
		let graph = &graph.lawful();
		let prop = tlc::property(name).allow_vacuous();
		let start = || plain(graph).property(&prop);
		let quotient = || expanded(graph).quotient(|s| s.node);
		let reduced = || quotient().assume_sound().property(&prop);
		let audited = || quotient().audit_merges().property(&prop);
		let answers: Vec<_> = [
			start().live(),
			start().parallel().live(),
			reduced().live(),
			reduced().parallel().live(),
			audited().live(),
			audited().threads(2).live(),
		]
		.into_iter()
		.map(|result| klaw(graph, result))
		.collect();
		if name == "LeadsTo" {
			let prop = tlc::property(name);
			strict(graph, plain(graph).property(&prop).live(), &answers[0]);
			strict(
				graph,
				quotient().audit_merges().threads(2).property(prop).live(),
				&answers[0],
			);
		}
		answers
	} else {
		let start = || plain(graph);
		let reduced = || expanded(graph).quotient(|s| s.node).audit_merges();
		vec![
			klaw(graph, start().check()),
			klaw(graph, start().parallel().check()),
			klaw(graph, reduced().check()),
			klaw(graph, reduced().threads(2).check()),
		]
	};
	let verdict = agreed(verdicts);
	if property.is_none() {
		assert_eq!(steps(&verdict), graph.shortest(), "not a shortest trace: {graph:?}");
	}
	verdict
}

/// klaw's verdict on the rules and every property in one search: a rule first, then the first
/// of `properties` that breaks alone.
fn together(graph: &Graph, rules: &Verdict, properties: &[(&'static str, Verdict)]) -> Verdict {
	let all = || properties.iter().map(|(name, _)| tlc::property(name).allow_vacuous());
	let quotient = || expanded(graph).quotient(|s| s.node).audit_merges();
	let verdict = agreed(
		[
			plain(graph).with_properties(all()).live(),
			plain(graph).threads(2).with_properties(all()).live(),
			quotient().with_properties(all()).live(),
			quotient().threads(2).with_properties(all()).live(),
		]
		.map(|result| klaw(graph, result))
		.into(),
	);
	let mut broken = properties
		.iter()
		.filter(|(_, alone)| matches!(alone, Verdict::Broken { .. }));
	let first = broken.next();
	match rules {
		// The search for a property asks no more of a broken rule than that its trace is shortest.
		Verdict::Broken { .. } => assert_eq!(steps(&verdict), steps(rules)),
		pass => assert_eq!(&verdict, first.map_or(pass, |(_, alone)| alone)),
	}
	verdict
}

/// klaw's verdict on a [`Lift`]'s rules, or on `property` alone, by state and by key.
fn lifted(lift: &Lift, property: Option<&'static str>) -> Verdict {
	let rules = &lift.flat;
	let lawful = Lift {
		flat: rules.lawful(),
		..lift.clone()
	};
	let lift = if property.is_some() { &lawful } else { lift };
	let graph = &lift.flat;
	let whole = || plain(graph);
	let by_key = || whole().quotient(|at| at.node / lift.copies);
	let reached = graph.closure(1);
	let keys = (0..lift.keys)
		.filter(|key| (0..lift.copies).any(|inner| has(reached, key * lift.copies + inner)))
		.count();
	// TLC has no keys to count, so check those here and answer with what it does count.
	let keyed = |result| match answer(result, |violation| lift.validate(violation)) {
		Verdict::Pass { distinct } => {
			assert_eq!(distinct, keys, "{lift:?}");
			Verdict::Pass {
				distinct: reached.count_ones() as usize,
			}
		}
		broken => broken,
	};
	let verdict = agreed(if let Some(name) = property {
		let prop = tlc::property(name).allow_vacuous();
		vec![
			klaw(graph, whole().property(&prop).live()),
			klaw(graph, whole().threads(2).property(&prop).live()),
			keyed(by_key().assume_sound().property(&prop).live()),
			keyed(by_key().audit().property(&prop).live()),
			keyed(by_key().audit_merges().threads(2).property(&prop).live()),
		]
	} else {
		vec![
			klaw(graph, whole().check()),
			keyed(by_key().audit().check()),
			keyed(by_key().audit_merges().threads(2).check()),
		]
	});
	if property.is_none() {
		assert_eq!(steps(&verdict), graph.shortest(), "not a shortest trace: {lift:?}");
	}
	verdict
}

/// klaw's verdict on a [`Simulation`], and whether only one rule can break anywhere.
fn refined(simulation: &Simulation) -> (Verdict, bool) {
	let at = |graph, node| At {
		node,
		graph,
		parity: None,
	};
	let refined = || {
		let specification = &simulation.specification;
		let concrete = at(&simulation.concrete, 0);
		checker(refinement(
			concrete,
			at(specification, simulation.start),
			move |concrete: &At<'_>| at(specification, simulation.project(concrete.node)),
		))
	};
	let verdict = agreed(
		[
			refined().check(),
			refined().audit().check(),
			refined().threads(2).check(),
		]
		.map(|result| {
			answer(result, |violation| {
				let trace = violation.trace();
				simulation.confirm(&violation.rule, &trace.events);
				let last = *simulation.concrete.walk(0, &trace.events).last().unwrap();
				assert_eq!(violation.replay().finish().concrete().node, last);
			})
		})
		.into(),
	);
	let (shortest, rules) = simulation.broken();
	assert_eq!(steps(&verdict), shortest, "not a shortest trace: {simulation:?}");
	(verdict, rules.len() < 2)
}

/// The first control has an odd cycle and a self-loop. This fails if the quotient
/// accidentally goes back to merging only equal states.
#[test]
fn quotient_merges_distinct_states_and_preserves_stutters() {
	let graph = &controls()[0].1;
	assert_eq!(expanded(graph).check().unwrap().stats.distinct, 6);
	let reduced = expanded(graph).quotient(|s| s.node).audit_merges().threads(2);
	assert_eq!(reduced.check().unwrap().stats.distinct, 3);
	let mut cursor = klaw::walk(At {
		node: 0,
		graph,
		parity: Some(false),
	});
	let before = cursor.step(0).unwrap().clone();
	assert_eq!(before.parity, Some(true));
	assert_eq!(*cursor.step(3).unwrap(), before);
}

/// For each trigger, enumerate all its descendants. A canonical run must find a
/// shortest path to a trigger with no way to q, including in the presence of cycles.
fn canonical(graph: &Graph) {
	let graph = &graph.lawful();
	let reachable = graph.closure(1);
	let triggers = reachable & graph.p;
	let bad = (0..graph.nodes)
		.filter(|&n| has(triggers, n) && graph.closure(1 << n) & graph.q == 0)
		.fold(0, |set, n| set | (1 << n));
	let mut reached = 1;
	let shortest = (0..graph.nodes as usize).find(|_| {
		let before = reached;
		for edge in &graph.edges {
			if has(before, edge.from) {
				reached |= 1 << edge.to;
			}
		}
		before & bad != 0
	});
	let count = reachable.count_ones() as usize;
	for allow in [false, true] {
		let prop = Property::can_reach("Reach", |s: &At<'_>| has(s.graph.p, s.node), |s| has(s.graph.q, s.node));
		let prop = if allow { prop.allow_vacuous() } else { prop };
		let reduced = || expanded(graph).canonical(|s| s.node).property(&prop);
		for result in [
			plain(graph).property(&prop).properties(),
			reduced().audit().properties(),
			reduced().audit_merges().threads(2).properties(),
		] {
			if !allow && triggers == 0 {
				let vacuous = result.unwrap_err().into_vacuous().expect("unreachable trigger");
				assert_eq!(vacuous.properties, ["Reach"]);
				assert_eq!(vacuous.stats.distinct, count);
			} else if let Some(depth) = shortest {
				let broken = result.unwrap_err().into_violation().expect("unrecoverable trigger");
				assert_eq!(broken.rule, "Reach");
				assert!(!broken.is_lasso());
				let events = &broken.trace().events;
				assert_eq!(events.len(), depth);
				let last = *graph.walk(0, events).last().unwrap();
				assert!(has(bad, last));
				assert_eq!(broken.replay().finish().node, last);
			} else {
				assert_eq!(result.unwrap().stats.distinct, count);
			}
		}
	}
}

/// Ask TLC for the rules, the temporal `properties`, or both at once.
fn config(rules: Option<&Graph>, properties: &[&str]) -> String {
	let spec = if properties.is_empty() { "Safe" } else { "Live" };
	let mut out = format!("SPECIFICATION {spec}\n");
	if rules.is_some() {
		out += &format!("INVARIANT {INVARIANT}\nPROPERTY {ACTION}\n");
	}
	for name in properties {
		out += &format!("PROPERTY {name}\n");
	}
	let deadlock = rules.is_some_and(|graph| graph.deadlock);
	out + &format!("CHECK_DEADLOCK {}\n", if deadlock { "TRUE" } else { "FALSE" })
}

const JVM_FLAGS: [&str; 3] = ["-XX:TieredStopAtLevel=1", "-XX:ParallelGCThreads=1", "-Xmx256m"];

// TLC 1.7.4 retains a thread and its class loader per temporal counterexample.
// A 256 MiB JVM ran out of heap at 78. Leave twofold headroom even if every case fails.
const MAX_BATCH: usize = 78 / 2;

/// Compile once when the jar and a JDK are available. Keep the CLI for JRE-only or wrapper-only installs.
fn compile_batch(dir: &Path, jar: &Path) -> bool {
	let result = Command::new("javac")
		.arg("-cp")
		.arg(jar)
		.arg("-d")
		.arg(dir)
		.arg("tests/common/TlcBatch.java")
		.status();
	match result {
		Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
		result => {
			assert!(result.unwrap().success(), "failed to compile the TLC batch driver");
			true
		}
	}
}

fn run_cli(dir: &Path, jar: Option<&Path>) {
	let mut command = match jar {
		Some(jar) => {
			let mut java = Command::new("java");
			java.arg("-cp").arg(jar).arg("tlc2.TLC");
			java
		}
		None => Command::new("tlc"),
	};
	let log = fs::File::create(dir.join("log")).unwrap();
	let status = command
		.env("JAVA_TOOL_OPTIONS", JVM_FLAGS.join(" "))
		.args(["-workers", "1", "-metadir", "states", "Case"])
		.current_dir(dir)
		.stdout(log.try_clone().unwrap())
		.stderr(log)
		.status()
		.expect("TLC starts: run `just tlc-oracle`, or set TLC_JAR when running this test directly or without Nix");
	fs::write(dir.join("status"), status.code().unwrap().to_string()).unwrap();
}

/// Run every case in its own directory, leaving its log and exit code there for the same verdict checks.
fn run_tlc(dir: &Path, count: usize) {
	let jar = env::var_os("TLC_JAR").map(|jar| fs::canonicalize(jar).unwrap());
	let jar = jar.as_deref();
	let batch = jar.filter(|jar| compile_batch(dir, jar));
	let cores = thread::available_parallelism().unwrap().get();
	let workers = env::var("QUEST_WORKERS").map_or(cores, |n| n.parse::<usize>().unwrap().clamp(1, cores));
	let cases: Vec<_> = (0..count).map(|i| i.to_string()).collect();
	thread::scope(|scope| {
		for cases in cases.chunks(count.div_ceil(workers)) {
			scope.spawn(move || {
				let Some(jar) = batch else {
					for case in cases {
						run_cli(&dir.join(case), jar);
					}
					return;
				};
				for group in cases.chunks(MAX_BATCH) {
					let status = Command::new("java")
						.current_dir(dir)
						.args(JVM_FLAGS)
						.args(["-XX:+ExitOnOutOfMemoryError", "-cp", ".", "TlcBatch"])
						.arg(jar)
						.args(group)
						.status()
						.unwrap();
					if !status.success() {
						let last = group.iter().rev().find_map(|case| {
							let log = fs::read_to_string(dir.join(case).join("log")).ok()?;
							Some((case, log))
						});
						match last {
							Some((case, log)) => {
								panic!("TLC batch {group:?} failed ({status}); last log ({case}):\n{log}")
							}
							None => panic!("TLC batch {group:?} failed ({status}) with no case logs written"),
						}
					}
				}
			});
		}
	});
}

/// What TLC said of the case in `dir`. It does not name a temporal property it finds broken, so that
/// is the first of them that TLC broke on its own, in registration order.
fn verdict(dir: &Path, temporal: Option<&str>) -> Verdict {
	let text = fs::read_to_string(dir.join("log")).unwrap();
	let status = fs::read_to_string(dir.join("status"))
		.unwrap_or_else(|error| panic!("missing TLC status in {}: {error}\n{text}", dir.display()));
	let fail = |why: &str| -> ! { panic!("{why} in {}: {status}\n{text}", dir.display()) };
	let named = |kind: &str| {
		let broken = text
			.lines()
			.find_map(|line| line.strip_prefix(kind)?.split_once(" is violated"));
		broken.map(|(rule, _)| rule)
	};
	let (invariant, action) = (named("Error: Invariant "), named("Error: Action property "));

	let broken = |rule: &str| Verdict::Broken {
		rule: rule.into(),
		// TLC numbers the states of a trace from 1, but not an initial state that breaks an invariant.
		steps: Some(
			text.lines()
				.filter(|line| line.starts_with("State "))
				.count()
				.saturating_sub(1),
		),
	};
	// TLC's exit status for a pass, a deadlock, and a broken rule and property.
	match status.parse::<i32>() {
		Ok(0) if text.contains("Model checking completed. No error has been found.") => {
			let found = text
				.lines()
				.find_map(|line| line.split_once(" distinct states found, 0 states left on queue."));
			let distinct = found.and_then(|(line, _)| line.rsplit(' ').next()?.parse().ok());
			Verdict::Pass {
				distinct: distinct.unwrap_or_else(|| fail("TLC counted no states")),
			}
		}
		Ok(11) if text.contains("Error: Deadlock reached.") => broken(DEADLOCK),
		Ok(12) if let Some(rule) = invariant => broken(rule),
		Ok(12 | 13) if let Some(rule) = action => broken(rule),
		Ok(13) if text.contains("Error: Temporal properties were violated.") => match temporal {
			Some(name) => Verdict::Broken {
				rule: name.into(),
				steps: None,
			},
			None => fail("no temporal property should break"),
		},
		_ => fail("TLC gave no verdict"),
	}
}

/// One question for both checkers, generated without running klaw.
struct Case {
	name: String,
	module: String,
	config: String,
	model: Model,
}

enum Model {
	Graph(Graph, Option<&'static str>, Option<bool>),
	Everything(Graph, usize),
	Lift(Lift, Option<&'static str>),
	Refinement(Simulation),
}

struct Answer {
	/// Whether at most one safety rule can break, so both checkers name it, at the same depth.
	alone: bool,
	klaw: Verdict,
}

impl Answer {
	/// Whether TLC's answer bears out klaw's.
	fn agrees(&self, tlc: &Verdict) -> bool {
		match (&self.klaw, tlc) {
			// Where several rules are broken, which is reported depends on the search order. TLC stops
			// at the first it meets, which may be a step past the shortest, but klaw at a shortest.
			(Verdict::Broken { steps: Some(klaw), .. }, Verdict::Broken { steps: Some(tlc), .. }) if !self.alone => {
				klaw <= tlc
			}
			(klaw, tlc) => klaw == tlc,
		}
	}
}

/// How often each rule or property, or what was asked where none broke, had each outcome.
type Tally = BTreeMap<(&'static str, &'static str), usize>;

fn count(tally: &mut Tally, asked: &'static str, verdict: &Verdict) {
	let outcome = match verdict {
		Verdict::Pass { .. } => (asked, "holds"),
		Verdict::Broken { rule, .. } => {
			let rules = [INVARIANT, ACTION, DEADLOCK]
				.into_iter()
				.chain(PROPERTIES)
				.chain(REFINEMENT);
			(rules.into_iter().find(|name| name == rule).unwrap(), "broken")
		}
	};
	*tally.entry(outcome).or_insert(0) += 1;
}

/// Each of `kinds` came up at least `least` times.
fn represented(what: &str, tally: &Tally, least: usize, kinds: impl IntoIterator<Item = (&'static str, &'static str)>) {
	println!("{what}: {tally:?}");
	for kind in kinds {
		assert!(
			tally.get(&kind).is_some_and(|&n| n >= least),
			"too few {what} of {kind:?}: {tally:?}"
		);
	}
}

/// Every outcome of the rules, and of each property alone.
fn outcomes() -> impl Iterator<Item = (&'static str, &'static str)> {
	let rules = [INVARIANT, ACTION, DEADLOCK].map(|name| (name, "broken"));
	let properties = PROPERTIES
		.into_iter()
		.flat_map(|name| [(name, "holds"), (name, "broken")]);
	rules.into_iter().chain([("rules", "holds")]).chain(properties)
}

/// The questions in snapshot order. Each combined search follows its individual searches.
fn cases() -> Vec<Case> {
	let mut cases = Vec::new();
	let single = |graph: &Graph, property| match property {
		Some(name) => config(None, &[name]),
		None => config(Some(graph), &[]),
	};
	for (name, graph, property, holds) in controls() {
		cases.push(Case {
			name: name.into(),
			module: graph.module(),
			config: single(&graph, property),
			model: Model::Graph(graph, property, Some(holds)),
		});
	}
	for seed in 0..CASES {
		let graph = Graph::random(seed);
		for property in [None].into_iter().chain(PROPERTIES.map(Some)) {
			cases.push(Case {
				name: format!("seed {seed}, {}", property.unwrap_or("rules")),
				module: graph.module(),
				config: single(&graph, property),
				model: Model::Graph(graph.clone(), property, None),
			});
		}
		// Leave the rules out of every other graph, or most would break one before any property.
		let graph = if seed / 4 % 2 == 0 { graph.lawful() } else { graph };
		cases.push(Case {
			name: format!("seed {seed}, everything"),
			module: graph.module(),
			config: config(Some(&graph), &PROPERTIES),
			model: Model::Everything(graph, seed as usize),
		});
	}
	for seed in 0..CASES {
		let lift = Lift::random(seed);
		// Ask TLC the rules of every other four, as seed % 4 says which a lift has, and one property in turn of the rest.
		let property = (seed / 4 % 2 != 0).then(|| PROPERTIES[seed as usize % PROPERTIES.len()]);
		cases.push(Case {
			name: format!("lift {seed}, {}", property.unwrap_or("rules")),
			module: lift.module(),
			config: single(&lift.flat, property),
			model: Model::Lift(lift, property),
		});
	}
	for seed in 0..CASES {
		let simulation = Simulation::random(seed);
		cases.push(Case {
			name: format!("refinement {seed}"),
			module: simulation.module(),
			config: Simulation::CONFIG.into(),
			model: Model::Refinement(simulation),
		});
	}
	cases
}

/// The previous individual verdicts in registration order. Each property goes first at times.
fn ordered(seed: usize, previous: &[Verdict]) -> [(&'static str, Verdict); PROPERTIES.len()] {
	let start = previous.len() - PROPERTIES.len();
	let mut properties = std::array::from_fn(|i| (PROPERTIES[i], previous[start + i].clone()));
	properties.rotate_left(seed % PROPERTIES.len());
	properties
}

/// Run klaw on every model, including the extra modes and properties TLC doesn't check.
fn compare(cases: &[Case], verdicts: &[Verdict]) {
	assert_eq!(cases.len(), verdicts.len());
	let (mut tally, mut at_once, mut lifts, mut refinements) = (Tally::new(), Tally::new(), Tally::new(), Tally::new());
	let (mut mixed, mut within, mut longer) = (0, 0, 0);
	let mut previous = Vec::new();
	let mut mismatches = Vec::new();
	for (case, tlc) in cases.iter().zip(verdicts) {
		let (klaw, alone) = match &case.model {
			Model::Graph(graph, property, control) => {
				let klaw = check(graph, *property);
				if let Some(holds) = control {
					assert_eq!(matches!(klaw, Verdict::Pass { .. }), *holds, "{}: {klaw:?}", case.name);
				} else {
					if property.is_none() {
						canonical(graph);
						mixed += usize::from(graph.mixes());
					}
					count(&mut tally, property.unwrap_or("rules"), &klaw);
				}
				(klaw, graph.rules() < 2)
			}
			Model::Everything(graph, seed) => {
				let properties = ordered(*seed, &previous);
				let rules = if graph.rules() == 0 {
					Verdict::Pass {
						distinct: graph.closure(1).count_ones() as usize,
					}
				} else {
					previous[previous.len() - properties.len() - 1].clone()
				};
				let klaw = together(graph, &rules, &properties);
				count(&mut at_once, "everything", &klaw);
				(klaw, graph.rules() < 2)
			}
			Model::Lift(lift, property) => {
				within += usize::from(lift.turns.iter().any(|turn| turn.from == turn.to && !turn.stutters()));
				let mut selected = None;
				for asked in [None].into_iter().chain(PROPERTIES.map(Some)) {
					let klaw = lifted(lift, asked);
					if asked == *property {
						selected = Some(klaw);
					}
				}
				let klaw = selected.unwrap();
				count(&mut lifts, property.unwrap_or("rules"), &klaw);
				(klaw, lift.flat.rules() < 2)
			}
			Model::Refinement(simulation) => {
				let (klaw, alone) = refined(simulation);
				count(&mut refinements, "refines", &klaw);
				(klaw, alone)
			}
		};
		let answer = Answer { klaw, alone };
		longer += usize::from(steps(tlc) > steps(&answer.klaw));
		if !answer.agrees(tlc) {
			mismatches.push(format!("{}: klaw {:?}, TLC {tlc:?}", case.name, answer.klaw));
		}
		previous.push(answer.klaw);
	}
	assert!(
		mismatches.is_empty(),
		"{} of {} cases differ:\n{}",
		mismatches.len(),
		cases.len(),
		mismatches.join("\n")
	);
	assert!(
		longer > 0,
		"TLC never went past a shortest trace, so nothing told `<=` from `==`"
	);
	println!(
		"klaw and TLC agree on {} cases, TLC's trace longer in {longer}",
		cases.len()
	);
	println!("{mixed} graphs mix weak and strong classes on a step");
	assert!(mixed >= 10, "too few graphs mix weak and strong classes on a step");
	represented("graphs", &tally, 10, outcomes());
	let kinds = [INVARIANT, ACTION, DEADLOCK].into_iter().chain(PROPERTIES);
	let kinds = kinds.map(|name| (name, "broken"));
	represented("graphs at once", &at_once, 5, kinds.chain([("everything", "holds")]));
	println!("{within} lifts step within a key");
	assert!(within >= 50, "too few lifts step within a key");
	represented("lifts", &lifts, 3, outcomes());
	let rules = [INVARIANT, ACTION, DEADLOCK].into_iter().chain(REFINEMENT);
	represented(
		"refinements",
		&refinements,
		5,
		rules.map(|name| (name, "broken")).chain([("refines", "holds")]),
	);
}

struct TempDir(Option<PathBuf>);

impl TempDir {
	fn create(path: PathBuf) -> Self {
		// A prematurely terminated JVM must never leave us reading a previous run's verdicts.
		fs::create_dir(&path).unwrap();
		Self(Some(path))
	}

	fn path(&self) -> &Path {
		self.0.as_deref().unwrap()
	}

	fn remove(mut self) {
		fs::remove_dir_all(self.0.take().unwrap()).unwrap();
	}
}

impl Drop for TempDir {
	fn drop(&mut self) {
		if let Some(path) = self.0.take() {
			let _ = fs::remove_dir_all(path);
		}
	}
}

fn live(cases: &[Case]) -> Vec<Verdict> {
	// Both ignored tests can run in the same libtest process.
	let dir = TempDir::create(env::temp_dir().join(format!(
		"klaw-tlc-oracle-{}-{:?}",
		std::process::id(),
		thread::current().id()
	)));
	for (i, case) in cases.iter().enumerate() {
		let dir = dir.path().join(i.to_string());
		fs::create_dir(&dir).unwrap();
		fs::write(dir.join("Case.tla"), &case.module).unwrap();
		fs::write(dir.join("Case.cfg"), &case.config).unwrap();
	}
	run_tlc(dir.path(), cases.len());
	let mut results = Vec::new();
	for (i, case) in cases.iter().enumerate() {
		let temporal = match &case.model {
			Model::Graph(_, property, _) | Model::Lift(_, property) => *property,
			Model::Everything(_, seed) => ordered(*seed, &results)
				.into_iter()
				.find_map(|(name, result)| matches!(result, Verdict::Broken { steps: None, .. }).then_some(name)),
			Model::Refinement(_) => None,
		};
		results.push(verdict(&dir.path().join(i.to_string()), temporal));
	}
	dir.remove();
	results
}

#[test]
fn temp_dir_cleans_up_on_panic() {
	let path = env::temp_dir().join(format!(
		"klaw-tlc-oracle-drop-{}-{:?}",
		std::process::id(),
		thread::current().id()
	));
	let check = path.clone();
	let result = std::panic::catch_unwind(move || {
		let dir = TempDir::create(check);
		fs::write(dir.path().join("marker"), b"x").unwrap();
		panic!("simulated TLC failure");
	});
	assert!(result.is_err());
	assert!(!path.exists(), "TempDir leaked {}", path.display());
}

const SNAPSHOT: &str = "tests/fixtures/tlc-verdicts.txt";

impl Case {
	fn record(&self, verdict: &Verdict) -> String {
		// FNV-1a over a length-framed byte pair, independent of the host and of klaw's hasher.
		// Detect stale generators here. The fixture gate reruns TLC even for a matching digest.
		let digest = (self.module.len() as u64)
			.to_le_bytes()
			.into_iter()
			.chain(self.module.bytes())
			.chain(self.config.bytes())
			.fold(0xcbf29ce484222325_u64, |hash, byte| {
				(hash ^ u64::from(byte)).wrapping_mul(0x100000001b3)
			});
		let result = match verdict {
			Verdict::Pass { distinct } => format!("pass:{distinct}"),
			Verdict::Broken {
				rule,
				steps: Some(steps),
			} => format!("broken:{rule}:{steps}"),
			Verdict::Broken { rule, steps: None } => format!("broken:{rule}:lasso"),
		};
		format!("{}\t{digest:016x}\t{result}\n", self.name)
	}
}

fn snapshot(cases: &[Case], verdicts: &[Verdict]) -> String {
	assert_eq!(cases.len(), verdicts.len());
	let mut out = format!("{} cases\n", cases.len());
	for (case, verdict) in cases.iter().zip(verdicts) {
		out.push_str(&case.record(verdict));
	}
	out
}

fn verify_snapshot(saved: &str, actual: &str) {
	// Keep the terminators for byte equality, but report just the first differing case.
	let mut saved = saved.split_inclusive('\n');
	for (i, line) in actual.split_inclusive('\n').enumerate() {
		assert_eq!(saved.next(), Some(line), "{SNAPSHOT} line {}", i + 1);
	}
	assert_eq!(saved.next(), None, "extra record in {SNAPSHOT}");
}

#[test]
fn counterexamples_hold_on_random_graphs() {
	let cases = cases();
	let saved = fs::read_to_string(SNAPSHOT).unwrap();
	let verdicts: Vec<_> = saved
		.lines()
		.skip(1)
		.map(|line| {
			let result = line.rsplit_once('\t').unwrap().1;
			match result.split(':').collect::<Vec<_>>().as_slice() {
				["pass", distinct] => Verdict::Pass {
					distinct: distinct.parse().unwrap(),
				},
				["broken", rule, steps] => Verdict::Broken {
					rule: (*rule).into(),
					steps: (*steps != "lasso").then(|| steps.parse().unwrap()),
				},
				_ => panic!("malformed verdict: {line}"),
			}
		})
		.collect();
	verify_snapshot(&saved, &snapshot(&cases, &verdicts));
	compare(&cases, &verdicts);
}

#[test]
#[ignore = "needs TLC, which `just tlc-oracle-fixtures` provides"]
fn fixtures_match_tlc() {
	let cases = cases();
	verify_snapshot(&fs::read_to_string(SNAPSHOT).unwrap(), &snapshot(&cases, &live(&cases)));
}

#[test]
#[ignore = "needs TLC, which `just tlc-oracle` provides"]
fn verdicts_match_tlc() {
	let cases = cases();
	let verdicts = live(&cases);
	compare(&cases, &verdicts);
	let actual = snapshot(&cases, &verdicts);
	if env::var("KLAW_UPDATE_TLC_SNAPSHOT").as_deref() == Ok("1") {
		fs::write(SNAPSHOT, &actual).unwrap();
	}
	verify_snapshot(&fs::read_to_string(SNAPSHOT).unwrap(), &actual);
}
