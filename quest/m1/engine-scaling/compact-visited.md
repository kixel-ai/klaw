# [L] Compact quotiented Wide visited table and dense-arena Exact index

## Goal

Cut default 128-bit visited-set memory from `HashTable<[u64; 2]>`'s `19.4-38.9 B/state` (including synchronized 2x doubling cliffs) to `~15.5-20.4 B/state` across all state counts with zero overflow nodes while preserving full 128-bit collision resistance, and eliminate empty-slot waste and resize rehashing in `.exact()` mode (used by 12 of 44 `moq-dev/moq` checker models), with zero API or trait-bound changes.

## Plan

Settled design choices:

- **Wide table layout**: ✅ Two-tier (primary + secondary) Cleary/Bender quotient-filter shards omitting the `s + k` shard and home-slot bits determined by the hash and storing the exact remaining `128 - (s + k)` bits plus 3 home-slot metadata bits (`occupied`, `continuation`, `shifted`) with sub-doubling `1.5x` growth steps (`~15.5-20.4 B/state` across all state counts, cutting peak doubling-cliff RAM by ~1.9x and `credit-four` visited RAM from `26 B/state` to `~15.5 B/state`) while keeping full 128-bit `n^2 / 2^129` collision safety (rejected: narrowing fingerprints to 64/96 bits; keeping `HashTable<[u64; 2]>`; chained 4-slot overflow buckets whose Poisson overflow erodes the saving).
- **Exact table layout**: ✅ Zero-API dense chunked arena (`Vec<M>` segments indexed by `u32`) paired with a compact `(hash64, state_id: u32)` index, keeping `M: Clone + Eq + Hash` unchanged (rejected: dropping `.exact()` optimization; adding a breaking `Serialize` trait bound).

Measured baseline (`--release`, isolated-process peak RSS): default 128-bit safety uses `38.3-41.9 B/state` (`Grid 8M`: `299 MiB`; `credit-four` 10.97M: `408 MiB`), driven by `HashTable<[u64; 2]>`'s 17 B/slot at 43.75%-87.5% load factor (`19.4-38.9 B/state`, peaking after all 1,024 uniform shards cross the doubling threshold together) plus `VecDeque<(M, u32)>`'s unused `u32` + padding in parentless `explore()`. `.exact()` peaks at `267.9 B/state` (6.8x default) on `Abp<2,4>` and `101.5 B/state` (2.6x) on `credit-four` because `HashTable<M>` stores `M` inline in 38-56%-empty buckets and calls `Exact::rehash` (`src/matching.rs:142`) on every stored state during shard growth.

### Implementation

1. **Quotiented compact `Wide` table (strictly non-generic over `M`)**:
   - Keep `Wide`'s table code non-generic over `M` (preserving `[profile.dev.package.klaw] opt-level = 3` optimization from `/quest/m1/wide-visited-tables.md`).
   - Keep the `SPLIT` single-table fast path for small searches so tiny searches (such as `oracle::safety_verdicts_match_tiny_graphs` and `bench/visited`) pay no shard-setup overhead.
   - Inside sharded `Wide` tables, eliminate both redundant hash bits and synchronized 2x doubling cliffs (with zero overflow nodes or bucket pointers) using **two-tier (primary + secondary) Cleary/Bender quotient-filter shards**:
     - Each quotient filter of `2^k` slots stores `128 - (s + k)` packed remainder bits plus 3 standard metadata bits per slot (`is_occupied`, `is_continuation`, `is_shifted`) in a contiguous array with no overflow heap nodes. Standard quotient-filter run tracking uniquely identifies every entry's home slot `h in 0..2^k`, so `(shard, h, remainder)` always reconstructs the exact 128-bit `[u64; 2]` digest losslessly on lookup and merge.
     - Instead of doubling a `2^k`-slot shard to `2^{k+1}` immediately at 87.5% load (which drops load to 43.75% across all 1,024 uniform shards at once), freeze the full `2^k` primary filter at 87.5% load and absorb new inserts into a `2^{k-1}` secondary quotient filter (at most 2 filter lookups per probe). Merge both filters into a single `2^{k+1}` primary filter only when total shard occupancy reaches `87.5%` of `1.5 * 2^k` (`1.3125 * 2^k` entries), so the merged `2^{k+1}` filter starts at `65.6%` load instead of `43.75%`.
     - Verified accounting at `credit-four` (10.97M states = `10,712` entries/shard, `s = 10`): primary `2^13 = 8,192` slots (`105` rem + `3` meta = `13.5 B/slot`) + secondary `2^12 = 4,096` slots (`106` rem + `3` meta = `13.625 B/slot`) = `166,400 B/shard` = **`15.53 B/state`** (87.2% combined load vs `26.0 B/state` in `HashTable<[u64; 2]>`). Immediately after merging into `2^14 = 16,384` slots (`13.375 B/slot`), worst-case RAM is **`20.38 B/state`** (vs `38.9 B/state` right after a `HashTable<[u64; 2]>` doubling cliff).
2. **Dense-arena `Exact` index**:
   - Store distinct `M` clones densely in fixed-size chunked arena blocks (`Vec<Box<[MaybeUninit<M>]>>` or `Vec<Vec<M>>` with fixed chunk capacity, never moving existing elements) addressed by `u32` IDs.
   - Index each shard with a compact `HashTable<(u64, u32)>` (or parallel arrays) storing `(hash64, state_id)`:
     - Table growth never moves `M` and never recomputes `M::hash` (`rehash` reads the stored `u64`).
     - Lookups compare the 64-bit hash before touching the arena, eliminating cache-line chases and `M::eq` calls on non-matching probes while still calling `M::eq` on every hash match (preserving exact `Eq` semantics, including `Colliding` unequal states with identical hash input).
3. **Parentless serial frontier trim**:
   - In `explore()` (`src/lib.rs:1434`), avoid storing a redundant `u32` state index alongside `M` in the BFS queue when `tree = ()` (parentless `check()`), tracking the current level boundary with a `level_remaining: usize` counter instead.

### Verification

- Unit tests covering quotient reconstruction across resizes/overflows, `Exact` collision chains (`Colliding`), exact vs 128-bit equivalence, and the full differential oracle (`src/oracle.rs`, `src/matching/test.rs`).
- Controlled A/B benchmarks via `quest gate` on `bench/visited` (confirming no tiny-search regression) and `bench/state-matching` (`abp`, `credit-streams`, `credit-four`, both 128-bit and `.exact()`), verifying identical state/step counts and reduced peak RSS.
- `just ci`.

Public API: none. Wire: none.

## Related

- [De-genericize Wide 128-bit visited tables](/quest/m1/wide-visited-tables.md) - keep the new compact `Wide` table non-generic over `M` so dev `opt-level = 3` stays effective
- [Persistent worker pool and owner-partitioned (BSP) parallel BFS](/quest/m1/engine-scaling/bsp-parallel-bfs.md) - runs these shard tables under worker-owned lock-free BSP partitioning
