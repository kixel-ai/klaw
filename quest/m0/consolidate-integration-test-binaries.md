# [S] Consolidate integration tests into a single Cargo binary

## Goal

Cut per-edit compile time, linker RAM, and `target/`/`mbx` disk footprint by merging the 14 general `tests/*.rs` integration test crates into one Cargo integration test binary while preserving 100% of test coverage, `tests/trace.rs`'s global-allocator isolation, and `nextest` per-test parallelism.

## Plan

- Consolidate the 14 general `tests/*.rs` crates (`audit.rs`, `coverage.rs`, `deadline.rs`, `history.rs`, `liveness.rs`, `panic.rs`, `past.rs`, `progress.rs`, `quotient.rs`, `recover.rs`, `safety.rs`, `step.rs`, `tasks.rs`, `walk.rs`) into one Cargo integration test crate (`tests/integration/main.rs` with one submodule per suite), eliminating 13 separate `rustc --test` + link invocations and 6× redundant compilations of `tests/common/` (baseline: 24–25 compiled units per edit, 20.16s build / 304.9 MiB stored on Queue arm64, 1m 51s / 3.8 GiB on Nightly).
- Keep the shared helper files in `tests/common/` (do not move them, so existing `#[path = "../tests/common/..."]` includes in `src/oracle.rs`, `src/tests.rs`, `src/liveness/test.rs`, and `src/history/test.rs` stay intact), and declare each distinct helper module once in `tests/integration/main.rs` via `#[path = "../common/..."]` under clear module names (`history_common` for `common/history.rs`, `liveness_common` for `common/liveness/mod.rs`, plus `shards` and `support`).
- Keep three specialized targets standalone:
  - `tests/trace.rs` (installs a `#[global_allocator]` counting allocator that must not wrap other integration tests or distort their allocation behavior).
  - `tests/tlc_oracle.rs` (invoked directly by `just tlc-oracle` via `--test tlc_oracle`).
  - `tests/site_graph.rs` (invoked directly by `site/build.py` via `--test site_graph`).
- In `quest.toml`'s `test` task, pass `--lib --tests` to `cargo nextest run --locked` and run `cargo build --locked --examples` once before executing the 6 examples so `nextest` and example compilation stay explicit and clean.
- Update file-path references to the moved `tests/*.rs` suites in `src/history/test.rs:2` and open quests (`/quest/m2/unified-parallel-bfs.md`, `/quest/m2/modular-audit.md`, `/quest/m3/incremental-history.md`, `/quest/m3/tasks-heterogeneous-and-stale-wakes.md`, and `/quest/m0/bound-ci-and-test-concurrency.md` if still open) so subsequent quests do not look for deleted top-level `tests/*.rs` targets.
- Verify with `nix develop --command quest gate just ci`, `just site-check`, and `cargo test --locked --test tlc_oracle` (non-ignored klaw half), reporting before/after compiled unit count, `test` build time, and `mbx` local bytes stored.

## Related

- [/quest/m0/bound-ci-and-test-concurrency.md](/quest/m0/bound-ci-and-test-concurrency.md) - also updates `quest.toml` and `tests/safety.rs` thread cap
