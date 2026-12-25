# [L] Persistent worker pool and owner-partitioned (BSP) parallel BFS

## Goal

Eliminate per-level thread spawns, `Shared::admitted` cache-line false sharing, and per-transition `Mutex` contention in parallel BFS so multi-core searches scale cleanly across 16-64 cores without regressing on narrow or deep models, preserving exact level-synchronous safety semantics.

## Plan

Settled design choices:

- **Concurrency architecture**: ✅ Persistent scoped worker pool + owner-partitioned (BSP) shards with L2-sized per-owner routing bins and software-prefetched batch lookups, handling `Wide`, `Exact`, and future parallel `live()` uniformly with zero `Mutex` and zero `unsafe` lock-free resizing (rejected: lock-free atomic open-addressing 128-bit table for `Wide` only, which adds `unsafe` slot resizing and leaves `Exact` locked; keeping `Mutex` shards).

Measured baseline on Neoverse-V3 64-core (`--release`):
- `Grid 100^3` (1M states, depth 297): serial `0.141 s` vs `threads=1` `0.213 s` (`0.66x`), `threads=8` `0.151 s` (`0.93x`), `threads=64` `0.229 s` (`0.61x`).
- `Grid 200^3` (8M states, >96 MiB L3): peaks at `threads=8` (`2.01x`), then regresses to `1.35x` at 64 threads (2.1% parallel efficiency).
- `Grid 20x20x600` (depth 637, `queue=400`): 2-32 threads run `2.4x-2.8x` slower than serial.
- `Abp<2,4>` (810k states, 12.74M steps, 93.6% duplicate transitions): flatlines at `3.40x` on 32 threads and regresses to `3.36x` on 64 threads (5.2% efficiency).

Root causes in current code: (1) `thread::scope` spawns and joins OS threads on every level (`src/parallel.rs:214`), trashing `Scratch` and allocator caches; (2) `self.admitted.fetch_add(1)` (`src/parallel.rs:312`) hammers one global cache line on every new state even when `bounds.states` is `None`, sharing that cache line with `stop`, `seen`, `bounds`, `rules`, and `canonical` (`src/parallel.rs:129-139`); (3) `Seen::insert` (`src/matching.rs:224`) takes a `Mutex` on every transition, turning 70-94% read-only duplicate hits into exclusive cache-line writes.

### Implementation

1. **Persistent scoped worker pool**:
   - Spawn `threads` workers once per `parallel::pass` inside a single outer `thread::scope`, reusing each worker's `Scratch` (`events`, `out`, `next`, routing bins) across all BFS levels.
   - Synchronize levels with a lightweight spin-then-park barrier (`Condvar` / atomic epoch) that activates only `active = (level.len / spread).clamp(1, threads)` workers per level without spawning or joining OS threads.
   - Preserve panic capture and propagation: a panicking worker sets `stop`, signals the barrier so peers exit cleanly, and surfaces the first thread's panic payload to the caller as `parallel.rs` does today.
2. **Eliminate `Shared::admitted` contention and false sharing**:
   - Separate read-mostly search config (`bounds`, `rules`, `goal`, `canonical`) onto cache-line-aligned storage apart from mutable atomics (`#[repr(align(64))] stop`).
   - Track admissions in per-worker local counters summed at level end when `bounds.states.is_none()`. When `bounds.states` is set, reserve chunks (e.g. 64 IDs per atomic fetch) on a dedicated cache-line-padded counter and enforce the exact bound cleanly within the stopping level.
3. **Dynamic active-worker owner-partitioned (BSP) shards + batched software prefetching**:
   - Store the `SHARDS` tables in a coordinator-owned slice (`Box<[Shard]>`). At each level barrier, once `active = (level.len / spread).clamp(1, threads)` is chosen for level `d`, partition **all `SHARDS`** disjointly across the `active` workers (`worker i in 0..active` receives exclusive access to `&mut shards[i*S/active .. (i+1)*S/active]` for the duration of level `d`, synchronized by the barrier's `Release`/`Acquire` handoff — zero `Mutex` during expansion, and parked workers own zero shards!).
   - When `active == 1` (narrow/tiny levels), worker 0 owns all `SHARDS` directly and probes inline with zero bin routing or barrier chatter.
   - When `active > 1`, run each level in cache-bounded micro-batches so routing memory stays small (a few KiB per active worker pair):
     - **Expand subphase**: each active worker expands claimed states (checking `transition`, `quiet`, `goal`), computes `probe` (and `canonical` key), and pushes candidate `(probe, state)` into the bin for `active_owner(shard(probe))` (or probes directly if `active_owner == self`).
     - **Dedup/admit subphase**: each active worker drains all incoming bins targeting its level-`d` shard slice, issuing software prefetches (`core::hint` / portable prefetch ahead by 8-16 slots) before inserting into its exclusively owned shard tables, runs `invariant()` on newly admitted states, and appends admitted states to its local `next` level batch.
   - Keep `Pass::Done` / `Pass::Stopped` level-synchronous semantics identical so existing replay (`check_parallel`, `find_parallel`, `coverage`) continues to pass unchanged until `/quest/m1/engine-scaling/parallel-traces.md` lands.

### Verification

- Existing parallel tests (`src/lib.rs`, `src/oracle.rs` safety oracle with `spread = 1`, `canonical`, `exact`, bounds, and panics) pass with identical verdicts, traces, and counts.
- Controlled A/B benchmarks via `quest gate` across `1, 2, 4, 8, 16, 32, 64` threads on `Grid`, deep narrow `Grid`, `Abp<2,4>`, and `bench/state-matching` (`credit-streams`, `credit-four`), verifying multi-core scaling and zero regression on narrow/deep graphs.
- `just ci`.

Public API: none. Wire: none.

## Related

- [Compact quotiented Wide visited table and dense-arena Exact index](/quest/m1/engine-scaling/compact-visited.md) - swaps the per-shard table backing these owner-partitioned shards
- [Single-pass deterministic trace and witness capture for .cover(), .find(), and .parallel()](/quest/m1/engine-scaling/parallel-traces.md) - builds single-pass deterministic parent tracking on this BSP engine
- [Unlock .parallel().live() with parallel deterministic CSR construction and Parallel marker rename](/quest/m1/engine-scaling/parallel-live.md) - reuses this persistent BSP pool for liveness graph construction
