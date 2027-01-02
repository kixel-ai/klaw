# [M] Scale parallel liveness throughput and cut 8-thread peak RSS overhead

## Hosts

- linux - paired Linux `bench/compare` throughput + `VmHWM` checks and `just tsan` require Linux
- x86_64 - `just tsan` requires Linux x86-64

## Goal

Eliminate the single-thread `Recording::level` copy/memory bottleneck and profile graph analysis in parallel liveness (`src/liveness/threads.rs`, `src/liveness/graph.rs`, `src/liveness/fair.rs`), lifting 8-thread 128-bit liveness scaling on 10.97M `SendCreditStreams` from `5.1×` toward `≥ 6.5×` (and improving 296k `SendCreditStreams` / 810k ABP `SF`) while cutting 8-thread peak RSS overhead from `+47%` (`60.5 → 89.2 B/state`) down toward `≤ +15%`.

## Plan

- Decided 2027-01-01 (maintainer, `/quest-plan`): ✅ **Profile and redesign parallel liveness level recording and SCC/fairness hot paths to close the throughput and RSS gap with parallel safety** — in `bench/compare/README.md`, 8-thread 128-bit safety scales `8.2×` (`1.53M → 12.63M/s`), whereas 8-thread 128-bit liveness scales only `5.1×` on 10.97M states (`1.04M → 5.33M/s`) with a `+47%` peak RSS jump (`60.5 → 89.2 B/state`), `2.5×` on 296k `SendCreditStreams`, and `2.75×` on 810k ABP (`SF`) (rejected: accepting a permanent 2× throughput / +47% RSS penalty on parallel liveness).
- **1. Profile before editing (`src/liveness/threads.rs`, `src/liveness/recall.rs`, `src/liveness/fair.rs`, `src/liveness/graph.rs`):**
  - Measure phase breakdown (BFS exploration vs `Recording::level` barrier copy vs `StateGraph` analysis / Tarjan SCC / fairness pruning) on 10.97M `SendCreditStreams` (`WF`), 296k `SendCreditStreams` (`WF`), and 810k ABP (`SF`) on 1 and 8 threads, plus peak heap breakdown (`Massif` / counting allocator).
  - **Measure parallel-only `visited` key retention FIRST:** after BFS, the serial path reduces `visited` to a 16-byte digest (`src/liveness.rs:1095-1096`), whereas the parallel path keeps a 24-byte `([u64; 2], Number)` per state through the entire analysis (`src/liveness/recall.rs:257-267`) — accounting for 24 B/state of the 28.7 B/state (`89.2 - 60.5`) RSS gap!
- **2. Eliminate parallel `visited` bloat and `Recording::level` serialization/double-buffering (`rattle/klaw_core/src/{graph,recall,store}.rt`, `src/liveness/threads.rs`, `rattle/klaw/src/liveness/threads.rt`):**
  - Do NOT drop `visited` without a sound replacement for `recall_shared` (serial digest replay cannot reproduce parallel tie-breaking, per `src/liveness/recall.rs:226-227`): replace the 24-byte per-state retention during analysis with a compact or on-demand recall strategy (e.g., reconstructing lasso states directly from `nodes` parent links when no reduction/quotient key lookup is needed, or storing only what failing-path recall requires — zero 24 B/state overhead on passing checks!).
  - Replace `Recording::level`'s single-thread copy (`src/liveness/threads.rs:274-319`, which locks `shared` and all worker `Batch`es on one thread and serially copies `Batch.edges: Vec<(Number, u32)>` = 12 B/edge while keeping all batches and `StateGraph` live simultaneously) with parallel level finalization or compact chunked edge/mark segments (prefix-sum offsets, parallel target resolution, tighter per-edge scratch representation, and tight scratch reuse) while strictly preserving unwind/poison safety and deterministic `StateGraph` equivalence.
- **3. Optimize liveness analysis hot paths (`rattle/klaw_core/src/{fair,store}.rt`, `src/liveness/flood.rs`):**
  - Based on the Step 1 phase profile, target whichever analysis phase dominates 8-thread wall time on `SendCreditStreams` (10.97M `WF`) and `abp` (810k `SF`) — e.g., parallelizing independent component/reachability passes (`src/liveness/flood.rs`) or eliminating redundant `StateGraph` allocations.
- **4. Verification:**
  - Verify exact verdict, shortest-stem lasso, and `LassoFairness` parity against brute-force, `tests/tlc_oracle.rs`, `src/liveness/test/threads.rs`, and `just fuzz-smoke`.
  - Tighten `tests/memory_budget.rs` (`WF`, `SF`, `WF fp`, `SF fp`) ceilings to lock in the peak memory savings.
  - Run `just fix`, `nix develop --command quest gate just ci`, `just verify --full` (triggers `just miri` and `just tsan`), and paired Linux `bench/compare` runs on `credit-streams`, `credit-four`, and `abp` (1 and 8 threads) reporting throughput, scaling ratio, `VmHWM`, and `B/state`.

## Required

- [extract-klaw-core-graph-and-liveness-mir2rs.md](/quest/m10/extract-klaw-core-graph-and-liveness-mir2rs.md) - extracts `StateGraph`/liveness analysis into shared `rattle/klaw_core` so parallel liveness optimizations are implemented once in Rattle and benefit both Rattle and `mir2rs`

## Related

- [rattle-klaw-parallel-bfs-and-liveness.md](/quest/m11/rattle-klaw-parallel-bfs-and-liveness.md) - implements parallel liveness in native-Rattle `rattle/klaw`
