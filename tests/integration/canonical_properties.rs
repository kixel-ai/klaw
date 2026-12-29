//! Symmetric graphs against all-pairs distances, a step counter and a past-time monitor.

use crate::liveness_common::quotient::{Mixed, mixed};
use crate::liveness_common::{Walk, deadline, past, random, recover};
use klaw::checker;

/// Each graph predicate holds on whole sets of interchangeable copies. Check each property
/// separately so a failure never hides the next property's counterexample.
#[test]
fn canonical_properties_match_the_whole_graph() {
	let mut next = random(0x6a09_e667_f3bc_c908);
	for _ in 0..4_000 {
		let (copies, kinds) = mixed(&mut next);
		let init = &copies.init;
		let paths = recover::all_pairs(&init.spec);
		for kind in kinds {
			let Some(property) = kind.graph("rule", init.spec.nodes) else {
				continue;
			};
			let properties = &[property];
			let reduced = || checker(init.clone()).canonical(|w: &Walk| copies.key(w.at)).audit();
			for result in [
				checker(init.clone())
					.with_properties(properties[0].clone(), properties.iter().skip(1).cloned())
					.properties(),
				reduced()
					.with_properties(properties[0].clone(), properties.iter().skip(1).cloned())
					.properties(),
				reduced()
					.fingerprint()
					.with_properties(properties[0].clone(), properties.iter().skip(1).cloned())
					.properties(),
			] {
				match kind {
					Mixed::Past(rule) => {
						past::agrees(init, rule, result);
					}
					Mixed::Deadline(d) => deadline::agrees(init, d, d.counted(&init.spec), result),
					Mixed::Recover(reach) => {
						recover::agrees(init, &paths, reach.wedged(&paths), result);
					}
					Mixed::Fair => unreachable!(),
				}
			}
		}
	}
}
