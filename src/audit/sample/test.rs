use super::Sample;

/// Query every prior number independently of the audit's hash tables, which can
/// sometimes find a conflict even without sampling.
#[test]
fn fixed_prefix_and_reproducible_reservoir() {
	const STEP: usize = if cfg!(miri) { 16 } else { 1 };
	let retained = |count| {
		let mut sample = Sample::new();
		for i in 0..count {
			sample.keep(&i, [i as u64, 0], i);
		}
		// Each check scans the whole sample, so Miri asks about every sixteenth.
		(0..count)
			.step_by(STEP)
			.filter_map(|i| {
				assert_eq!(sample.conflict(&i, [i as u64, 0]), None);
				sample.conflict(&i, [i as u64, 1])
			})
			.collect::<Vec<_>>()
	};
	assert!(retained(512).into_iter().eq((0..512).step_by(STEP)));
	let kept = retained(1024);
	assert_eq!(kept, retained(1024));
	assert!(cfg!(miri) || kept.len() == 512, "{} kept", kept.len());
	assert!(kept[..256 / STEP].iter().copied().eq((0..256).step_by(STEP)));
	// The fixed seed evicts 256 and retains 704, well past both initial fills.
	assert!(!kept.contains(&256));
	assert!(kept.contains(&704));
}
