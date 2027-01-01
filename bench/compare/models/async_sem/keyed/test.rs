use super::*;
use crate::async_sem::{DEPTH, Model};

#[test]
fn a_path_keeps_every_history() {
	let histories = || {
		klaw::history(Keyed::<Path>::new())
			.max_depth(Path::DEPTH)
			.key(Path::key)
	};
	let report = histories().audit().check().unwrap();
	assert_eq!(report.stats.distinct, 985);
	assert_eq!(histories().assume_sound().check().unwrap(), report);
	assert_eq!(klaw::history(Model).max_depth(DEPTH).check().unwrap(), report);
}

#[test]
fn a_snapshot_merges_most_histories() {
	// A full audit extends every history, so it sees each one a merge would hide.
	let all = || klaw::history(Keyed::<Progress<4>>::new()).max_depth(Progress::<4>::DEPTH);
	let audited = all().key(Progress::key).audit().check().unwrap();
	assert_eq!(audited, all().check().unwrap());
	assert_eq!((audited.stats.distinct, audited.stats.generated), (32_573, 32_572));
	let merged = all().key(Progress::key).assume_sound().check().unwrap();
	assert_eq!((merged.stats.distinct, merged.stats.generated), (1_871, 4_284));

	// The size timed has too many histories for that, so audit only those that merge.
	let timed = || klaw::history(Keyed::<Progress<5>>::new()).max_depth(Progress::<5>::DEPTH);
	let audited = timed().key(Progress::key).audit_merges().check().unwrap();
	assert_eq!((audited.stats.distinct, audited.stats.generated), (13_096, 35_420));
	assert_eq!(timed().key(Progress::key).assume_sound().check().unwrap(), audited);
}

/// Without where each future stopped, a ready task may hold the permit or still want it.
#[test]
#[should_panic(expected = "for histories")]
fn the_audit_rejects_a_key_missing_progress() {
	let blind = |state: &Recorded<Progress<4>>| {
		let mut key = Progress::key(state);
		key.tasks.iter_mut().for_each(|(_, polled)| *polled = None);
		key
	};
	let histories = klaw::history(Keyed::<Progress<4>>::new()).max_depth(Progress::<4>::DEPTH);
	let _ = histories.key(blind).audit().check();
}
