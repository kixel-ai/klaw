# [S] Shard slow differential tests and bound multi-thread concurrency in nextest

## Goal

Cut `cargo nextest run` execution wall time by 3x–4x (CI from 14–21s to ~4–6s; 64-core local from 9.4s to ~2–2.5s) by splitting monolithic differential/oracle test loops into parallel `#[test]` functions, while executing the exact same test cases, seeds, and coverage assertions with zero soundness or coverage reduction.

Non-goals: raising `[profile.test] opt-level` (empirically measured `opt-level = 1` regresses total compile+run time 3.2x from 21.8s to 68.8s due to monolithic compilation cost), reducing iteration/graph counts, or reorganizing files into `tests/*.rs` (scoped in `/quest/m1/split-lib-and-integration-tests.md`).

## Plan

Settled design choices:

- **Sharding without shrinking coverage**: ✅ Split each slow monolithic `#[test]` outer loop into 2–8 deterministic `#[test]` shards (preserving the exact total graph/round/seed/input-shape sets and coverage assertions) rather than lowering round counts or setting `[profile.test] opt-level = 1` (rejected: reducing test iterations weakens differential coverage; global `opt-level = 1` makes clean test cycles >3x slower).
- **Measurement-gated `nextest` concurrency cap**: ✅ Keep `.config/nextest.toml` minimal by default and add a narrow `threads-required` override only for the few 8–16-thread wide-graph tests (`counts_match_one_thread_with_full_bins`, `wide_levels_*`) if A/B measurement shows it lowers wall time rather than serializing shards on smaller runners (rejected: blanket `threads-required = 4` across all `parallel::*` shards, which would cap an 8-core runner to two shards at a time and undercut the sharding speedup; capping `nextest` globally to fewer jobs).

### Implementation

1. **Shard the critical-path tests in `src/parallel/record/test.rs`**:
   - `every_end_is_one_threads` (20.6s CI, 1,500 sequential rounds): split into 4 deterministic shard tests (or split by `(exact, canonical)` / disjoint round ranges with deterministic per-shard seeding or pre-drawn round slices) so all 1,500 rounds run across 4 parallel `nextest` workers while asserting every verdict/panic kind remains covered.
   - `wide_levels_keep_one_threads_order` (18.2s CI / 9.4s local, 560 sequential searches up to 20,000 nodes × 16 threads): split by `(nodes, fault)` (e.g., 4 tests for the 20k-node graph's 4 fault variants plus 1 test for the 3k-node graph) so `nextest` runs the 20k-node faults concurrently.
2. **Shard the remaining multi-second differential and hash tests**:
   - `src/oracle.rs`: split `safety_verdicts_match_tiny_graphs` (10.0s CI) and `coverage_matches_offer_order` (5.4s CI) into 4 deterministic shards (e.g., by `exact` × serial/parallel or disjoint edge-list slices) keeping every required `seen` category checked across the full partition.
   - `src/hash/test.rs`: split `small_integers_hash_like_random_numbers` (5.8s CI) into separate `#[test]` functions per shape (`bytes`, `one_block_each`, `far_apart`, `vectors`) and `column_differences_do_not_cancel` (4.9s CI) into 4 position quadrants (`0..4`, `4..8`, `8..12`, `12..16`).
   - `src/liveness/test/past.rs` (`matches_a_monitor_on_every_small_graph`, 6.3s CI) and `src/liveness/test/deadline.rs` (`matches_every_path_on_every_small_graph`, 5.6s CI): partition the 3-node edge-mask sweep (`0..512`) into 4 disjoint shards of 128 masks each (with nodes 1–2 in shard 0) so every small graph is checked in parallel.
   - `src/history/test.rs` (`threads_match_the_serial_search`, `threads_match_the_serial_search_past_faults`, 6.7s + 7.8s CI) and `src/lib.rs` (`threads_report_what_one_thread_does`, 7.7s CI): split into 2–4 deterministic seed/mode shards preserving all fault pairs and verdict tallies.
3. **Measure and optionally bound heavy wide-graph concurrency in `.config/nextest.toml`**:
   - Keep `slow-timeout = { period = "30s", terminate-after = 2 }`.
   - After sharding, benchmark `cargo nextest run --locked` with and without a narrow `[[profile.default.overrides]]` limited to the 16-thread wide-graph tests (`counts_match_one_thread_with_full_bins` and `wide_levels_*`) — including at `--test-threads=8` to model smaller runners. Keep the override only if it improves wall time without serializing the newly sharded tests.

### Verification

- Confirm every sharded suite runs the exact same total count of rounds/graphs/masks/fault-pairs as before (verify with tallied assertions and zero dropped cases).
- Measure `quest gate cargo nextest run --locked` wall time before vs. after (single-host A/B on the same binary profile) and verify `nextest` wall time drops >=3x with no single test dominating >5s on a warm host.
- Run `just ci` (`cargo clippy --locked --all-targets -- -D warnings`, `cargo nextest`, doctests, examples, `site`).

Public API: none. Wire: none.

## Related

- [Speed up CI queue, remote task cache, release gating, and Dependabot](/quest/m0/ci-queue-and-release-speed.md) - removes `doctest` and lock contention from the same CI critical path
- [Move public-API test suites to tests/*.rs and split src/lib.rs into internal modules](/quest/m1/split-lib-and-integration-tests.md) - moves public-API sharded tests into separate integration binaries for parallel compilation
- [Unlock .parallel().live() with parallel deterministic CSR construction](/quest/m1/engine-scaling/parallel-live.md) - new parallel liveness tests should follow the same sharded pattern
