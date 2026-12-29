# [M] Recover parallel liveness throughput and fingerprint memory after PR #209

## Goal

Eliminate the 20–28% 8-thread `SendCreditStreams ×4` and 9–21% `SendCreditStreams` parallel liveness slowdowns and the 24 B/state retained fingerprint memory during analysis introduced by [PR #209](https://github.com/kixel-ai/klaw/pull/209), without changing public APIs or sacrificing soundness.

## Plan

- Decided 2026-12-29 (maintainer, `/quest-plan`): ✅ **Plan parallel liveness perf/RAM fixes (PR #209) as a non-breaking follow-up quest in `m5` after `0.10.0`** — builds on PR #209's `-1,852 LOC` single-pass architecture while closing its verified 20–28% regression on the headline MoQ benchmark without delaying `0.10.0` (rejected: block release on these optimizations; skip the perf follow-up).
- Profile and fix the verified hot-path and memory bottlenecks introduced in `src/parallel.rs`, `src/liveness/threads.rs`, `src/liveness/recall.rs`, and `src/matching.rs`:
  1. **Eliminate per-state `Rc::new(state)` heap allocation** (`src/parallel.rs:900-905`): on `SendCreditStreams ×4`, `Rc::new(state)` performs ~10.97M heap allocations/frees per run whenever `G::LINKS && (K::Note::NUMBERED || turn.steps) && turn.active > 1`. Keep expanded source states in a worker-local `Vec<M>` arena for the current bin batch (indexing by `u32` from `bin.from` and reclaiming into `spares` when bins drain) instead of allocating one `Rc` per state.
  2. **Move `state.invariant()` out of the visited-shard mutex lock** (`src/parallel.rs:585-605`): currently `Bin::look_up` calls `shared.keeps(state, ...)` (running `Machine::invariant`) while holding `stations[part].visited`, serializing concurrent workers on the same shard. Keep the critical section to table insertion + admission accounting, and run `invariant()` outside the shard lock (preserving the `shared.invalid` guard so no edge into an invariant-violating state is committed).
  3. **Parallelize barrier work** (`src/parallel.rs:371-377`): resolve `visited.resolve(before, &offsets)` across active stations in parallel rather than serially on thread 0, and profile `Recording::level` (`src/liveness/threads.rs:286-332`) to see whether edge/mark appending needs optimization or stays <5% of wall time.
  4. **Compile `Numbered<Wide>` table operations out of line** (`src/matching.rs:344-366`): mirror `wide::note`/`wide::find` with `#[inline(never)]` non-generic helpers so dev builds optimize parallel fingerprint liveness inside `klaw`.
  5. **Cut parallel `fingerprint()` analysis peak RSS** (`src/liveness/threads.rs:55-65`, `src/liveness/recall.rs:230-255`): currently `visited: Vec<Vec<([u64; 2], Number)>>` retains 24 B/state (~263 MiB at 10.97M states, including the dead resolved `worker: u32` field) across `analyze`, `Levels::new`, `Reverse::new`, and `Tarjan`. Compact to `(Key, u32)` or free fingerprints before analysis (re-deriving only on violation if needed, or keeping only when `Exact` / dropping on `Wide` when a cheap deterministic recall path exists) — gate the exact recall design on measured peak RSS vs replay cost.
  6. **Check the 7–8% serial `abp` slowdown** observed in PR #209 (`2056ms -> 2199ms` exact, `1667ms -> 1803ms` fingerprint) and fix if it reproduces on paired Linux runs.
- Measure before/after on Linux with paired fresh-process `bench/compare` runs (`SendCreditLive`, `SendCreditStreams`, `SendCreditStreams ×4`, `abp`, exact and fingerprint, 1T and 8T, single NUMA node), targeting recovery of the PR #209 8T `SendCreditStreams` / `×4` regressions and lower 8T fingerprint peak RSS.
- Verify soundness with `nix develop --command quest gate just ci` and `just tlc-oracle`.

## Related

- [/quest/m5/refresh-x86-benchmarks.md](/quest/m5/refresh-x86-benchmarks.md) - refreshes published benchmark tables and charts once these optimizations land
