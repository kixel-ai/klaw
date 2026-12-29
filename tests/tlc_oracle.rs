//! Verdicts checked against TLC, which shares no code or assumption with klaw or its in-crate oracles.
//!
//! Each case is a small random graph, given to klaw as a [`Machine`] and to TLC as a TLA+ module.
//! Both must agree on every rule and temporal property, on the distinct states of a pass, and on the
//! length of a shortest trace to a broken rule, and each klaw counterexample must hold on the graph.
//! `just tlc-oracle` runs the comparison; the klaw half alone runs with the other tests, with no JVM.
//!
//! TLA+ tells steps apart only by their states, so parallel edges are one step to TLC. klaw may ask
//! a cycle to take each of them, which leaves every verdict the same: a cycle through one can go
//! around again through another.

use std::collections::BTreeMap;
use std::path::Path;
use std::process::Command;
use std::{env, fs, thread};

use klaw::{Checker, Error, Report, Trace, checker};

#[path = "common/tlc.rs"]
mod tlc;
use tlc::{ACTION, At, CASES, CLASSES, DEADLOCK, Edge, Graph, INVARIANT, PROPERTIES, controls, has};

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
		let nodes = |mask| {
			let nodes: Vec<_> = (0..self.nodes)
				.filter(|&node| has(mask, node))
				.map(|node| node.to_string())
				.collect();
			format!("s \\in {{{}}}", nodes.join(", "))
		};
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

/// A checker's answer.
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

/// Run klaw, whose every counterexample must hold on the graph.
fn klaw<'g>(graph: &'g Graph, result: Result<Report<Trace<At<'g>>>, Error<Trace<At<'g>>>>) -> Verdict {
	match result {
		Ok(report) => Verdict::Pass {
			distinct: report.stats.distinct,
		},
		Err(Error::Violation(violation)) => {
			graph.validate(&violation);
			Verdict::Broken {
				steps: (!violation.is_lasso()).then(|| violation.trace().events.len()),
				rule: violation.rule.into_owned(),
			}
		}
		Err(error) => panic!("no verdict: {error}"),
	}
}

/// klaw's verdict on the safety rules, or on `property` alone, the same in every mode that checks it.
fn check(graph: &Graph, property: Option<&'static str>) -> Verdict {
	fn start(graph: &Graph) -> Checker<'_, At<'_>> {
		checker(At { node: 0, graph })
	}
	let verdicts = if let Some(name) = property {
		// klaw checks the rules before any property, so leave them out, as TLC's configuration does.
		let graph = &graph.lawful();
		let property = [tlc::property(name)];
		let fingerprint = || start(graph).fingerprint().assume_sound();
		let quotient = || start(graph).quotient(|s| s.node);
		let reduced = || quotient().assume_sound();
		let reduced_fingerprint = || quotient().fingerprint().assume_sound();
		vec![
			klaw(
				graph,
				start(graph)
					.with_properties(property[0].clone(), property.iter().skip(1).cloned())
					.live(),
			),
			klaw(
				graph,
				fingerprint()
					.with_properties(property[0].clone(), property.iter().skip(1).cloned())
					.live(),
			),
			klaw(
				graph,
				start(graph)
					.parallel()
					.with_properties(property[0].clone(), property.iter().skip(1).cloned())
					.live(),
			),
			klaw(
				graph,
				fingerprint()
					.parallel()
					.with_properties(property[0].clone(), property.iter().skip(1).cloned())
					.live(),
			),
			klaw(
				graph,
				reduced()
					.with_properties(property[0].clone(), property.iter().skip(1).cloned())
					.live(),
			),
			klaw(
				graph,
				reduced_fingerprint()
					.with_properties(property[0].clone(), property.iter().skip(1).cloned())
					.live(),
			),
			klaw(
				graph,
				reduced()
					.parallel()
					.with_properties(property[0].clone(), property.iter().skip(1).cloned())
					.live(),
			),
			klaw(
				graph,
				reduced_fingerprint()
					.parallel()
					.with_properties(property[0].clone(), property.iter().skip(1).cloned())
					.live(),
			),
		]
	} else {
		vec![
			klaw(graph, start(graph).check()),
			klaw(graph, start(graph).fingerprint().assume_sound().check()),
			klaw(graph, start(graph).parallel().check()),
			klaw(graph, start(graph).fingerprint().assume_sound().parallel().check()),
		]
	};
	assert!(
		verdicts.iter().all(|verdict| match (&verdicts[0], verdict) {
			// validate() checked the actual rule. Equal-depth failures may tie.
			(Verdict::Broken { steps: Some(a), .. }, Verdict::Broken { steps: Some(b), .. }) => a == b,
			_ => *verdict == verdicts[0],
		}),
		"modes disagree: {verdicts:?}"
	);
	verdicts.into_iter().next().unwrap()
}

/// Give TLC the safety rules or one temporal property at a time.
fn prepare(graph: &Graph, property: Option<&str>, dir: &Path) {
	fs::create_dir(dir).unwrap();
	let config = match property {
		Some(name) => format!("SPECIFICATION Live\nPROPERTY {name}\nCHECK_DEADLOCK FALSE\n"),
		None => {
			let deadlock = if graph.deadlock { "TRUE" } else { "FALSE" };
			format!("SPECIFICATION Safe\nINVARIANT {INVARIANT}\nPROPERTY {ACTION}\nCHECK_DEADLOCK {deadlock}\n")
		}
	};
	fs::write(dir.join("Case.tla"), graph.module()).unwrap();
	fs::write(dir.join("Case.cfg"), config).unwrap();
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
		.expect("TLC starts: run `just tlc-oracle`, or set TLC_JAR");
	fs::write(dir.join("status"), status.code().unwrap().to_string()).unwrap();
}

/// Run every case in its own directory, leaving its log and exit code there for the same verdict checks.
fn run_tlc(dir: &Path, count: usize) {
	let jar = env::var_os("TLC_JAR").map(|jar| fs::canonicalize(jar).unwrap());
	let jar = jar.as_deref();
	let batch = jar.filter(|jar| compile_batch(dir, jar));
	let cores = thread::available_parallelism().unwrap().get();
	let workers = env::var("QUEST_WORKERS").map_or(cores, |n| n.parse::<usize>().unwrap().min(cores));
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
					assert!(
						status.success(),
						"TLC batch {group:?} failed in {}: {status}",
						dir.display()
					);
				}
			});
		}
	});
}

fn verdict(dir: &Path, property: Option<&str>) -> Verdict {
	let text = fs::read_to_string(dir.join("log")).unwrap();
	let status = fs::read_to_string(dir.join("status"))
		.unwrap_or_else(|error| panic!("missing TLC status in {}: {error}\n{text}", dir.display()));
	let fail = |why: &str| -> ! { panic!("{why} in {}: {status}\n{text}", dir.display()) };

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
		Ok(12) if text.contains("Error: Invariant Invariant is violated") => broken(INVARIANT),
		Ok(12 | 13) if text.contains("Error: Action property Action is violated") => broken(ACTION),
		Ok(13) if text.contains("Error: Temporal properties were violated.") => match property {
			Some(name) => Verdict::Broken {
				rule: name.into(),
				steps: None,
			},
			None => fail("a temporal property was checked with the rules"),
		},
		_ => fail("TLC gave no verdict"),
	}
}

/// One question for both checkers.
struct Case {
	name: String,
	graph: Graph,
	property: Option<&'static str>,
	klaw: Verdict,
}

/// Every case with klaw's verdict, which must include enough passes and failures of each kind.
fn cases() -> Vec<Case> {
	let mut cases = Vec::new();
	for (name, graph, property, holds) in controls() {
		let klaw = check(&graph, property);
		assert_eq!(matches!(klaw, Verdict::Pass { .. }), holds, "{name}: {klaw:?}");
		cases.push(Case {
			name: name.into(),
			graph,
			property,
			klaw,
		});
	}
	let mut tally = BTreeMap::new();
	let mut mixed = 0;
	for seed in 0..CASES {
		let graph = Graph::random(seed);
		mixed += usize::from(graph.mixes());
		for property in [None].into_iter().chain(PROPERTIES.map(Some)) {
			let klaw = check(&graph, property);
			let outcome = match &klaw {
				Verdict::Pass { .. } => (property.unwrap_or("rules"), "holds"),
				Verdict::Broken { rule, .. } => {
					let rules = [INVARIANT, ACTION, DEADLOCK];
					(
						rules.into_iter().chain(PROPERTIES).find(|name| name == rule).unwrap(),
						"broken",
					)
				}
			};
			*tally.entry(outcome).or_insert(0) += 1;
			let name = format!("seed {seed}, {}", property.unwrap_or("rules"));
			cases.push(Case {
				name,
				graph: graph.clone(),
				property,
				klaw,
			});
		}
	}
	println!("{tally:?}, {mixed} graphs mix weak and strong classes on a step");
	assert!(mixed >= 10, "too few graphs mix weak and strong classes on a step");
	let kinds = [INVARIANT, ACTION, DEADLOCK].map(|name| (name, "broken")).into_iter();
	let kinds = kinds.chain([("rules", "holds")]);
	let kinds = kinds.chain(
		PROPERTIES
			.into_iter()
			.flat_map(|name| [(name, "holds"), (name, "broken")]),
	);
	for kind in kinds {
		assert!(tally.get(&kind).is_some_and(|&n| n >= 10), "too few cases of {kind:?}");
	}
	cases
}

/// klaw's own half: every mode agrees, and every counterexample holds on its graph.
#[test]
fn counterexamples_hold_on_random_graphs() {
	cases();
}

#[test]
#[ignore = "needs TLC, which `just tlc-oracle` provides"]
fn verdicts_match_tlc() {
	let cases = cases();
	let dir = env::temp_dir().join(format!("klaw-tlc-oracle-{}", std::process::id()));
	// A prematurely terminated JVM must never leave us reading a previous run's verdicts.
	fs::create_dir(&dir).unwrap();
	for (i, case) in cases.iter().enumerate() {
		prepare(&case.graph, case.property, &dir.join(i.to_string()));
	}
	run_tlc(&dir, cases.len());

	let mut mismatches = Vec::new();
	for (i, case) in cases.iter().enumerate() {
		let dir = dir.join(i.to_string());
		let tlc = verdict(&dir, case.property);
		let agree = match (&case.klaw, &tlc) {
			// Where several rules are broken, which one is reported depends on the search order.
			(Verdict::Broken { .. }, Verdict::Broken { .. }) if case.graph.rules() > 1 && case.property.is_none() => {
				true
			}
			(klaw, tlc) => klaw == tlc,
		};
		if !agree {
			let (name, klaw) = (&case.name, &case.klaw);
			mismatches.push(format!("{name}: klaw {klaw:?}, TLC {tlc:?}, in {}", dir.display()));
		}
	}
	assert!(
		mismatches.is_empty(),
		"{} of {} cases differ:\n{}",
		mismatches.len(),
		cases.len(),
		mismatches.join("\n")
	);
	fs::remove_dir_all(&dir).unwrap();
	println!("klaw and TLC agree on {} cases", cases.len());
}
