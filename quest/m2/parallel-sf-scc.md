# [S] Profile and speed up cyclic strong-fairness SCC splitting

## Goal

Profile `Alternating bit` (`abp`) 8-thread strong-fairness liveness after single-pass parallel recording lands, and—if `src/liveness/fair.rs::split` accounts for more than 25% of remaining wall time—speed it up via per-iteration trivial-node peeling and parallel independent-SCC splitting.

## Plan

- Run `bench/compare` on `abp` (810k states, 21 Tarjan SCC passes under `SF`) with phase timing after `/quest/m2/parallel-liveness-single-pass.md` merges.
- Gate on measurement:
  - If `fair::split` is ≤25% of 8-thread `abp` liveness wall time, record the measurement in the PR and close/drop without adding complexity to `src/liveness/fair.rs`.
  - If `fair::split` is >25%, implement per-iteration sink/source peeling on `rest` after `Starved::Strong` state removal (`src/liveness/fair.rs`) and process independent SCC worklist partitions across available threads.
- Keep `fair::split` strictly sound and deterministic in component membership across thread counts; prove equivalence with brute-force graph oracle tests (`src/oracle.rs`), randomized SF/WF overlapping-fairness graphs, and `tests/tlc_oracle.rs`.
- Verify with `nix develop --command quest gate just ci` and report before/after `abp` 1T and 8T timings.

## Required

- [/quest/m2/parallel-liveness-single-pass.md](/quest/m2/parallel-liveness-single-pass.md) - removes parallel recording overhead so SCC splitting share is measured cleanly
