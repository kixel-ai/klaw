# [S] Add deterministic allocation/RSS regression gate and nightly perf tracking

## Goal

Prevent silent throughput and memory regressions like [PR #209](https://github.com/kixel-ai/klaw/pull/209)'s 20–28% 8-thread liveness slowdown and +24 B/state retained fingerprint memory bloat by adding deterministic allocation/byte-budget tests to `tier = "gate"` and automated nightly `bench/compare` RSS/throughput tracking.

## Plan

- Decided 2026-12-29 (maintainer, `/quest-plan`): ✅ **Add allocation/memory-budget regression tests in `gate` plus automated nightly `bench/compare` throughput/RSS tracking** — allocation counts and peak live bytes via a counting `GlobalAlloc` catch accidental per-state heap allocations immediately on PRs (strictly deterministic on serial runs, with tight atomic-counter ceilings on parallel runs) while nightly tracks real wall-clock throughput and `VmHWM` peak RSS (rejected: rely only on manual periodic `bench/compare` reruns).
- Allocation & peak-live-bytes gate tests (`tests/memory_budget.rs`):
  - Note: `tests/trace.rs`'s `Counting` `GlobalAlloc` uses `thread_local!` counters and misses worker-thread allocations; implement `tests/memory_budget.rs` with atomic global counters (`AtomicUsize`) and serialized test execution (one driver test or `Mutex`-guarded) so both serial and parallel worker-thread allocations are counted accurately.
  - Measure total allocation count and peak live bytes per state on representative safety, fingerprint, parallel liveness (`WF` and `SF`), quotient, and `History` workloads.
  - Enforce tight grounded upper bounds: exact allocation budgets on serial runs, and amortized sublinear allocation ceilings well below 1 allocation per state (e.g., `allocs / distinct < 0.05` in steady state so per-state `Rc::new(state)` regressions fail immediately) plus bounded bytes/state for exact and 128-bit fingerprint liveness.
- Automated nightly benchmark regression tracking (`quest.toml` `nightly` + `.github/workflows/nightly.yml`):
  - Add a `bench-regress` nightly task + dedicated matrix job (adding `--skip bench-regress` to the `rust` matrix arm in `.github/workflows/nightly.yml` so it never duplicates inside `rust`) running `bench/compare` (`--skip-tlc`, release build on `ubuntu-latest`) on `SendCreditLive`, `SendCreditStreams`, `abp`, and `async-sem`, comparing peak RSS and throughput against pinned tolerances in `bench/compare/` and uploading CSV/JSON summary artifacts.
  - Fail loudly on sustained peak RSS regressions (>15% over baseline) while keeping wall-clock noise tolerances realistic for hosted runners.
- Verify with `nix develop --command quest gate just ci`.

## Required

- [/quest/m5/optimize-parallel-liveness-recording.md](/quest/m5/optimize-parallel-liveness-recording.md) - eliminates PR #209's per-state `Rc::new(state)` and 24 B/state retained fingerprint overhead before enforcing tight parallel liveness allocation and memory budgets

## Related

- [/quest/m5/refresh-x86-benchmarks.md](/quest/m5/refresh-x86-benchmarks.md) - refreshes the published x86-64 baseline tables and charts
