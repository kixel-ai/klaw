//! Splitting a long test into several that run at once.

/// How many tests [`shards!`] splits one into, so nextest runs its cases in parallel.
pub const SHARDS: usize = 4;

/// Runs a test on each shard under [`SHARDS`], each its own `#[test]`. The shards partition
/// the cases, and each asserts its share of any coverage the whole must reach.
macro_rules! shards {
	($test:ident) => {
		mod $test {
			#[test]
			fn shard_0() {
				super::$test(0);
			}

			#[test]
			fn shard_1() {
				super::$test(1);
			}

			#[test]
			fn shard_2() {
				super::$test(2);
			}

			#[test]
			fn shard_3() {
				super::$test(3);
			}
		}
	};
}
pub(crate) use shards;
