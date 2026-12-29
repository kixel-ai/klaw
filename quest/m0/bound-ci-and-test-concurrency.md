# [S] Bound CI worker parallelism, test thread oversubscription, and debuginfo bloat

## Goal

Stop a single `just ci` run from saturating every host core, contending 6× on Cargo's package cache, and emitting multi-GiB debuginfo on unconfigured/CI hosts so more concurrent agents fit on shared machines without triggering `quest gate` CPU-pressure stalls.

## Plan

- Honor `QUEST_WORKERS` in `quest.toml` across Cargo/nextest tasks (`CARGO_BUILD_JOBS`, `NEXTEST_TEST_THREADS`, `RUST_TEST_THREADS`) so concurrent agents on a shared host do not each grab full-machine parallelism and contend on `$CARGO_HOME/.package-cache` (measured: 13 `Blocking waiting for file lock on package cache` stalls in Queue run `52416711925`).
- Bound multi-threaded test oversubscription without serializing sharded tests on 4-core runners:
  - Add `[[profile.default.overrides]]` in `.config/nextest.toml` matching only the genuinely heavy multi-threaded tests by explicit name (`a_large_graph_is_one_threads`, `counts_match_one_thread_with_full_bins`, `wide_levels`), avoiding broad substring filters like `threads` that would also match trivial tests and serialize `shards!` on 4-core Nightly.
  - Cap heavy tests that currently spawn `16` threads (`src/liveness/test/threads.rs::a_large_graph_is_one_threads`, `src/parallel/test.rs::counts_match_one_thread_with_full_bins`, and `src/parallel/record/test.rs::wide_levels`) to `4`–`8` threads.
  - Replace `.parallel()` with explicit `.threads(NonZeroUsize::new(4).unwrap())` in `tests/safety.rs:480` (the 5,000-state search that actually activates full `available_parallelism()` workers); leave the tiny 2–16-state `.parallel()` builder-composition tests untouched since `src/parallel.rs` starts workers lazily and those tests verify `.parallel()` composition.
- Eliminate multi-GiB dev/test debuginfo across **all** workspaces (not just the root crate) and evaluate test runtime optimization:
  - Add `[profile.dev] debug = 0` in `Cargo.toml` **and** set `CARGO_PROFILE_DEV_DEBUG=0` in `quest.toml` (or add the profile to standalone `[workspace]` manifests `site/wasm/Cargo.toml`, `bench/check.py`, and `eval/cold-start/run.py`) so `test`, `bench-check`, `site`, and `eval-check` all avoid emitting 3.8+ GiB of debuginfo and >6 GiB of `mbx` cache traffic on `ubuntu-latest` and unconfigured hosts.
  - Measure `[profile.test.package.hashbrown] opt-level = 3` (and `[profile.test] opt-level = 1`) against compile + test CPU-seconds (currently 256s on Queue arm64 / 368s on Nightly x64 at `opt-level = 0`), keeping only what gives a net CPU and wall-time win.
- Trim wasted gate work without weakening coverage:
  - In `bench/check.py`, replace `("check", "--all-targets")` with `("check", "--lib")` before `("test", "--lib")` so the non-test library surface used by `bench/compare/main.rs` is still checked (catching `#[cfg(test)]`-only leaks) without checking the test target twice.
  - Keep `bench-check` working on an empty Cargo registry when `deny` is served from cache: run `cargo fetch --locked` in `quest.toml`'s `bench-check` only when offline resolution fails (e.g., `cargo metadata --locked --offline >/dev/null 2>&1 || cargo fetch --locked`), avoiding write-lock contention on warm hosts while still succeeding on fresh runners.
  - Keep `cpu_features = true` on `doctest` and `bench-check` (ordinary searches call `Engine::detect()`) and keep `quest-check` unscoped so root-document links stay checked.
  - Remove unused `llvm-tools` from `rust-toolchain.toml` (keep `rust-analyzer` for developer editors).
- Verify with `nix develop --command quest gate just ci` and report before/after compile time, test CPU-seconds, and `mbx` stored bytes in the PR.

## Related

- [/quest/m0/consolidate-integration-test-binaries.md](/quest/m0/consolidate-integration-test-binaries.md) - also edits `tests/` and `quest.toml`'s `test` task
- [/quest/m0/dedup-sharded-tests-and-tail.md](/quest/m0/dedup-sharded-tests-and-tail.md) - cuts the other half of test CPU time by removing 4× duplicate shard baselines
