# [L] Unlock .parallel().live() with parallel deterministic CSR construction and Parallel marker rename

## Goal

Enable `.parallel().live()` and `.threads(n).live()` so liveness graph construction scales across cores (benefiting 23 `.live()` models in `moq-dev/moq` and multi-million-state checks like `credit-four`) with bit-for-bit identical verdicts, `Stats`, and shortest-stemmed lassos to single-threaded `.live()`, while renaming `klaw::Safety` to `klaw::Parallel` and requiring `+ Sync` on `Property` closures.

## Plan

Settled design choices:

- **Parallel liveness & `Property` bounds**: ✅ Unlock `.parallel().live()` / `.threads(n).live()` by adding `+ Sync` to `Property` closure constructors (`Property::eventually`, `settles`, `leads_to`, `steps_settle`), matching `StateGoals` (`src/coverage.rs:124`) so predicates evaluate concurrently during BSP graph construction (rejected: evaluating predicates sequentially on the main thread per level to avoid `+ Sync`; keeping `.live()` single-threaded). Audited all 56 `klaw` files in `moq-dev/moq` and all tests in `klaw`: zero `Property` closures capture non-`Sync` state.
- **Marker rename**: ✅ Rename public `klaw::Safety` (`src/lib.rs:593`) to `klaw::Parallel` in the same breaking minor release (`0.7.0`) as `Property + Sync` so a parallel `Checker` running `.live()` does not carry a misleading `Safety` marker (rejected: keeping `Safety`). Audited `moq-dev/moq`: zero files name `klaw::Safety`.

### Implementation

1. **Public API updates (semver breaking for next minor `0.7.0`)**:
   - Rename `pub struct Safety` → `pub struct Parallel` (`src/lib.rs:593`) and update `Checker::parallel` / `Checker::threads` return types and docs.
   - Add `+ Sync` to `Predicate<M>` and `StepPredicate<M>` (`src/liveness.rs:41-42`) and the four `Property` constructors.
   - Implement `live` on `Checker<M, Parallel, Identity>` and `Checker<M, Parallel, Identity, StateGoals<'_, M>>` (where `M: Fair + Send + Sync`, `M::Class: Send`).
   - Replace the `compile_fail` doctests for `.parallel().live()` and `.threads(n).live()` (`src/lib.rs:786,831`) with runnable doctests; keep `.canonical().live()` `compile_fail` (`src/lib.rs:739`).
2. **Parallel deterministic CSR graph construction**:
   - Reuse the persistent BSP worker pool (`/quest/m1/engine-scaling/bsp-parallel-bfs.md`) and deterministic `(parent_rank, event_pos)` level ordering + two-tracker (`earliest_stop_rank` for level-terminal `quiet`/panic + separate `deeper` for `transition`/`invariant` breaks) precedence (`/quest/m1/engine-scaling/parallel-traces.md`) to construct the compact `Graph` (`/quest/m1/engine-scaling/liveness-overhaul.md`) in parallel, preserving `src/lib.rs:1600-1604` and `checks_rules_before_properties` (`src/liveness/test.rs:419-431`) so `StepsSettle` and `fairness` NEVER see a state that breaks `invariant` or exceeds a bound:
     - **Level expand**: each worker evaluates state `Property` marks for its claimed level-`d` states (already invariant-checked when admitted!), steps each state, checks `transition`, and emits candidate transitions `(local_from_rank, event_pos, target_probe, next_state)` routed to active owner shards. Do NOT evaluate `StepsSettle` or `fairness` yet on unverified targets!
     - **Level dedup, invariant & bounds check**: active owner shards look up or insert `target_probe -> u32` in parallel; newly admitted states get deterministic 1-thread indices via parallel `(parent_rank, event_pos)` sorting, checking `invariant()`, bounds, and `.cover()` goals in exact 1-thread order (populating `nodes`). If any safety rule breaks or a bound is exceeded in level `d`, stop and return the exact shortest violation/exceeded trace (expanding admitted states through `d + 1` for quiet rules on bound crossings as 1-thread `live()` does) without evaluating `StepsSettle`/`fairness` on invariant-breaking targets.
     - **Post-invariant edge annotation & CSR compaction**: only once every newly admitted target in level `d + 1` has passed `invariant()` and bounds, evaluate `fairness(from, event)` and `StepsSettle(from, next)` in parallel for level-`d` non-stuttering edges (`to != from`, preserving exact `events` order per parent state) and compact into the chunked `to`, adaptive `classes`, `offsets`, `marks`, and `steps` buffers via parallel prefix sum.
   - Once BFS completes without safety violation or bound excess, drop the sharded index (keeping the 16-byte `search_digest`) and run the overhauled `lasso()` to produce the exact same shortest-stemmed lasso as 1-thread `live()`.

### Verification

- Differential liveness oracle (`src/liveness/test.rs`, `src/oracle.rs`) comparing 1-thread `.live()` vs `.threads(1..=8).live()` (with `spread = 1`, `Wide` and `Exact`, plain and `.cover()`, `WF` and `SF`, safety violations, liveness lassos, bounds, and panics), asserting bit-for-bit identical verdicts, stems, cycles, witnesses, and `Stats`.
- Controlled A/B benchmarks via `quest gate` on `bench/state-matching` (`abp`, `credit-streams`, `credit-four`) across `1..64` threads measuring parallel `.live()` speedup and peak RSS.
- `just ci`.

Public API: breaking (`klaw::Safety` renamed to `klaw::Parallel`; `Property::{eventually, settles, leads_to, steps_settle}` closures require `+ Sync`); additive (`Checker::parallel().live()` and `Checker::threads(n).live()`, with and without `.cover()`). Wire: none.

## Required

- [Persistent worker pool and owner-partitioned (BSP) parallel BFS](/quest/m1/engine-scaling/bsp-parallel-bfs.md) - provides the persistent BSP worker pool and owner-partitioned shards
- [Single-pass deterministic trace and witness capture for .cover(), .find(), and .parallel()](/quest/m1/engine-scaling/parallel-traces.md) - provides deterministic `(parent_rank, event_pos)` level ordering so parallel CSR matches 1-thread order
- [Cut liveness memory and Tarjan work via single-probe indexing, post-BFS index drop, compact CSR, acyclic trimming, and shared SCCs](/quest/m1/engine-scaling/liveness-overhaul.md) - defines the compact sharded-index CSR graph and post-BFS index-drop replay that parallel CSR populates

## Related

- [Add Fair-free graph properties and branching-time recoverability](/quest/m2/graph-properties/recoverability.md) - align `Property` closure `+ Sync` bounds across `Graph` and `Liveness` scopes
