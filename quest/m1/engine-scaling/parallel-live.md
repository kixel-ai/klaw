# [L] Unlock .parallel().live() with parallel deterministic CSR construction

## Goal

Enable `.parallel().live()` and `.threads(n).live()` so liveness graph construction scales across cores (benefiting 23 `.live()` models in `moq-dev/moq` and multi-million-state checks like `credit-four`) with bit-for-bit identical verdicts, `Stats`, and shortest-stemmed lassos to single-threaded `.live()`. The breaking API changes this needs landed ahead of `0.7.0`, so what remains is purely additive and can ship in `0.7.x`.

## Plan

Settled design choices:

- **`Property` bounds** (landed): every `Property` closure is `Sync`, so predicates evaluate concurrently during BSP graph construction (rejected: evaluating them sequentially on the main thread per level).
- **Marker** (landed): `klaw::Parallel`, formerly `klaw::Safety`, marks a `Checker` on several threads, so one running `.live()` carries no misleading name.

### Implementation

1. **Public API (additive)**:
   - Implement `live` on `Checker<'_, M, Parallel, Identity>`, whose `.cover()` goals are already `Sync` (where `M: Fair + Send + Sync`, `M::Class: Send`).
   - Replace the `compile_fail` doctests for `.parallel().live()` and `.threads(n).live()` (on `Checker::parallel` and `Checker::threads`) with runnable doctests, and update the docs there and on `Checker`, `Full`, and `Parallel` that say liveness runs on one thread; keep `.canonical().live()` `compile_fail` (on `Checker::canonical`).
2. **Parallel deterministic CSR graph construction**:
   - Reuse the persistent BSP worker pool (`/quest/m1/engine-scaling/bsp-parallel-bfs.md`) and deterministic `(parent_rank, event_pos)` level ordering + two-tracker (`earliest_stop_rank` for level-terminal `quiet`/panic + separate `deeper` for `transition`/`invariant` breaks) precedence (`/quest/m1/engine-scaling/parallel-traces.md`) to construct the compact `StateGraph` (`src/liveness/graph.rs`) in parallel, preserving the order in which `explore` records a new state's step only after its invariant and `checks_rules_before_properties` (`src/liveness/test.rs`) so `StepsSettle` and `fairness` NEVER see a state that breaks `invariant` or exceeds a bound:
     - **Level expand**: each worker evaluates state `Property` marks for its claimed level-`d` states (already invariant-checked when admitted!), steps each state, checks `transition`, and emits candidate transitions `(local_from_rank, event_pos, target_probe, next_state)` routed to active owner shards. Do NOT evaluate `StepsSettle` or `fairness` yet on unverified targets!
     - **Level dedup, invariant & bounds check**: active owner shards look up or insert `target_probe -> u32` in parallel; newly admitted states get deterministic 1-thread indices via parallel `(parent_rank, event_pos)` sorting, checking `invariant()`, bounds, and `.cover()` goals in exact 1-thread order (populating `nodes`). If any safety rule breaks or a bound is exceeded in level `d`, stop and return the exact shortest violation/exceeded trace (expanding admitted states through `d + 1` for quiet rules on bound crossings as 1-thread `live()` does) without evaluating `StepsSettle`/`fairness` on invariant-breaking targets.
     - **Post-invariant edge annotation & CSR compaction**: only once every newly admitted target in level `d + 1` has passed `invariant()` and bounds, evaluate `fairness(from, event)` and `StepsSettle(from, next)` in parallel for level-`d` non-stuttering edges (`to != from`, preserving exact `events` order per parent state) and compact into the chunked `to`, adaptive `classes`, `offsets`, `marks`, and `steps` buffers via parallel prefix sum.
   - Once BFS completes without safety violation or bound excess, free the index as `Recall::keep` does (`src/liveness/recall.rs`, whose digest reads the fingerprints in index order) and run `lasso::Search` to produce the exact same shortest-stemmed lasso as 1-thread `live()`.

### Verification

- Differential liveness oracle (`src/liveness/test.rs`, `src/oracle.rs`) comparing 1-thread `.live()` vs `.threads(1..=8).live()` (with `spread = 1`, `Wide` and `Exact`, plain and `.cover()`, `WF` and `SF`, safety violations, liveness lassos, bounds, and panics), asserting bit-for-bit identical verdicts, stems, cycles, witnesses, and `Stats`.
- Controlled A/B benchmarks via `quest gate` on `bench/state-matching` (`abp`, `credit-streams`, `credit-four`) across `1..64` threads measuring parallel `.live()` speedup and peak RSS.
- `just ci`.

Public API: additive (`Checker::parallel().live()` and `Checker::threads(n).live()`, with and without `.cover()`). Wire: none.

## Required

- [Persistent worker pool and owner-partitioned (BSP) parallel BFS](/quest/m1/engine-scaling/bsp-parallel-bfs.md) - provides the persistent BSP worker pool and owner-partitioned shards
- [Single-pass deterministic trace and witness capture for .cover(), .find(), and .parallel()](/quest/m1/engine-scaling/parallel-traces.md) - provides deterministic `(parent_rank, event_pos)` level ordering so parallel CSR matches 1-thread order
