# [L] Cut liveness memory and Tarjan work via single-probe indexing, post-BFS index drop, compact CSR, acyclic trimming, and shared SCCs

## Goal

Cut `.live()` peak memory across both sparse and dense graphs (grounded by layout floors: ~2x-2.5x lower on sparse 3-edge/state graphs like `credit-four`, from `141 B/state` toward `~55-65 B/state`, and ~2x lower on dense 16-edge/state graphs like `Abp<2,4>`, from `237 B/state` toward `~115-125 B/state`) and eliminate redundant hash probes, acyclic Tarjan overhead, and repeated per-property SCC passes across all 23 `.live()` models in `moq-dev/moq`, with zero API or semantic changes.

## Plan

Settled design choices:

- **Index lifetime & replay**: ✅ Shard `Graph::index` and eliminate the second hash probe per edge. In default 128-bit `Wide` mode, drop `Graph::index` immediately after BFS before `lasso()` allocates `dist`/`via`/`Tarjan`, preserving nondeterminism detection on the rare violation path via a 16-byte rolling `(index, probe128)` `search_digest` verified in a violation-only replay BFS (matching `Wide`'s `n^2 / 2^129` contract and `check()`'s violation-only replay). In `.exact()` mode (where a custom `Hash` may intentionally collide), retain the dense `Vec<M>` state arena indexed by `u32` across `lasso()` (dropping only the hash lookup table) so `Graph::replay` verifies `lasso.start` and every hop `to` directly by exact `Eq` against the Pass-1 recorded states (rejected: keeping `Wide`'s `Graph::index` resident during `lasso()`; relying on a hash digest in `.exact()` mode).
- **Graph & SCC layout**: ✅ Compact `Fair` CSR (split 4 B `to` + adaptive class store, `u32` `offsets` under 2^32 edges, bitpacked `marks`/`steps`), 4 B sentinel arrays in `lasso()`/`Tarjan`, degree-0 acyclic pre-trimming, and shared fair-SCC decomposition across properties (rejected: leaving `Option<u32>` / `Edge` / per-property Tarjan intact).

Measured baseline (`--release`) and layout floor accounting:
- `credit-four` (10.97M states, 35.2M edges = 3.21 edges/state, 1 universal class): liveness peaks at `1,476.2 MB` (`141.1 B/st`, 3.6x safety) — `Graph::index` unsharded `HashTable<([u64; 2], u32)>` is `400 MiB` (`600 MiB` resize spike) kept alive through `lasso()`, `edges: Vec<Edge>` doubles to `512 MiB` (half storing constant `Some(Class(1))`), `offsets` + `nodes` = `256 MiB`, and `lasso()`/`Tarjan` allocate `~500 MiB`. Planned floor: `~55-65 B/st` during BFS (`to` 12.8 + `classes` 0 + `offsets` 4 + `nodes` 8 + sharded index ~25 + frontier ~10) and `~45-50 B/st` during `lasso()` after dropping index & frontier.
- `Abp<2,4>` (810k states, 12.74M edges = 15.73 edges/state, 8 classes): liveness peaks at `187.6 MiB` (`237.2 B/st`, 6.0x safety); adding 3 trivial `Property::settles("S", |_| true)` added `+0.851 s` (+51%, `0.284 s`/property) by re-running 21 Tarjan+SF passes per property. Planned floor: `~115-125 B/st` (`to` 62.9 + 4-bit `classes` 7.9 + `offsets` 4 + `nodes` 8 + sharded index ~25 + frontier ~8 during BFS; ~111 B/st during `lasso()` after dropping index & frontier).
- Acyclic `Grid 1M`: liveness peaks at `157.7 MiB` (`161.5 B/st`, 3.85x safety) and 4 properties on `Grid 512k` took `2.64x` safety despite having zero cycles.

### Implementation

1. **Single-probe `Record::visit` (`src/lib.rs:1322`, `src/liveness.rs:290,309`)**:
   - Change `Record::visit` to return `Result<u32, u32>` (`Ok(child)` when newly inserted, `Err(existing)` when already visited) and pass `to: u32` directly into `Record::step`, cutting liveness hash-table lookups by 50% (saving 35.2M lookups on `credit-four` and 12.74M on `Abp`).
2. **Shard `Graph::index`, drop hash tables before `lasso()`, and preserve mode-exact nondeterminism checks**:
   - Back `Graph::index` with a sharded table (non-generic over `M` for `Wide` per `/quest/m1/wide-visited-tables.md`) to eliminate single-table doubling spikes.
   - **Default `Wide` (128-bit) mode**: fold each admitted `(index, probe128)` into a 16-byte rolling `search_digest: [u64; 2]` during BFS, then destructure `Graph` and `drop(index)` before allocating `depth`/`dist`/`via`/`Tarjan`. On the rare violation path where `lasso()` returns `Some(lasso)`, drop `lasso()`'s scratch arrays first so peak RAM never stacks, then run a verification BFS asserting `replay_digest == search_digest` and capturing the recorded `probe128` for the `<= |lasso|` vertices (`lasso.start` and each hop `to`) so `Graph::replay` (`src/liveness.rs:651`) checks every replayed state against Pass 1's recorded fingerprints.
   - **`.exact()` mode**: store distinct visited `M` states in a dense `Vec<M>` indexed by `u32` state ID (0..n), drop only the hash lookup table before `lasso()`, and keep the `Vec<M>` state array so `Graph::replay` checks `state == recorded[lasso.start]` and `next == recorded[to]` directly by exact `Eq` against the Pass-1 states — preserving exact nondeterminism detection even when a custom `Hash` intentionally collides, with zero second BFS.
3. **Compact `Fair` CSR & `lasso()`/`Tarjan` layout**:
   - Replace `edges: Vec<Edge>` (8 B/edge, `Vec` 2x doubling) with chunked `to: Vec<u32>` (4 B/edge, fixed-size chunks avoiding doubling cliffs) plus an adaptive class array: `0 B` when `classes <= 1` and every edge has that class, `1 bit/edge` for 1 fair class + unfair edges, `4 bits/edge` for `<= 15` classes (halving `Abp<2,4>`'s class array from 15.7 to 7.9 B/state), `u8` for `<= 255` classes, widening to `u32` only past 255 classes.
   - Store `offsets` as `u32` when `edges.len() <= u32::MAX` (4 B/state instead of 8 B), upgrading to `usize` only if edge count exceeds `u32::MAX`.
   - Bitpack `marks` (1-2 bits/state/property) and `steps` (`BitVec`, 1 bit/edge instead of `Vec<bool>`'s 1 B/edge).
   - Replace 8-byte `Option<u32>` with `u32::MAX` sentinel (4 B) in `dist`, `via`, and `Tarjan::index` (packing `on_stack` into bit 31); replace 8-byte `Option<Group(NonZeroU64)>` with 4-byte active `Group` IDs (`u32::MAX` = pruned, resetting IDs between independent properties); replace `starved.iter().any(|&c| self.enables(s, c))` (`src/liveness.rs:495`) with an O(1) `starved` bool/bitset array lookup.
4. **Acyclic / degree-0 pre-trimming & shared multi-property fair SCCs**:
   - Before invoking `Tarjan::run`, check stuttering fairness in O(1) for any state with out-degree 0 or in-degree 0 in the active subgraph and iteratively peel degree-0 vertices (peels 100% of acyclic graphs like `SendCredit` in linear time with zero Tarjan stack, `calls`, or `partition` allocations).
   - Compute the full-graph fair SCC decomposition once and share it across all `Settles` and `StepsSettle` properties (and use its fair-state mask to skip non-fair states immediately for `Eventually` and `LeadsTo`, noting `moq-dev/moq` already has 6 multi-property liveness models).

### Verification

- Full liveness test suite and brute-force differential oracle (`src/liveness/test.rs`, `src/oracle.rs`), adding differential coverage for multi-property `Settles`/`StepsSettle`/`Eventually`/`LeadsTo` combinations, 0/1/2/256+ fairness classes, acyclic graphs, and lasso replay determinism (both `Wide` and `Exact`).
- Controlled A/B benchmarks via `quest gate` on `bench/state-matching` (`abp`, `credit-streams`, `credit-four`, `spans`) and multi-property `abp`/`Grid`, verifying identical counts/verdicts and reduced peak RSS and time.
- `just ci`.

Public API: none. Wire: none.

## Related

- [Add Fair-free graph properties and branching-time recoverability](/quest/m1/graph-properties/recoverability.md) - refactors `Graph` for Fair-free properties (`NoFair` 4 B edges); coordinate struct naming if both are active
- [De-genericize Wide 128-bit visited tables](/quest/m1/wide-visited-tables.md) - keep sharded `Wide` liveness index non-generic over `M`
- [Unlock .parallel().live() with parallel deterministic CSR construction and Parallel marker rename](/quest/m1/engine-scaling/parallel-live.md) - builds parallel CSR assembly on top of this compact graph
