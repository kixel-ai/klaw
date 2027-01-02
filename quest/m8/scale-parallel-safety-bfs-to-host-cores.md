# [M] Scale parallel safety BFS to full host core count and cut frontier and lock-bouncing waste

## Hosts

- linux - 1..24-core scaling benchmarks, Linux `VmHWM` peak RSS, `perf` contention profiling, and `just tsan` require Linux
- x86_64 - `just tsan` and 24-core host scaling measurements require Linux x86-64

## Goal

Eliminate the concurrency crutches and frontier memory waste in `src/parallel.rs` and `src/parallel/crew.rs`, scaling parallel safety BFS cleanly across all host cores (1, 2, 4, 8, 16, 24 threads on the 24-core reference host) toward DDR5 random-access bandwidth limits while eliminating the multi-thread peak-RSS penalty (`49.3 → ≤ 32–34 B/state` on `credit-four`, approaching serial RSS).

Non-goals: changing the 128-bit visited-table bucket layout (owned by [cache-line-batched-128-bit-visited-table.md](/quest/m8/cache-line-batched-128-bit-visited-table.md)); parallel liveness recording and graph analysis (owned by [scale-parallel-liveness-and-graph-analysis.md](/quest/m8/scale-parallel-liveness-and-graph-analysis.md)).

## Plan

- Decided 2027-01-01 (maintainer, `/quest-plan`): ✅ **Eliminate the `O(T²)` `isqrt` throttling crutch, cross-core `Mutex<Partition>` cache-line bouncing, and unshrunk double-frontier retention in `src/parallel.rs` with empirical 1..24-core hardware-limit hillclimbing** — `src/parallel.rs:451` throttles active threads via `share.min(share.saturating_mul(16).isqrt())` solely because `T × T` bins grow quadratically; every worker locks every other worker's `Mutex<Partition>` in `Bin::look_up`, bouncing dirty visited-table cache lines across all cores; `Station.frontier[0]` and `frontier[1]` never release peak `Vec<M>` capacity after the widest level (`+10 B/state` = `+103 MiB` parallel RSS overhead on `credit-four`); and `bench/compare/run.py --scaling` stops at 8 threads on a 24-core host (rejected: accepting 8-core-only scaling and +25% parallel RSS waste).
- **1. Extend scaling harness to host core count and profile 1..24 cores (`bench/compare/run.py`, `bench/compare/models/runner.rs`):**
  - Extend `--scaling` to sweep powers of two up to available host cores plus full core count (e.g., `1, 2, 4, 8, 16, 24` on a 24-core host, keeping 1..8 columns backward-compatible for `bench/charts.py` or updating charts cleanly when regenerating).
  - Profile 1, 8, 16, and 24 threads on `credit-four` (10.97M) and `abp` (810k) measuring lock wait time, L3/inter-core cache-line transfers (`c2c` / `LLC-store-misses`), transitions/s, aggregate DRAM bandwidth (GB/s), and peak frontier + bin + visited RSS.
- **2. Eliminate cross-core visited-table mutex bouncing & `O(T²)` bin crutch (`src/parallel.rs`, `src/parallel/crew.rs`):**
  - Benchmark and hillclimb the concrete concurrency architectures head-to-head on 1, 8, 16, and 24 cores in a throwaway worktree, keeping only the measured winner:
    - **Owner-computes partitioned bin handoff**: each worker exclusively owns its shard range (zero `Mutex` on visited tables, zero cross-core dirty cache-line bouncing of visited buckets!), receiving compact outgoing batches from peers via lock-free / per-owner MPSC bin rings and draining its own incoming bins interleaved with local expansion — eliminating `O(T²)` full-state bin retention by handing off compact `(Fingerprint, source/event)` or batched slabs.
    - **Fine-grained shard locking / lock-free 128-bit table**: compare against owner-computes on 8, 16, and 24 cores (especially on `credit-four` vs high-contention small-frontier models like `credit-live` and `abp`).
  - Remove or recalibrate arbitrary constants (`active()`'s `isqrt(16 * share)` cap, `BIN`, `AHEAD`, `SPREAD`, `SPINS`) from measured wakeup latency, L1/L2 capacity, and LFB count so narrow levels still avoid wakeup overhead while wide levels scale cleanly to 24+ cores.
- **3. Reclaim BFS frontier memory across levels (`src/parallel.rs`):**
  - Replace persistent peak-sized `Station.frontier: [Mutex<Vec<M>>; 2]` with chunked/slab frontiers (`Chunks<M>` or fixed-size slabs of e.g. 256–1024 states) that free or recycle drained slabs immediately as workers claim states from level `d` while populating level `d + 1` — cutting peak frontier memory from `2 × W_peak` down toward `~1 × W_peak` and shrinking idle worker bin/spare pools after wide levels finish.
  - Ensure `Station.frontier` claiming has zero lock contention at 24 cores (e.g., popping whole chunks/slabs under a brief lock or atomic chunk index rather than draining vectors element-by-element).
- **4. Unwind safety, concurrency proofs, and verification:**
  - Audit every atomic ordering, lock acquisition, and panic unwind path (no partial mutation before fallible user `Clone`/`Hash`/`Eq`, clean `Crew` shutdown and `Restart` on panic/bound/stop).
  - Verify exact serial-vs-parallel parity on `src/parallel/test/*` (including `Parallel { threads, spread: 1 }` unit tests and wide-level integration tests), `tests/tlc_oracle.rs`, `just fuzz-smoke`, `just miri` (including all 16 wakeup preemption seeds!), and `just tsan`.
  - Tighten `tests/memory_budget.rs` (`parallel safety`, `parallel witness`) caps to lock in the peak memory and allocation savings.
  - Run `just fix`, `nix develop --command quest gate just ci`, and paired Linux `bench/compare` + 1..24-core `--scaling` runs reporting throughput, scaling efficiency, DRAM GB/s, `VmHWM`, and `B/state`.

## Required

- [cache-line-batched-128-bit-visited-table.md](/quest/m8/cache-line-batched-128-bit-visited-table.md) - establishes the 1-cache-line batched visited table so 1..24-core concurrency and contention measurements target the real DRAM bottleneck rather than `hashbrown` stalls

## Related

- [rattle-klaw-parallel-bfs-and-liveness.md](/quest/m11/rattle-klaw-parallel-bfs-and-liveness.md) - carries the winning parallel BFS architecture into native-Rattle `rattle/klaw`
