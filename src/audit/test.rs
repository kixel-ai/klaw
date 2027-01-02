//! What tells two states sharing a key apart, against a plain comparison of all it reads.

use std::collections::BTreeMap;

use super::*;

/// Small draws, so that two behaviors often agree and often differ in one way alone.
struct Draw(u64);

impl Draw {
	fn below(&mut self, n: u64) -> u64 {
		self.0 ^= self.0 << 13;
		self.0 ^= self.0 >> 7;
		self.0 ^= self.0 << 17;
		(self.0 >> 32) % n
	}

	/// Rarely true.
	fn odd(&mut self) -> bool {
		self.below(12) == 0
	}

	fn verdict(&mut self) -> Verdict {
		if self.odd() { Err("rule") } else { Ok(()) }
	}

	fn behavior(&mut self) -> Behavior<u64> {
		let quiet = self.odd();
		let mut successors = HashMap::new();
		for event in 0..self.below(3) {
			let successor = Successor {
				key: self.below(2) as usize,
				verdict: self.verdict(),
				goals: vec![self.odd()],
				observed: (!self.odd()).then(|| Observed {
					// Two classes that `Debug` alike.
					classes: vec![(usize::from(self.odd()), false, "Class".to_owned())],
					holds: vec![None, Some(self.odd())],
				}),
			};
			successors
				.entry(successor)
				.or_insert(Example {
					count: 0,
					event,
					target: None,
				})
				.count += 1;
		}
		Behavior {
			invariant: self.verdict(),
			quiet: quiet.then(|| self.verdict()),
			enabled: (!quiet).then_some(0),
			goals: vec![self.odd(), self.odd()],
			marks: vec![u32::from(self.odd()), u32::from(self.odd())],
			refused: usize::from(self.odd()),
			successors,
		}
	}
}

/// All that an audit compares, written out.
fn plain(behavior: &Behavior<u64>) -> String {
	let step = |(step, example): (&Successor, &Example<u64>)| {
		let observed = step.observed.as_ref().map(|seen| (&seen.classes, &seen.holds));
		let all = (step.key, step.verdict, &step.goals, observed);
		(format!("{all:?}"), example.count)
	};
	let steps: BTreeMap<_, _> = behavior.successors.iter().map(step).collect();
	let Behavior {
		invariant,
		quiet,
		goals,
		marks,
		refused,
		..
	} = behavior;
	format!("{invariant:?} {quiet:?} {goals:?} {marks:?} {refused} {steps:?}")
}

/// Two behaviors are unequal exactly where something compared differs, and then the explanation
/// names a difference: its two sides never read alike, nor does it change when made again.
#[test]
fn every_difference_is_explained() {
	let key = |key| format!("[{key}]");
	let names = Names {
		at: ["[a]", "[b]"],
		properties: vec!["state", "step"],
		goals: vec!["goal", "other"],
		counts: true,
		key: &key,
	};
	let mut draw = Draw(0x9e37_79b9_7f4a_7c15);
	let mut kinds = BTreeMap::<_, usize>::new();
	for _ in 0..if cfg!(miri) { 100 } else { 50_000 } {
		let (a, b) = (draw.behavior(), draw.behavior());
		let differ = plain(&a) != plain(&b);
		assert_eq!(a != b, differ, "{} {}", plain(&a), plain(&b));
		assert_eq!(b != a, differ, "{} {}", plain(&b), plain(&a));
		if !differ {
			*kinds.entry("equal".to_owned()).or_default() += 1;
			continue;
		}
		let told = names.explain(&a, &b);
		assert_eq!(told, names.explain(&a, &b));
		let kind = told.split([' ', ':']).next().unwrap();
		*kinds.entry(kind.to_owned()).or_default() += 1;
		if kind == "steps" {
			let (first, second) = told.split_once("; ").unwrap_or((&told, ""));
			assert_ne!(first, second, "{told}");
			for clause in [first, second].into_iter().filter(|clause| !clause.is_empty()) {
				let (_, counts) = clause.rsplit_once(": ").unwrap();
				let (one, other) = counts.split_once(" vs ").unwrap();
				let (one, other) = (one.strip_suffix(" after [a]"), other.strip_suffix(" after [b]"));
				assert_ne!(one.unwrap(), other.unwrap(), "{told}");
			}
		} else if kind != "property" {
			for clause in told.split(", ") {
				let (what, sides) = clause.split_once(": ").unwrap();
				let (one, other) = sides.split_once(" vs ").unwrap();
				assert_ne!(one, other, "{what} in {told}");
			}
		}
	}
	if !cfg!(miri) {
		let all = ["equal", "goal", "invariant", "property", "quiet", "refused", "steps"];
		assert!(
			all.iter().all(|kind| kinds.get(*kind).is_some_and(|&n| n > 100)),
			"{kinds:?}"
		);
	}
}

/// Classes that `Debug` alike are numbered, or both sides would read the same.
#[test]
fn classes_of_one_name_are_numbered() {
	let behavior = |class| Behavior {
		invariant: Ok(()),
		quiet: None,
		enabled: Some("go"),
		goals: Vec::new(),
		marks: Vec::new(),
		refused: 0,
		successors: HashMap::from([(
			Successor {
				key: 0,
				verdict: Ok(()),
				goals: Vec::new(),
				observed: Some(Observed {
					classes: vec![(class, true, "Class".to_owned())],
					holds: vec![None],
				}),
			},
			Example {
				count: 1,
				event: "go",
				target: None,
			},
		)]),
	};
	let names = Names {
		at: ["[a]", "[b]"],
		properties: vec!["P"],
		goals: vec![],
		counts: false,
		key: &|_| "[]".to_owned(),
	};
	let steps = "steps like \"go\" into key 0 (first reached after []), breaking no rule, fairness";
	assert_eq!(
		names.explain(&behavior(0), &behavior(1)),
		format!(
			"{steps} [Strong(Class) #0]: some after [a] vs none after [b]; \
			 {steps} [Strong(Class) #1]: none after [a] vs some after [b]"
		)
	);
}

/// All nodes at distance at most two from the chosen representatives must
/// have the same one-step image as every other such node of the same color.
/// Compute the sets literally, independently of the audit queue and hashes.
#[test]
fn two_step_audit_matches_colored_graphs() {
	use crate::tests::{Net, Spec, spread};
	use std::sync::Arc;
	let mut draw = Draw(0x13a9_ec46_5432_1234);
	let mut deeper = 0;
	for i in 0..if cfg!(miri) { 6 } else { 512 } {
		let mut edges = vec![(0, 1), (0, 2), (1, 3), (2, 4)];
		for _ in 0..draw.below(10) {
			edges.push((draw.below(7) as u8, draw.below(7) as u8));
		}
		if i == 0 {
			edges = vec![(0, 1), (0, 2), (1, 3), (2, 4), (4, 5)];
		}
		let color = |n: u8| n.div_ceil(2);
		let children = |n| edges.iter().filter_map(move |&(a, b)| (a == n).then_some(b));
		let mut reps = vec![0];
		let mut cursor = 0;
		while cursor < reps.len() {
			for b in children(reps[cursor]) {
				if !reps.iter().any(|&a| color(a) == color(b)) {
					reps.push(b);
				}
			}
			cursor += 1;
		}
		let direct: Vec<_> = reps.iter().copied().flat_map(children).collect();
		let second: Vec<_> = direct.iter().copied().flat_map(children).collect();
		let init = Net {
			at: 0,
			spec: Arc::new(Spec {
				edges: edges.clone(),
				broken: vec![],
				merged: u8::MAX,
			}),
		};
		for quotient in [true, false] {
			let image = |n| {
				let mut targets: Vec<_> = children(n).filter(|&b| !quotient || b != n).map(color).collect();
				targets.sort_unstable();
				if quotient {
					targets.dedup();
				}
				(children(n).next().is_none(), targets)
			};
			let agrees = |&b: &u8| reps.iter().any(|&a| color(a) == color(b) && image(a) == image(b));
			let one = direct.iter().all(agrees);
			let two = one && second.iter().all(agrees);
			deeper += usize::from(one && !two);
			let run = || checker(init.clone());
			let key = |n: &Net| color(n.at);
			let result = std::panic::catch_unwind(|| {
				if quotient {
					spread(run().quotient(key).audit_merges(), 2).check()
				} else {
					spread(run().canonical(key).audit_merges(), 2).check()
				}
			});
			match result {
				Ok(report) => {
					assert!(two, "{edges:?}");
					assert_eq!(report.unwrap().stats.distinct, reps.len());
				}
				Err(payload) => {
					let text = payload.downcast_ref::<String>().unwrap();
					assert!(!two && text.contains("disagrees after"), "{edges:?}: {text}");
				}
			}
		}
	}
	assert!(deeper > 0);
}

/// State 3 represents the same key as 4 and 5, but the merged paths
/// continue through 4 and 5. Only 4 takes event 6.
#[test]
fn two_step_audit_names_the_actual_suffix_even_if_a_third_path_reached_the_key_first() {
	use crate::tests::{Net, Spec, message};
	use std::sync::Arc;

	let init = Net {
		at: 0,
		spec: Arc::new(Spec {
			edges: vec![(0, 3), (0, 1), (0, 2), (1, 4), (2, 5), (3, 6), (4, 7), (5, 8)],
			broken: vec![],
			merged: u8::MAX,
		}),
	};
	let key = |n: &Net| match n.at {
		2 => 1,
		4 | 5 => 3,
		7 => 6,
		k => k,
	};
	let text = message(|| checker(init.clone()).quotient(key).audit_merges().check());
	for part in ["after [1, 3] and [2, 4]", "steps like 6 ", "steps like 7 "] {
		assert!(text.contains(part), "{text}");
	}
	// The same two-step disagreement under `properties()` replays witness goals and properties cleanly.
	let prop = Property::recoverable("eight", |n: &Net| n.at == 8);
	let prop_text = message(|| {
		checker(init)
			.quotient(key)
			.audit_merges()
			.cover_step("go", |_, _, _| true)
			.property(prop)
			.properties()
	});
	for part in ["after [1, 3] and [2, 4]", "steps like 6 ", "steps like 7 "] {
		assert!(prop_text.contains(part), "{prop_text}");
	}
}

/// A merge audit that disagrees hashes the key while comparing behaviors and again while replaying
/// a witness for its message. A panic in any of those calls names the key and the step it was for.
/// State 3 reaches the key of 4 and 5 first, so the witness is a merged node and must be replayed.
#[test]
fn every_key_hash_panic_in_a_merge_audit_names_the_key() {
	use crate::tests::{Net, Spec, message};
	use std::hash::Hasher;
	use std::sync::Arc;
	use std::sync::atomic::{AtomicUsize, Ordering};

	#[derive(Clone, Debug)]
	struct Fused {
		key: u8,
		left: Arc<AtomicUsize>,
	}
	impl PartialEq for Fused {
		fn eq(&self, other: &Self) -> bool {
			self.key == other.key
		}
	}
	impl Eq for Fused {}
	impl Hash for Fused {
		fn hash<H: Hasher>(&self, h: &mut H) {
			if self.left.fetch_sub(1, Ordering::Relaxed) == 1 {
				panic!("key hash boom");
			}
			self.key.hash(h);
		}
	}

	let init = Net {
		at: 0,
		spec: Arc::new(Spec {
			edges: vec![(0, 3), (0, 1), (0, 2), (1, 4), (2, 5), (3, 6), (4, 7), (5, 8)],
			broken: vec![],
			merged: u8::MAX,
		}),
	};
	let run = |fuse: usize| {
		let left = Arc::new(AtomicUsize::new(fuse));
		let count = left.clone();
		let key = move |n: &Net| Fused {
			key: match n.at {
				2 => 1,
				4 | 5 => 3,
				7 => 6,
				k => k,
			},
			left: left.clone(),
		};
		let text = message(|| checker(init.clone()).quotient(key).audit_merges().check());
		(text, fuse - count.load(Ordering::Relaxed))
	};
	let (text, calls) = run(usize::MAX);
	assert!(text.contains("disagrees after"), "{text}");
	let mut replayed = false;
	for fuse in 1..=calls {
		let (text, _) = run(fuse);
		assert!(
			text.starts_with("klaw: the quotient key panicked") && text.ends_with("key hash boom"),
			"call {fuse} of {calls}: {text}"
		);
		// State 5 is compared last, after [2, 4], so only a replay of state 4 ends on event 6.
		replayed |= fuse == calls && text.contains("panicked on 6 after events [1, 3]");
	}
	assert!(replayed, "the last call replays a witness and names its step");
}

/// `Reduction::compare` must retain behaviors only for key representatives,
/// never for `Reach::Merge` nodes, bounding memory to `O(representatives)`.
#[test]
fn audit_merges_retains_only_representative_behaviors() {
	use super::agreement::Key;
	use super::behavior::Behavior;
	use super::reduction::Reduction;

	#[derive(Clone, Debug, PartialEq, Eq, Hash)]
	struct Dummy(usize);
	impl Machine for Dummy {
		type Event = usize;
		fn events(&self, _: &mut Vec<usize>) {}
		fn step(&self, _: &usize, cx: Step<'_, Self>) -> crate::Transition {
			cx.refuse()
		}
	}

	let empty = || Behavior {
		invariant: Ok(()),
		quiet: Some(Ok(())),
		enabled: None,
		goals: Vec::new(),
		marks: Vec::new(),
		refused: 0,
		successors: HashMap::new(),
	};

	let mut reduction = Reduction::<usize, usize>::new(Key { value: 0, hash: [0, 0] }, "quotient", true, true);
	let rep = Visit {
		state: Dummy(0),
		index: 0,
		group: 0,
		depth: 0,
		reach: Reach::Expand,
	};
	assert!(reduction.compare(&rep, empty()).is_none());
	assert_eq!(reduction.retained_behaviors(), 1);

	for i in 1..=64 {
		let merge = Visit {
			state: Dummy(i),
			index: i,
			group: 0,
			depth: 1,
			reach: Reach::Merge,
		};
		assert!(reduction.compare(&merge, empty()).is_none());
	}
	assert_eq!(
		reduction.retained_behaviors(),
		1,
		"merge nodes must not accumulate retained Behavior maps"
	);
}
