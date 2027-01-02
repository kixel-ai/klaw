# [M] Scale parallel liveness and graph analysis to hardware limits and eliminate 24 B/state recall waste

## Hosts

- linux - paired Linux `bench/compare` throughput + `VmHWM` checks, `perf` profiling, and `just tsan` require Linux
- x86_64 - `just tsan` and 1..24-core profiling require Linux x86-64

## Goal

Eliminate the root-cause serialization, per-level OS thread spawns, and 24 B/state memory waste across parallel liveness recording and graph analysis (`src/liveness/{threads,recall,fair,flood,recover,deadline,lasso}.rs`, `src/chunks.rs`, `src/parallel.rs`), lifting 8-thread 128-bit liveness scaling on 10.97M `SendCreditStreams` (`WF`) from `5.1×` toward `≥ 7×` (within `≤ 1.3×` of safety throughput) and 810k `abp` (`SF`) from `2.75×` toward `≥ 5×`, scaling cleanly to 16–24 cores, while cutting 8-thread peak RSS overhead from `+47%` (`60.5 → 89.2 B/state`) down to `≤ +10%` (and cutting `abp` `SF` peak RSS from `156.5 B/state` toward `≤ 95 B/state`).

Non-goals: changing the 128-bit visited-table bucket layout (owned by [cache-line-batched-128-bit-visited-table.md](/quest/m8/cache-line-batched-128-bit-visited-table.md)); migrating `src/liveness/` to Rattle (owned by [extract-klaw-core-graph-and-liveness-mir2rs.md](/quest/m10/extract-klaw-core-graph-and-liveness-mir2rs.md), which will extract this already-fast, zero-`recall::Shared` engine once `snek#978` clears).

## Plan

- Decided 2027-01-01 (maintainer, `/quest-plan`): ✅ **Unblock parallel liveness & graph-analysis physics fixes now in Rust ahead of `m10` `klaw_core` extraction, targeting all five verified root causes: 24 B/state `recall::Shared`, single-threaded `Recording::level` + extra `resolve` barrier, per-level OS thread spawns in `flood.rs`/`chunks::collect`, CAS loops in `peel`, and single-threaded `Tarjan`/`ends`/`Tally`/`Reverse`** — in `bench/compare/README.md`, 8-thread liveness lags safety by `2.37×` (`5.33M` vs `12.63M/s`) with a `+47%` RSS jump (`60.5 → 89.2 B/state` on `credit-four`) and only `2.75×` scaling on `abp` (`SF`); fixing these root causes before `m10` means `rattle/klaw_core` extracts the clean, fast engine in one pass (rejected: waiting on `snek#978` and porting the slow 24 B/state design first; settling for `6.5×` on 8 cores while leaving `flood.rs` spawning fresh OS threads per level and `abp` single-threaded).
- **1. Profile exact phase & heap breakdown first (`credit-four` WF, `credit-streams` WF, `abp` SF on 1, 8, and 24 threads):**
  - Measure wall time for each phase: BFS exploration vs `Recording::level` barrier copy vs `resolve` barrier vs `peel` vs `Split::ends`/`number` vs `Tarjan`/`Tally` vs `Reverse`/`wedged`, plus exact peak heap breakdown per structure (`Visited<Number>`, `recall::Shared`, `Batch`, `StateGraph`, `Groups`, `Tarjan`, `Reverse`).
- **2. Eliminate `recall::Shared`'s 24 B/state retention (`src/liveness/recall.rs`, `src/liveness/threads.rs`, `src/liveness.rs`):**
  - Parallel liveness currently retains `Vec<Vec<(Fingerprint, Number)>>` = **24 B/state** (263 MiB on `credit-four`) across the entire analysis even on passing runs, solely to check determinism during counterexample lasso replay.
  - Free the visited tables completely before graph analysis on **both** serial and parallel paths (**0 B/state** on passing runs!):
    - Verify what `broken()` / `replay` actually requires of `recall`: replaying the counterexample stem + cycle directly from `init` via `nodes` parent links checks exact state/key agreement along the witness and cycle closure without storing 24 B/state for all `N` states; pair with a constant-size 128-bit order-independent multiset digest (or on-failure replay verification) if needed to keep every determinism/non-determinism test passing loudly!
- **3. Parallelize `Recording::level` and eliminate the second `resolve` barrier (`src/liveness/threads.rs`, `src/parallel.rs`, `src/liveness/graph.rs`):**
  - Replace `Recording::level`'s single-threaded mutex-locked copy (`src/liveness/threads.rs:274-319`, which copies all 35.2M `Batch.edges` = 12 B/edge on 1 thread while holding all worker `Batch`es and `StateGraph` live simultaneously) with parallel level commit: compute per-worker state & edge prefix sums, pre-size/append level chunks in parallel, resolve edge targets in parallel, and reuse/shrink oversized level scratch buffers cleanly.
  - Eliminate or fold `src/parallel.rs`'s extra full-crew `resolve` pass over all 1024 shards every level where profiling shows it adds measurable barrier/scan latency.
- **4. Eliminate per-level OS thread spawns in `src/liveness/flood.rs` & `src/chunks.rs` (`collect`) and CAS loops in `peel`:**
  - Replace `flood()`'s per-level `thread::scope` → `scope.spawn` + serial `next.concat()` (`src/liveness/flood.rs:25-35`, `src/chunks.rs:84-108`) with a persistent reusable `Crew` worker pool and chunked/pre-sized frontier handoff, cutting barrier latency from ~50 µs OS thread spawns down to ~1–2 µs!
  - In `src/liveness/fair.rs:95` (`peel`), when `graph.to.len() < STUCK as usize` (99.9999% of graphs — saturation is mathematically impossible!), use a single `count.fetch_add(1, Relaxed)` instead of a `load` + `compare_exchange_weak` loop on every edge (keeping the saturating CAS fallback only when total edges `≥ STUCK`).
- **5. Parallelize and compact graph-analysis hot paths (`src/liveness/{fair,recover,deadline,lasso}.rs`):**
  - Driven by the Step 1 profile on `credit-four` (`WF`) and `abp` (`SF`):
    - Parallelize `Split::ends` (reverse peeling / parallel trimming) and `Split::number`, and parallelize independent SCC `Tally` + strong-fairness component splitting in `fair.rs` (directly addressing `abp`'s 20-SCC `SF` bottleneck!).
    - In `src/liveness/recover.rs`: replace `Reverse::offsets: Vec<usize>` (8 B/state) with 4-byte `Offsets` + parallel `Reverse::new` construction, and replace `wedged`'s `Vec<bool>` (1 B/state) with a 1-bit bitset + parallel backward flood!
- **6. Verification:**
  - Prove exact verdict, shortest-stem lasso, `LassoFairness`, and non-determinism detection parity against brute-force, `tests/tlc_oracle.rs`, `src/liveness/test/*`, and `just fuzz-smoke`.
  - Tighten `tests/memory_budget.rs` (`serial liveness`, `properties`, `WF`, `SF`, `heap liveness`) ceilings to lock in the peak memory wins.
  - Run `just fix`, `nix develop --command quest gate just ci`, `just verify --full` (including `just miri` and `just tsan`), and paired Linux `bench/compare` runs on `credit-streams`, `credit-four`, and `abp` (1, 8, and up to host cores) reporting phase breakdown, throughput, scaling ratio, `VmHWM`, and `B/state`.

## Related

- [cache-line-batched-128-bit-visited-table.md](/quest/m8/cache-line-batched-128-bit-visited-table.md) - compacts `Dense` numbered visited storage from 24 B to 20 B and speeds up BFS visited lookups
- [extract-klaw-core-graph-and-liveness-mir2rs.md](/quest/m10/extract-klaw-core-graph-and-liveness-mir2rs.md) - extracts these already-optimized `StateGraph` and liveness analysis algorithms into shared `rattle/klaw_core`
- [rattle-klaw-parallel-bfs-and-liveness.md](/quest/m11/rattle-klaw-parallel-bfs-and-liveness.md) - implements parallel liveness in native-Rattle `rattle/klaw`
