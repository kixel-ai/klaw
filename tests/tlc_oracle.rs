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
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::{env, fs, thread};

use klaw::{Checker, Disabled, Error, Fair, Fairness, Machine, Property, Report, Step, Trace, Violation, checker};

/// How many random graphs to check, besides the [`controls`].
const CASES: u64 = 160;
const CLASSES: usize = 3;

const INVARIANT: &str = "Invariant";
const ACTION: &str = "Action";
const DEADLOCK: &str = "Deadlock";
/// The temporal properties, each named as in the TLA+ module.
const PROPERTIES: [&str; 4] = ["Eventually", "Settles", "LeadsTo", "StepsSettle"];

#[derive(Clone, Copy, Debug)]
struct Edge {
	from: u8,
	to: u8,
	/// The fairness classes it belongs to wherever it leads, a bit each.
	classes: u8,
}

/// A graph explored from node 0, and what to check of it. A set of nodes is a mask with a bit each.
#[derive(Clone, Debug, Default)]
struct Graph {
	nodes: u8,
	edges: Vec<Edge>,
	/// Whether each class is strongly fair, rather than weakly.
	strong: [bool; CLASSES],
	/// The nodes each class also covers every step into, whichever edge takes it.
	into: [u8; CLASSES],
	/// The nodes that break the invariant.
	broken: u8,
	/// The steps that break the action rule.
	banned: Vec<(u8, u8)>,
	/// Whether a node with no edge out breaks a rule.
	deadlock: bool,
	p: u8,
	q: u8,
	/// The steps that must stop for `StepsSettle` to hold.
	busy: Vec<(u8, u8)>,
}

/// Whether a mask has the bit of a node or a class.
fn has(mask: u8, bit: u8) -> bool {
	mask >> bit & 1 == 1
}

/// A node of a graph, which stays the same throughout a search, so `Eq` and `Hash` leave it out.
#[derive(Clone, Debug)]
struct At<'g> {
	node: u8,
	graph: &'g Graph,
}

impl PartialEq for At<'_> {
	fn eq(&self, other: &Self) -> bool {
		self.node == other.node
	}
}

impl Eq for At<'_> {}

impl Hash for At<'_> {
	fn hash<H: Hasher>(&self, state: &mut H) {
		self.node.hash(state);
	}
}

impl Machine for At<'_> {
	/// An edge's index.
	type Event = usize;

	/// Every edge of the graph, so that most are refused.
	fn events(&self, out: &mut Vec<usize>) {
		out.extend(0..self.graph.edges.len());
	}

	fn step(&self, event: usize, cx: &mut Step<'_, Self>) -> Result<(), Disabled> {
		let edge = self.graph.edges[event];
		if edge.from != self.node {
			return Err(Disabled);
		}
		cx.mutate().node = edge.to;
		Ok(())
	}

	fn invariant(&self) -> Result<(), &'static str> {
		if has(self.graph.broken, self.node) {
			Err(INVARIANT)
		} else {
			Ok(())
		}
	}

	/// `[][Action]_s`, which a stutter never breaks.
	fn transition(&self, _: &usize, next: &Self) -> Result<(), &'static str> {
		let step = (self.node, next.node);
		if self != next && self.graph.banned.contains(&step) {
			Err(ACTION)
		} else {
			Ok(())
		}
	}

	fn quiet(&self) -> Result<(), &'static str> {
		if self.graph.deadlock { Err(DEADLOCK) } else { Ok(()) }
	}
}

impl Fair for At<'_> {
	type Class = usize;

	fn fairness(&self, event: &usize, next: &Self, out: &mut Vec<Fairness<usize>>) {
		let edge = self.graph.edges[*event];
		assert_eq!((self.node, next.node), (edge.from, edge.to), "asked about another step");
		for (class, strong) in self.graph.strong.into_iter().enumerate() {
			// Read off `next` rather than the edge, as a machine whose fairness depends on the outcome does.
			if has(edge.classes, class as u8) || has(self.graph.into[class], next.node) {
				out.push(if strong {
					Fairness::Strong(class)
				} else {
					Fairness::Weak(class)
				});
			}
		}
	}
}

/// SplitMix64, for the same graphs on every run.
struct Random(u64);

impl Random {
	fn next(&mut self) -> u64 {
		self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
		let mut z = self.0;
		z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
		z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
		z ^ (z >> 31)
	}

	fn below(&mut self, n: u64) -> u64 {
		self.next() % n
	}

	/// Each node with a chance of one in `n`.
	fn mask(&mut self, nodes: u8, n: u64) -> u8 {
		(0..nodes)
			.filter(|_| self.below(n) == 0)
			.fold(0, |mask, node| mask | 1 << node)
	}

	/// Each edge's step with a chance of one in `n`.
	fn steps(&mut self, edges: &[Edge], n: u64) -> Vec<(u8, u8)> {
		let picked = edges.iter().filter(|_| self.below(n) == 0);
		picked.map(|edge| (edge.from, edge.to)).collect()
	}
}

impl Graph {
	fn random(seed: u64) -> Self {
		let mut random = Random(seed);
		let nodes = 4 + random.below(3) as u8;
		// A quarter of the cases have class 0 as `WF_s(Next)`, which covers whatever the others do.
		let coarse = random.below(4) == 0;
		let mut edges: Vec<Edge> = Vec::new();
		for _ in 0..nodes as u64 - 1 + random.below(nodes as u64 * 2) {
			let classes = random.below(1 << CLASSES) as u8 | u8::from(coarse);
			let (from, to) = match edges.last() {
				// A parallel edge, often of other classes.
				Some(last) if random.below(8) == 0 => (last.from, last.to),
				_ => (random.below(nodes.into()) as u8, random.below(nodes.into()) as u8),
			};
			edges.push(Edge { from, to, classes });
		}
		// A quarter of the cases check each safety rule alone, to compare which breaks and how soon.
		let rules = seed % 4;
		Self {
			nodes,
			strong: std::array::from_fn(|class| random.below(2) == 0 && !(coarse && class == 0)),
			into: std::array::from_fn(|_| if random.below(4) == 0 { random.mask(nodes, 4) } else { 0 }),
			broken: if matches!(rules, 0 | 3) {
				random.mask(nodes, 6)
			} else {
				0
			},
			banned: if matches!(rules, 1 | 3) {
				random.steps(&edges, 6)
			} else {
				Vec::new()
			},
			deadlock: matches!(rules, 2 | 3),
			p: random.mask(nodes, 2),
			q: random.mask(nodes, 3),
			busy: random.steps(&edges, 3),
			edges,
		}
	}

	/// The safety rules this graph checks.
	fn rules(&self) -> usize {
		usize::from(self.broken != 0) + usize::from(!self.banned.is_empty()) + usize::from(self.deadlock)
	}

	/// Whether a class covers `edge`.
	fn covers(&self, class: usize, edge: &Edge) -> bool {
		has(edge.classes, class as u8) || has(self.into[class], edge.to)
	}

	/// Whether some step is covered by both a weakly and a strongly fair class.
	fn mixes(&self) -> bool {
		self.edges.iter().any(|edge| {
			let covered = |strong| (0..CLASSES).any(|class| self.strong[class] == strong && self.covers(class, edge));
			edge.from != edge.to && covered(false) && covered(true)
		})
	}

	/// Whether `node` enables a class, which a step back into the same node never does.
	fn enables(&self, class: usize, node: u8) -> bool {
		let mut edges = self.edges.iter();
		edges.any(|edge| self.covers(class, edge) && edge.from == node && edge.to != node)
	}

	/// The nodes `events` pass from `node`, which must be the edges of one path.
	fn walk(&self, mut node: u8, events: &[usize]) -> Vec<u8> {
		let mut path = vec![node];
		for &event in events {
			assert_eq!(self.edges[event].from, node, "edge {event} does not leave node {node}");
			node = self.edges[event].to;
			path.push(node);
		}
		path
	}

	/// Panic unless `violation` breaks its rule on this graph, reading only the edges.
	fn validate(&self, violation: &Violation<Trace<At<'_>>>) {
		let events = &violation.trace().events;
		let stem = self.walk(0, events);
		let last = *stem.last().unwrap();
		assert_eq!(
			violation.replay().finish().node,
			violation
				.cycle()
				.map_or(last, |cycle| *self.walk(last, cycle).last().unwrap())
		);
		let Some(taken) = violation.cycle() else {
			assert!(match violation.rule.as_ref() {
				INVARIANT => has(self.broken, last),
				ACTION => self.banned.contains(&(stem[stem.len() - 2], last)),
				DEADLOCK => self.deadlock && self.edges.iter().all(|edge| edge.from != last),
				rule => panic!("{rule} broken by a trace"),
			});
			return;
		};
		// The nodes repeated forever, from the stem's last back to it, or that one alone if it stutters.
		let cycle = self.walk(last, taken);
		assert_eq!(cycle.last(), Some(&last), "the cycle does not close");
		for class in 0..CLASSES {
			// By the edges klaw took, as a parallel edge of other classes is another event.
			let mut taken = taken.iter().map(|&event| self.edges[event]);
			let taken = taken.any(|edge| self.covers(class, &edge) && edge.from != edge.to);
			let mut enabled = cycle.iter().map(|&node| self.enables(class, node));
			let owed = if self.strong[class] {
				enabled.any(|on| on)
			} else {
				enabled.all(|on| on)
			};
			assert!(taken || !owed, "class {class} is starved");
		}
		let path = [&stem[..], &cycle[1..]].concat();
		assert!(match violation.rule.as_ref() {
			"Eventually" => path.iter().all(|&node| !has(self.p, node)),
			"Settles" => cycle.iter().any(|&node| !has(self.p, node)),
			"LeadsTo" => {
				cycle.iter().all(|&node| !has(self.q, node))
					&& (0..path.len()).any(|i| has(self.p, path[i]) && path[i..].iter().all(|&node| !has(self.q, node)))
			}
			"StepsSettle" => {
				let mut steps = cycle.windows(2).map(|step| (step[0], step[1]));
				steps.any(|(from, to)| from != to && self.busy.contains(&(from, to)))
			}
			rule => panic!("{rule} broken by a lasso"),
		});
	}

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
fn klaw<'g>(graph: &'g Graph, result: Result<Report<'_, At<'g>>, Error<Trace<At<'g>>>>) -> Verdict {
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
		let graph = &Graph {
			broken: 0,
			banned: Vec::new(),
			deadlock: false,
			..graph.clone()
		};
		let p = |at: &At<'_>| has(at.graph.p, at.node);
		let property = [match name {
			"Eventually" => Property::eventually(name, p),
			"Settles" => Property::settles(name, p),
			"LeadsTo" => Property::leads_to(name, p, |at: &At<'_>| has(at.graph.q, at.node)),
			"StepsSettle" => Property::steps_settle(name, |at: &At<'_>, next: &At<'_>| {
				!at.graph.busy.contains(&(at.node, next.node))
			}),
			_ => unreachable!("{name}"),
		}];
		vec![
			klaw(graph, start(graph).live(&property)),
			klaw(graph, start(graph).fingerprint().live(&property)),
		]
	} else {
		vec![
			klaw(graph, start(graph).check()),
			klaw(graph, start(graph).fingerprint().check()),
			klaw(graph, start(graph).parallel().check()),
			klaw(graph, start(graph).fingerprint().parallel().check()),
		]
	};
	assert!(
		verdicts.iter().all(|verdict| *verdict == verdicts[0]),
		"modes disagree: {verdicts:?}"
	);
	verdicts.into_iter().next().unwrap()
}

/// TLC's verdict on the safety rules, or on `property` alone, run in the new directory `dir`.
fn tlc(graph: &Graph, property: Option<&str>, dir: &Path) -> Verdict {
	fs::create_dir_all(dir).unwrap();
	let config = match property {
		Some(name) => format!("SPECIFICATION Live\nPROPERTY {name}\nCHECK_DEADLOCK FALSE\n"),
		None => {
			let deadlock = if graph.deadlock { "TRUE" } else { "FALSE" };
			format!("SPECIFICATION Safe\nINVARIANT {INVARIANT}\nPROPERTY {ACTION}\nCHECK_DEADLOCK {deadlock}\n")
		}
	};
	fs::write(dir.join("Case.tla"), graph.module()).unwrap();
	fs::write(dir.join("Case.cfg"), config).unwrap();

	let mut command = match env::var_os("TLC_JAR") {
		Some(jar) => {
			let mut command = Command::new("java");
			// TLC runs in `dir`, where a relative path would not resolve.
			command.arg("-cp").arg(fs::canonicalize(jar).unwrap()).arg("tlc2.TLC");
			command
		}
		None => Command::new("tlc"),
	};
	// Each run is mostly JVM startup, one to a core.
	command.env(
		"JAVA_TOOL_OPTIONS",
		"-XX:TieredStopAtLevel=1 -XX:ParallelGCThreads=1 -Xmx256m",
	);
	command
		.args(["-workers", "1", "-metadir", "states", "Case"])
		.current_dir(dir);
	let output = command
		.output()
		.expect("TLC starts: run `just tlc-oracle`, or set TLC_JAR");
	let text = String::from_utf8_lossy(&output.stdout);
	let fail = |why: &str| -> ! {
		panic!(
			"{why}: {}\n{text}{}",
			output.status,
			String::from_utf8_lossy(&output.stderr)
		)
	};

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
	match output.status.code() {
		Some(0) if text.contains("Model checking completed. No error has been found.") => {
			let found = text
				.lines()
				.find_map(|line| line.split_once(" distinct states found, 0 states left on queue."));
			let distinct = found.and_then(|(line, _)| line.rsplit(' ').next()?.parse().ok());
			Verdict::Pass {
				distinct: distinct.unwrap_or_else(|| fail("TLC counted no states")),
			}
		}
		Some(11) if text.contains("Error: Deadlock reached.") => broken(DEADLOCK),
		Some(12) if text.contains("Error: Invariant Invariant is violated") => broken(INVARIANT),
		Some(12 | 13) if text.contains("Error: Action property Action is violated") => broken(ACTION),
		Some(13) if text.contains("Error: Temporal properties were violated.") => match property {
			Some(name) => Verdict::Broken {
				rule: name.into(),
				steps: None,
			},
			None => fail("a temporal property was checked with the rules"),
		},
		_ => fail("TLC gave no verdict"),
	}
}

/// Hand-written cases, with the rule or property to check and whether it holds.
fn controls() -> Vec<(&'static str, Graph, Option<&'static str>, bool)> {
	let edge = |from, to, classes| Edge { from, to, classes };
	let safe = Graph {
		nodes: 4,
		edges: vec![edge(0, 1, 0), edge(1, 2, 0), edge(2, 0, 0), edge(1, 1, 0)],
		deadlock: true,
		..Graph::default()
	};
	let invariant = Graph {
		broken: 0b0100,
		..safe.clone()
	};
	let action = Graph {
		banned: vec![(2, 0)],
		..safe.clone()
	};
	let mut deadlock = safe.clone();
	deadlock.edges.push(edge(2, 3, 0));
	// Class 1 leaves the loop between 0 and 1 for 2, but is enabled only in 1.
	let weak = Graph {
		nodes: 4,
		edges: vec![edge(0, 1, 0b001), edge(1, 0, 0), edge(1, 2, 0b010)],
		p: 0b0100,
		..Graph::default()
	};
	let strong = Graph {
		strong: [false, true, false],
		..weak.clone()
	};
	// `WF_s(Next) /\ SF_s(Loop)`: going around between 0 and 1 takes both, so nothing owes the exit to 2.
	let overlap = Graph {
		nodes: 3,
		edges: vec![
			edge(0, 1, 0b011),
			edge(1, 0, 0b011),
			edge(0, 2, 0b001),
			edge(1, 2, 0b001),
		],
		strong: [false, true, false],
		p: 0b0100,
		..Graph::default()
	};
	// `WF_s(Next) /\ SF_s(Next /\ s' = 2)`, whose strong class depends only on where a step leads.
	let outcome = Graph {
		edges: vec![edge(0, 1, 0b001), edge(1, 0, 0b001), edge(1, 2, 0b001)],
		into: [0, 0b0100, 0],
		..overlap.clone()
	};
	let weak_outcome = Graph {
		strong: [false; CLASSES],
		..outcome.clone()
	};
	vec![
		("no broken rule", safe, None, true),
		("broken invariant", invariant, None, false),
		("broken action", action, None, false),
		("deadlock", deadlock, None, false),
		("weakly fair exit", weak, Some("Eventually"), false),
		("strongly fair exit", strong, Some("Eventually"), true),
		("strong loop within weak next", overlap, Some("Eventually"), false),
		("strongly fair outcome", outcome, Some("Eventually"), true),
		("weakly fair outcome", weak_outcome, Some("Eventually"), false),
	]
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
	let dir: PathBuf = env::temp_dir().join(format!("klaw-tlc-oracle-{}", std::process::id()));
	let next = AtomicUsize::new(0);
	let mismatches = Mutex::new(Vec::new());
	thread::scope(|scope| {
		for _ in 0..thread::available_parallelism().unwrap().get() {
			scope.spawn(|| {
				while let Some((i, case)) =
					Some(next.fetch_add(1, Ordering::Relaxed)).and_then(|i| Some((i, cases.get(i)?)))
				{
					let dir = dir.join(i.to_string());
					let tlc = tlc(&case.graph, case.property, &dir);
					let agree = match (&case.klaw, &tlc) {
						// Where several rules are broken, which one is reported depends on the search order.
						(Verdict::Broken { .. }, Verdict::Broken { .. })
							if case.graph.rules() > 1 && case.property.is_none() =>
						{
							true
						}
						(klaw, tlc) => klaw == tlc,
					};
					if !agree {
						let (name, klaw) = (&case.name, &case.klaw);
						let mismatch = format!("{name}: klaw {klaw:?}, TLC {tlc:?}, in {}", dir.display());
						mismatches.lock().unwrap().push(mismatch);
					}
				}
			});
		}
	});
	let mismatches = mismatches.into_inner().unwrap();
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
