# [M] Single-pass parallel liveness recording without gather duplication

## Goal

Move parallel `Checker::live()` and `Checker::properties()` onto the unified single-pass parallel BFS engine, eliminating `Writer::settle` double-stepping and `gather.rs` duplicate-graph peak RAM, and deleting `src/parallel/record.rs` and `src/liveness/gather.rs`.

## Plan

- ✅ **Cross-thread determinism contract** (maintainer, 2026-12-28): Drop array-for-array `StateGraph` numbering and cross-thread tie-breaking identity within a level while preserving identical verdicts, reachable state counts, shortest-stem fair lassos, and shortest traces for `recoverable`, deadline, and past-time properties (rejected: canonicalize on failure; keep strict 1-thread tie-breaking).
- Record liveness/property state marks, `Fair::fairness` classes, and `steps_settle` predicates inline during `Expand` once a successor passes `invariant()` and bounds—eliminating `Writer::settle()`'s second `state.events()` + `Taken::new()` pass on every non-stuttering edge (`src/liveness/threads.rs`).
- Assign **dense, depth-ordered** node IDs (`0..N`, monotonically non-decreasing with BFS depth, free order within each level) via a simple `O(threads)` prefix sum at the end of each level rather than using sparse/cross-level `Mint` IDs or `Deal`/`Place` sorting:
  - Targets in already-numbered levels (`<= depth`) already carry their final dense ID; newly admitted level-`depth + 1` targets resolve via their worker's level offset (`O(1)` per edge, with zero `Deal`/`Place` sort, zero `part.places` table, and zero unused ID gaps).
  - Keeping dense, depth-ordered indices preserves the exact assumptions of `Levels::new`/`depth` (`src/liveness/lasso.rs`), `recover::wedged`, `deadline::missed`, `past::broken`, and `fair::split` unchanged—guaranteeing shortest traces for all graph properties as well as shortest-stem lassos—without keeping per-worker `StateGraph` copies to merge in `src/liveness/gather.rs`.
- Keep class registration thread-safe with per-worker caches backed by a shared class table; enforce consistent weak/strong class strength and fail loud on disagreement.
- Simplify `src/liveness/recall.rs` so `Exact` and `Wide` parallel recall work directly against the level-dense node IDs without `Stamps`/`record_in` plumbing.
- Delete `src/parallel/record.rs`, `src/parallel/record/test.rs`, and `src/liveness/gather.rs`.
- Measure before/after on Linux with `bench/compare` (`SendCreditLive`, `SendCreditStreams`, `SendCreditStreams` 4-group, and `abp`): target ≥3× 8-thread liveness speedup on `SendCreditStreams` (up from 1.1×), eliminate the 8-thread slowdown on `SendCreditLive` (0.035 s vs 0.023 s on 1T), and cut 8-thread liveness peak RSS from 2–3× toward ~1.2–1.3× of 1T.
- Verify soundness with `nix develop --command quest gate just ci`, including brute-force graph oracle tests and TLC differential tests (`tests/tlc_oracle.rs`) across 1 and N threads, exact and `.fingerprint()`, and `.quotient()`, asserting shortest trace lengths for `recoverable`, deadline, past-time, and liveness properties.

## Required

- [/quest/m2/unified-parallel-bfs.md](/quest/m2/unified-parallel-bfs.md) - provides the unified single-pass parallel BFS engine

## Related

- [/quest/m2/parallel-sf-scc.md](/quest/m2/parallel-sf-scc.md) - profiles remaining `abp` SCC time once parallel recording overhead is gone
- [/quest/m2/consolidate-visited-tables.md](/quest/m2/consolidate-visited-tables.md) - unifies the numbered visited tables used here
