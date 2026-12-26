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
				goals: vec![("goal", self.odd())],
				observed: (!self.odd()).then(|| Observed {
					// Two classes that `Debug` alike.
					classes: vec![(usize::from(self.odd()), false, "Class".to_owned())],
					holds: vec![None, Some(self.odd())],
				}),
			};
			successors.entry(successor).or_insert((0, event)).0 += 1;
		}
		Behavior {
			invariant: self.verdict(),
			quiet: quiet.then(|| self.verdict()),
			enabled: (!quiet).then_some(0),
			goals: vec![("goal", self.odd()), ("other", self.odd())],
			marks: vec![u32::from(self.odd()), u32::from(self.odd())],
			refused: usize::from(self.odd()),
			successors,
		}
	}
}

/// All that an audit compares, written out.
fn plain(behavior: &Behavior<u64>) -> String {
	let step = |(step, (alike, _)): (&Successor, &(usize, u64))| {
		let observed = step.observed.as_ref().map(|seen| (&seen.classes, &seen.holds));
		let all = (step.key, step.verdict, &step.goals, observed);
		(format!("{all:?}"), *alike)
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
		counts: true,
		asks: true,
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
			(1, "go"),
		)]),
	};
	let names = Names {
		at: ["[a]", "[b]"],
		properties: vec!["P"],
		counts: false,
		asks: false,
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
