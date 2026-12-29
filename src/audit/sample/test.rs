use super::Sample;

/// Query every prior number independently of the audit's hash tables, which can
/// sometimes find a conflict even without sampling.
#[test]
fn fixed_prefix_and_reproducible_reservoir() {
	let retained = |count| {
		let mut sample = Sample::new();
		for i in 0..count {
			sample.keep(&i, [i as u64, 0], i);
		}
		(0..count)
			.filter_map(|i| {
				assert_eq!(sample.conflict(&i, [i as u64, 0]), None);
				sample.conflict(&i, [i as u64, 1])
			})
			.collect::<Vec<_>>()
	};
	assert!(retained(512).into_iter().eq(0..512));
	let kept = retained(1024);
	assert_eq!(kept, retained(1024));
	assert_eq!(kept.len(), 512);
	assert!(kept[..256].iter().copied().eq(0..256));
	// The fixed seed evicts 256 and retains 704, well past both initial fills.
	assert!(!kept.contains(&256));
	assert!(kept.contains(&704));
}
