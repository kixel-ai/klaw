use super::configs::*;
use super::*;

/// Audit the benchmark's fingerprint matching on the same session with one group per subscription.
#[test]
fn fingerprints_match_exact_search() {
	let small = World::<2, 1>::new(streams(None).session.shape, [None, None]);
	let run = || klaw::checker(small);
	let exact = run().property(quiets().clone()).live().unwrap().stats;
	let hashed = run()
		.fingerprint()
		.audit()
		.property(quiets().clone())
		.live()
		.unwrap()
		.stats;
	assert_eq!(hashed, exact);
}

/// Each config visits exactly the states TLC finds in `SendCredit.tla` (TLC 1.7.4's distinct
/// states), so the machine and its environment are the model, step for step.
#[test]
fn matches_tlc() {
	for (name, world, tlc) in [
		("SendCredit", base(None), 89_676),
		("SendCreditLive", live(None), 41_622),
		("SendCreditPriority", priority(None), 99_058),
		("SendCreditStreams", streams(None), 296_373),
	] {
		let report = klaw::checker(world)
			.check()
			.unwrap_or_else(|err| panic!("{name}: {err:?}"));
		assert_eq!(report.stats.distinct, tlc, "{name}: {:?}", report.stats);
	}
}

/// Each witness, expected to fail in TLC, is reached.
#[test]
fn witnesses() {
	let preempts = |w: &Credit| (0..2).any(|s| w.groups[s].contains(&Group::Reset));
	let waits = |w: &Credit| w.session.subs.iter().any(|sub| sub.place.is_some());
	let gives_way = |w: &Credit| (0..2).any(|s| w.groups[s].contains(&Group::Given));
	let blocked = |w: &Credit| w.session.subs.iter().any(|sub| sub.opening.is_some());
	let found = |trace: Result<Option<_>, _>, name| assert!(trace.unwrap().is_some(), "{name}");
	found(klaw::checker(priority(None)).find(preempts), "NeverPreempts");
	found(klaw::checker(base(None)).find(waits), "NeverWaits");
	found(klaw::checker(base(None)).find(gives_way), "NeverGivesWay");
	found(klaw::checker(live(None)).find_quiet(blocked), "NeverBlocked");
}

/// Each injected regression breaks a rule.
#[test]
fn mutants() {
	for (mutant, world, rule) in [
		(Mutant::NoGiveWay, live(Some(Mutant::NoGiveWay)), "TopDelivered"),
		(Mutant::NoPreemption, live(Some(Mutant::NoPreemption)), "Ends"),
		(Mutant::NoLeaveWake, streams(Some(Mutant::NoLeaveWake)), "Ends"),
	] {
		let Err(klaw::Error::Violation(violation)) = klaw::checker(world).check() else {
			panic!("{mutant:?} passes");
		};
		assert_eq!(violation.rule, rule, "{mutant:?}: {violation:?}");
	}
}
