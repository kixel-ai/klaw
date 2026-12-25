# [M] Parallelize liveness graph peeling and multi-property analysis

## Goal

Parallelize post-BFS liveness graph analysis (level-by-level acyclic peeling in `src/liveness/fair.rs` and independent per-property checks in `src/liveness.rs` / `src/liveness/lasso.rs`) when `.parallel()` / `.threads(n)` is active, removing the ~61% (`1.0 s / 1.65 s` on 64-core `credit-four`) single-threaded Amdahl ceiling while keeping verdicts, stems, and cycles bit-for-bit identical to single-threaded execution.

Non-goals: implementing parallel Tarjan SCC decomposition (acyclic peeling already eliminates 100% of acyclic graphs like `credit-four` and leaves only the cyclic core for iterative Tarjan); changing `klaw`'s public API.

## Plan

Settled design choices:

- **Temporary peel marker + dense state-order numbering before Tarjan (`fresh()` preserved)**: ✅ In `src/liveness/lasso.rs`, `holding()` indexes `found` by `group.get() as usize` in `1..=groups.len()`, `StepsSettle`/`cycle()` require every distinct component (including peeled-alone fair states) to carry a unique `Id`, and `Tarjan::run` relies on `fresh()` giving every re-split sub-component a strictly new `Id` when `Starved::Strong` leaves surviving states (`rest`) in their parent's group. During parallel peeling, mark peeled-alone fair states with a sentinel (e.g., `Some(Id::new(u32::MAX - 1))`, or a dedicated `Vec<bool>`/`AtomicBool` flag while setting `groups[s] = None`), then in one deterministic state-index-order pass assign sequential `fresh()` IDs (`1..=k`) to the peeled-fair states and hand `last = k` into the existing serial iterative `Tarjan` pass (rejected: `min_state + 1` vertex-derived IDs, which collide with the unsettled parent group when `Starved::Strong` re-splits a component containing its minimum state; sharing one `ALONE` sentinel across peeled states, which falsely merges adjacent peeled states in `groups[to] == groups[s]`; atomic `fetch_add` IDs during peeling, which make group numbering schedule-dependent).
- **Parallel level-by-level peeling + parallel multi-property evaluation**: ✅ Thread `workers: usize` from `src/liveness/threads.rs` into `fair::split` and property evaluation. For large graphs (`>= 4096` searched states and `workers > 1`), run atomic in-degree counting and level-synchronous in-degree-0 frontier peeling in parallel across `std::thread::scope`, run the cheap backward sink pass on any surviving states to prune acyclic tails downstream of cycles, and fall back to serial iterative Tarjan only on the remaining cyclic core; when checking multiple properties on `workers > 1`, evaluate independent properties concurrently over `&StateGraph`, `&Levels`, and shared `everywhere` `Groups`, selecting the first failing property in slice order to preserve exact 1-thread precedence (rejected: spawning threads on tiny unit-test graphs).

### Implementation

1. **Deterministic parallel peeling (`src/liveness/fair.rs`)**:
   - Thread `workers: usize` into `fair::split(graph, groups, workers)` (with `workers == 1` taking the existing zero-overhead serial fast path).
   - Keep `Split::fresh()` and `Tarjan::run` unchanged so `Starved::Strong` re-splits always allocate strictly fresh component IDs in `1..=graph.len()`.
   - When `workers > 1` and `graph.len() >= 4096` (tuning threshold measured via A/B):
     - **Parallel in-degree count & frontier peeling**: compute saturating in-degrees in `Vec<AtomicU32>` across parallel chunks of `graph.states()`, gather initial `in_degree == 0` searched states per chunk into a frontier, and peel round by round in parallel: each worker processes its chunk of the frontier, records whether each peeled state is fair (enables no fair class) into a sentinel value in `groups` (distinct from `None` and `Some(SEARCHED)`) or a parallel marker bitset while clearing `groups[s]` out of `SEARCHED`, decrements each searched successor's `AtomicU32` (skipping `u32::MAX` saturated counts), and pushes newly-zero successors into its thread-local next-round buffer.
     - **Dense deterministic numbering**: after the parallel peel finishes, scan peeled-fair states in ascending state-index order and assign `split.fresh()` IDs (`1..=k`) to `groups[s]`.
     - **Backward sink pass & Tarjan on survivors**: if any `SEARCHED` states remain after parallel in-degree peeling, run the existing backward sink pass (`src/liveness/fair.rs`) over the remaining `SEARCHED` states (settling acyclic tails downstream of cycles via `split.alone(s)`), then run iterative `Tarjan` on the surviving cyclic core using the same `Split` (`last` continuing seamlessly).
2. **Parallel multi-property evaluation (`src/liveness.rs`, `src/liveness/lasso.rs`, `src/liveness/threads.rs`)**:
   - Pass `workers` into `lasso::everywhere` and the property-checking loop.
   - When checking `properties.len() > 1` with `workers > 1`, run each property's `Search::run` (plus `recover`/`past`/`deadline` graph checks once `/quest/m1/parallel-quotient-and-properties.md` lands) in parallel across `min(workers, properties.len())` scoped threads, and return the violation for the lowest property index that failed (matching exact 1-thread precedence).
   - Keep `stems`/`cycle` tie-breaking inside each property deterministic so every counterexample matches 1 thread bit-for-bit.

### Verification

- Differential test in `src/liveness/test.rs` / `src/liveness/test/threads.rs` forcing parallel peeling (lowering threshold in `#[cfg(test)]`) on random acyclic, cyclic, sink-heavy, and multi-property graphs with mixed `WF`/`SF` classes, asserting bit-for-bit identical `Groups` reachability, verdicts, stems, and cycles between `workers = 1` and `workers = 4`.
- Controlled A/B benchmark via `quest gate` on `bench/state-matching` `credit-four` (10.97M states, 35.2M steps, 128-bit) and `abp` (cyclic, 1 vs 4 properties) across `1..=64` threads measuring the reduction in post-BFS analysis wall time and confirming zero peak-RSS regression.
- Run `just ci`.

Public API: none. Wire: none.

## Required

- [Unlock .parallel().live() with parallel deterministic CSR construction](/quest/m1/engine-scaling/parallel-live.md) - provides the parallel liveness entry point and thread count

## Closes

- [#99](https://github.com/kixel-ai/klaw/issues/99)

## Related

- [Offer parallel quotient live() and properties()](/quest/m1/parallel-quotient-and-properties.md) - enables parallel graph analysis on `.quotient().live()` and `.properties()` too
- [Refresh 0.7.0 head-to-head benchmarks and embed charts](/quest/m1/benchmark-refresh-v07.md) - benefits from faster multi-thread `.live()` timings
