# [M] Add composable first-class refinement checking

## Goal

Add first-class refinement checking to `klaw` as a composable `Machine` (and optional `Fair`) adapter (`klaw::refinement` / `Refinement`) proving that a concrete shipped Rust `Machine` stutter-simulates an abstract protocol `Machine` under a state projection `project: &C -> A`, reusing 100% of `Checker` (exact/fingerprint, parallel BFS, `.canonical()`, `.quotient()`, `.audit()`, `.cover*()`, `.properties()`, `.live()`, and `klaw::walk`).

## Plan

- Decided 2026-12-29 (maintainer, `/quest-plan`): ✅ **Expose refinement checking as a composable `Machine` (+ optional `Fair`) adapter with existential abstract-step matching by default and optional explicit event mapping, reusing `Checker` without duplicating the search engine** — delivers TLA+-style `INSTANCE Spec WITH x <- f(c)` verification directly on shipped Rust in ~150–250 LOC while inheriting every audit, reduction, parallel, property, and trace capability for free (rejected: build a separate `Checker::refines` search loop and duplicate violation types).
- Decided 2026-12-30 (maintainer, `/quest-plan`, refined in Round 1 review): ✅ **Keep `Refinement`'s state footprint honest and fail-closed on premature deadlocks: check `project(&c0) == a0` once in the constructor without storing `abstract_init` per state, require no enabled abstract events plus `a.quiet()` by default on concrete quiet, and offer an explicit `.allow_early_quiet()` opt-out for nondeterministic abstract specs** — avoids silently passing a deadlocked concrete machine on abstract specs whose `Machine::quiet` returns `Ok(())` (since `klaw` only invokes `Machine::quiet` when no event is enabled), avoids doubling visited-state RAM or splitting root cycles with a mutable `is_root` flag, and still gives nondeterministic abstract specs a loud opt-out matching `Property::allow_vacuous()` (rejected: store `abstract_init` per state while claiming zero RAM overhead; default to `a.quiet()` alone without checking enabled abstract events).
- Public API (`src/refine.rs`, re-exported at crate root):
  - `Refinement<C, A, P, E = Existential>` constructed via `klaw::refinement(concrete, abstract_init, project)` (and `.map_event(f)` to supply an explicit `Fn(&C, &C::Event, &C) -> Option<A::Event>` when `A::events` is large, plus `.allow_early_quiet()` to permit concrete stopping at a state where `a.quiet().is_ok()` even if the abstract spec still has enabled transitions).
  - State representation: validate `project(&c0) == a0` and `a0.invariant()` **once** inside `klaw::refinement(...)`, storing only the immutable `init_error: Option<&'static str>` (constant across every transition, excluded from `Eq`/`Hash`/`Debug` so concrete cycles returning to `c0` never split into a second distinct state) alongside `concrete: C` and `P`/`E` — never storing `abstract_init: A` or a mutable `is_root: bool` flag in visited states. Document the exact per-state overhead honestly (`Option<&'static str>` + `P`/`E`, which is zero bytes for non-capturing `fn` items or one pointer when `Arc`-backed, and skipped in `Eq`/`Hash`/`Debug`).
  - Exact stutter-simulation semantics:
    1. **Init check** (`invariant` at root / initial state): if `init_error` is `Some(rule)` (from `project(&c0) != a0` -> `"RefinementInit"`, or `a0.invariant()` failing), fail immediately at depth 0 with that rule.
    2. **Step check** (in `Machine::step` via `Commit::require`): when concrete takes `c --e--> c'`, compute `a = project(&c)` and `a' = project(&c')`:
       - Check `c'`'s concrete rules first (failing with concrete rule name if concrete itself breaks).
       - If `a == a'`, accept as an abstract stutter step (verifying `a'.invariant()`).
       - Otherwise, check that `a'` is reachable in one enabled abstract step from `a` (either via the explicitly mapped abstract event or existentially over `A::events(&a)`), and that the matching abstract step satisfies `Commit::require`, `A::transition`, and `A::invariant` (if an enabled abstract step reaches `a'` but every such step breaks an abstract rule, report that abstract rule; if none reaches `a'`, fail with `"RefinementStep"`).
    3. **Quiet check**: when concrete is quiet (`c.quiet()` passes), by default verify that **no abstract event is enabled** at `a = project(&c)` (failing with `"RefinementQuiet"` if concrete stopped while the abstract spec still had enabled transitions, so abstract specs whose `Machine::quiet` returns `Ok(())` cannot silently hide premature concrete deadlocks) and then verify `a.quiet()` passes. When `.allow_early_quiet()` is explicitly opted in (for nondeterministic abstract specs that legitimately allow stopping even while optional transitions remain enabled), skip the enabled-event check and verify `a.quiet()` passes.
  - Optional `Fair` forwarding when `C: Fair` so `.live()` checks concrete liveness simultaneously with refinement (and allows checking abstract temporal properties lifted through `project`).
- Audit integration:
  - `.audit()` automatically checks determinism of `project` (and `map_event`), plus concrete `Machine` and abstract `Machine` determinism on visited projected states.
- Verification, examples, and docs:
  - Prove soundness with brute-force directed-graph simulation oracles (testing stuttering steps, non-deterministic abstract specs, invalid initial projections, concrete cycles returning to `c0` preserving `stats.distinct`, illegal concrete steps, both default strict quiet and `.allow_early_quiet()`, and serial-vs-parallel + `walk` + `audit` parity).
  - Add a runnable example under `examples/` (e.g. a concrete protocol refining an abstract spec), update `README.md`, `llms.txt`, and `skills/klaw/SKILL.md`, and keep doctests passing.
- Verify with `nix develop --command quest gate just ci`, `just eval-check`, and `just site-check`.

## Related

- [/quest/m6/live-multi-crate-agent-evals.md](/quest/m6/live-multi-crate-agent-evals.md) - can add a cold-start refinement task once this API ships
