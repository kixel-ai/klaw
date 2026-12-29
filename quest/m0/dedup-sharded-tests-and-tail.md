# [S] Eliminate 4× duplicated baselines in sharded tests and shard the 14s liveness tail

## Goal

Reclaim ~40% of unit/integration test CPU time and cut `nextest` wall clock on Queue from 14.4s to ~4s without dropping a single test case or soundness assertion.

## Plan

- Move each test's **existing** shard-filter expression unchanged **before** running the 1-thread search or brute-force oracle in all 10 sharded tests that currently recompute 100% of baseline work in every shard (`SHARDS = 4`, discarding 75% of baseline runs):
  - `src/liveness/test/quotient.rs::threads_end_as_one_does` (`round % SHARDS == shard`, 16.1s Queue / 30.8s Nightly)
  - `src/liveness/test/threads.rs::every_end_is_one_threads` and `every_end_by_a_quotient_key_is_one_threads` (`round / 8 % SHARDS == shard`, 29.6s Queue / 47.5s Nightly)
  - `src/liveness/test/threads.rs::analyzes_as_one_thread_does` (`round % SHARDS == shard`, 9.0s Queue / 11.3s Nightly)
  - `src/liveness/test.rs::matches_brute_force_with_several_properties` (`case / 2 % SHARDS == shard`, 13.8s Queue / 16.5s Nightly)
  - `src/liveness/test.rs::splits_into_the_fair_components` (`case % SHARDS != shard`, 9.5s Queue / 8.5s Nightly)
  - `src/parallel/record/test.rs::every_end_is_one_threads` (`round / 8 % SHARDS != shard`, 8.5s Queue / 9.2s Nightly)
  - `src/oracle.rs::safety_verdicts_match_tiny_graphs`, `canonical_verdicts_match_tiny_graphs`, and `quotient_verdicts_match_tiny_graphs` (`index % SHARDS != shard`, 24.1s Queue / 42.5s Nightly)
  - Keep only cheap PRNG/input generation before the existing shard filter so each shard preserves its deliberate stride (e.g., acyclic vs. cyclic pairs in `case / 2 % SHARDS` and all 8 thread counts in `round / 8 % SHARDS`) and the union of all 4 shards checks the exact same deterministic case set; scale per-shard coverage tally minimums by `/ SHARDS` (matching `src/history/test.rs:78` and `src/tests.rs:480`).
- Shard `src/liveness/test.rs::matches_brute_force_with_many_classes` using `shards!` — it is currently unsharded and takes **14.29s out of 14.39s (99.3%)** of Queue nextest wall time (27.23s on Nightly). Distribute the heavy `(255, 8)`, `(256, 8)`, and `(300, 8)` class tiers evenly across the 4 shards (preserving the `case % 2` / `case % 4` mix) and scale the `broken` range assertion per shard.
- Verify with `nix develop --command quest gate just ci`, confirming identical test pass coverage and reporting before/after sum of test CPU-seconds and nextest wall time (baseline: 256.2s CPU / 14.39s wall on Queue arm64).

## Related

- [/quest/m0/bound-ci-and-test-concurrency.md](/quest/m0/bound-ci-and-test-concurrency.md) - pairs with test thread-count bounds to cut host CPU load
- [/quest/m2/unified-parallel-bfs.md](/quest/m2/unified-parallel-bfs.md) - later replaces safety recording tests in `src/parallel/record/test.rs`
- [/quest/m2/parallel-liveness-single-pass.md](/quest/m2/parallel-liveness-single-pass.md) - later deletes `src/parallel/record/test.rs`
