//! A goal's registered name follows its shortest witness across search modes.

#[path = "common/liveness/mod.rs"]
mod common;
#[path = "common/support.rs"]
mod support;

use std::borrow::Cow;

use common::{W, walk};
use klaw::checker;

#[test]
fn formatted_goals_follow_their_witnesses() {
	let init = walk(3, &[(0, 1, W), (1, 2, W)]);
	// The same registrations on one thread and on several, whose checkers differ in type.
	macro_rules! check {
		($checker:expr, $missing:expr) => {{
			let mut search = $checker.cover("start", |s| s.at == 0);
			for i in 0..=2 {
				search = search.cover(format!("peer-{i}"), move |s| s.at == i);
			}
			search = search
				.cover_step(format!("enter-{}", 1), |_, _, s| s.at == 1)
				.cover_quiet(format!("end-{}", 2), |s| s.at == 2);
			if $missing {
				search = search.cover(format!("peer-{}", 3), |s| s.at == 3);
			}
			search.check()
		}};
	}
	let search = || checker(init.clone());
	for missing in [false, true] {
		for result in [
			check!(search(), missing),
			check!(search().parallel(), missing),
			check!(search().quotient(|s| s.at).audit(), missing),
			check!(search().parallel().quotient(|s| s.at).audit(), missing),
		] {
			let expected = [
				("start", 0),
				("peer-0", 0),
				("peer-1", 1),
				("peer-2", 2),
				("enter-1", 1),
				("end-2", 2),
			];
			if missing {
				let uncovered = result.unwrap_err().into_uncovered().unwrap();
				assert_eq!(uncovered.missing, ["peer-3"]);
				let reached = uncovered.reached.iter().map(|goal| (goal.name.as_ref(), goal.depth));
				assert!(reached.eq(expected));
			} else {
				let report = result.unwrap();
				assert_eq!(report.witnesses().len(), expected.len());
				assert!(matches!(report.witnesses()[0].name, Cow::Borrowed("start")));
				for (witness, (name, at)) in report.witnesses().iter().zip(expected) {
					assert_eq!(witness.name, name);
					assert_eq!(report.witness(name), Some(&witness.path));
					assert_eq!(witness.path.events, [0, 1][..at]);
					assert_eq!(usize::from(witness.path.replay().finish().at), at);
				}
			}
		}
	}
}

#[test]
#[should_panic(expected = "duplicate coverage goal \"peer-1\"")]
fn duplicate_names_compare_by_text() {
	let _ = checker(walk(2, &[(0, 1, W)]))
		.cover("peer-1", |_| true)
		.cover_quiet(format!("peer-{}", 1), |_| false);
}
