# [S] Offer parallel quotient live() and properties()

## Goal

Expose `.parallel().quotient(...).live()`, `.threads(n).quotient(...).live()`, `.parallel().properties()`, and `.threads(n).properties()` (for both `Identity` and `Quotient`) so multi-core graph construction works across every valid `LiveCanonical` and `Scope` mode, with exact verdict, stem, cycle, witness, and documented `Stats` parity against single-threaded runs.

Non-goals: enabling `.canonical().live()` or `.canonical().properties()` (permutation symmetries remain compile-time forbidden for liveness/graph properties); parallelizing post-BFS graph analysis (owned by `/quest/m1/parallel-liveness-analysis.md`).

## Plan

Settled design choices:

- **Generalize `Checker<Parallel>`'s liveness/graph `impl` blocks directly over `LiveCanonical`**: ✅ Reuse `src/liveness/threads.rs` (already generic over `LiveCanonical` and `Scope`) by broadening `Checker<'a, M, Parallel, Identity>::live` to `Checker<'a, M, Parallel, C>` (`C: LiveCanonical<M> + Sync, C::Key: Send`) and adding `Checker<'a, M, Parallel, C>::properties` (without a `Fair` bound), keeping `.canonical().live()` and `.canonical().properties()` `compile_fail` (rejected: duplicating separate `Identity` and `Quotient` parallel runners).
- **Quotient self-edge & parallel `Stats` semantics**: ✅ Preserve non-stuttering intra-class quotient edges (`next != state` landing in `to == from`) identically to single-threaded `.quotient().live()`, and preserve [PR #102](https://github.com/kixel-ai/klaw/pull/102)'s documented contract that `Stats::{generated, refused}` under `.parallel().quotient()` may depend on which representative of a key is admitted first (while `distinct`, `depth`, `quiet`, verdict, witnesses, and counterexamples remain invariant for audited bisimulations).

### Implementation

1. **Public `impl` blocks & docs (`src/liveness.rs`, `src/liveness/threads.rs`)**:
   - Generalize `impl<'a, M: Fair + Send + Sync + 'a> Checker<'a, M, Parallel, Identity>` in `src/liveness.rs` to `impl<'a, M: Fair + Send + Sync + 'a, C: LiveCanonical<M> + Sync> Checker<'a, M, Parallel, C> where C::Key: Send`.
   - Add `impl<'a, M: Machine + Send + Sync + 'a, C: LiveCanonical<M> + Sync> Checker<'a, M, Parallel, C> where C::Key: Send` implementing `pub fn properties(self, properties: &[Property<'_, M, Graph>]) -> Result<Report<'a, M>, Error<Trace<M>>>` delegating to the same threaded recorder with `Scope = Graph`.
   - Audit `src/liveness/threads.rs` for quotient edge handling: confirm non-stuttering steps (`next != state`) with `to == from` (same quotient key) are recorded as self-edges (never dropped as stutters), and that `Replay::run` matches concrete representatives cleanly.
   - Replace the `compile_fail` doctest on `Checker::properties` (showing `.parallel().properties()` failed) with a runnable `.parallel().properties()` doctest, while keeping `compile_fail` doctests proving `.canonical().live()` and `.canonical().properties()` are still rejected.
2. **Differential tests against 1 thread (`src/liveness/test/quotient.rs`, `src/liveness/test/recover.rs`, `src/liveness/test/past.rs`, `src/liveness/test/deadline.rs`, `src/liveness/test/threads.rs`, or their `tests/*.rs` equivalents if split)**:
   - Compare 1-thread vs `.threads(1..=4)` (with `spread = 1`, both exact and `.fingerprint()`, with and without `.cover()`/`.cover_step()`) on:
     - `.quotient().live()` over random quotient graphs, intra-class cycles (`a <-> a'`), overlapping `WF`/`SF` fairness, and mixed `live(&[fair, past, deadline, recover])`.
     - `.properties()` (`recoverable`, `can_reach`, `eventually_within`, `leads_to_within`, `once`, `historically`, `since`) on both `Identity` and `Quotient`, asserting identical verdicts, stems, cycles, witnesses, and invariant `Stats` fields (`distinct`, `depth`, `quiet`).
     - Safety/bound/panic precedence on `.parallel().quotient().live()` and `.parallel().properties()`.

### Verification

- Run all new and existing differential liveness/quotient/graph-property tests across 1..=4 threads (`spread = 1`), exact and `.fingerprint()`.
- Run `just ci` (including doctests and `cargo doc --locked --no-deps`).

Public API: additive (`Checker::parallel().quotient(..).live()`, `Checker::threads(n).quotient(..).live()`, `Checker::parallel().properties()`, `Checker::threads(n).properties()`, with and without `.quotient(..)` and `.cover*()`). Wire: none.

## Required

- [Unlock .parallel().live() with parallel deterministic CSR construction](/quest/m1/engine-scaling/parallel-live.md) - introduces `src/liveness/threads.rs`

## Closes

- [#100](https://github.com/kixel-ai/klaw/issues/100)

## Related

- [Parallelize liveness graph peeling and multi-property analysis](/quest/m1/parallel-liveness-analysis.md) - speeds up post-BFS graph analysis on the same threaded liveness/properties path
- [Move public-API test suites to tests/*.rs and split src/lib.rs into internal modules](/quest/m1/split-lib-and-integration-tests.md) - moves public-API liveness tests into `tests/`
