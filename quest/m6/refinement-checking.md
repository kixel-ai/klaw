# [M] Add composable first-class refinement checking

## Goal

Add first-class refinement checking to `klaw` as a composable `Machine` (and optional `Fair`) adapter (`klaw::refinement` / `Refinement`) proving that a concrete shipped Rust `Machine` stutter-simulates an abstract protocol `Machine` under a state projection `project: &C -> A`, reusing 100% of `Checker` (exact/fingerprint, parallel BFS, `.canonical()`, `.quotient()`, `.audit()`, `.cover*()`, `.properties()`, `.live()`, and `klaw::walk`).

## Plan

- Decided 2026-12-29 (maintainer, `/quest-plan`): ✅ **Expose refinement checking as a composable `Machine` (+ optional `Fair`) adapter with existential abstract-step matching by default and optional explicit event mapping, reusing `Checker` without duplicating the search engine** — delivers TLA+-style `INSTANCE Spec WITH x <- f(c)` verification directly on shipped Rust in ~150–250 LOC while inheriting every audit, reduction, parallel, property, and trace capability for free (rejected: build a separate `Checker::refines` search loop and duplicate violation types).
- Public API (`src/refine.rs`, re-exported at crate root):
  - `Refinement<C, A, P, E = Existential>` constructed via `klaw::refinement(concrete, abstract_init, project)` (and `.map_event(f)` to supply an explicit `Fn(&C, &C::Event, &C) -> Option<A::Event>` when `A::events` is large).
  - State representation: wraps `concrete: C` (plus static/shared `abstract_init` check and projection closure), implementing `Clone + Eq + Hash + Debug` delegating to `C` so state storage pays zero extra RAM per state when `project` is pure and deterministic.
  - Exact stutter-simulation semantics:
    1. **Init check** (`invariant` at root / initial state): `project(&c0) == a0` and `a0.invariant()` passes, else fails with `"RefinementInit"` (or the broken abstract invariant).
    2. **Step check** (in `Machine::step` via `Commit::require`): when concrete takes `c --e--> c'`, compute `a = project(&c)` and `a' = project(&c')`:
       - Check `c'`'s concrete rules first (failing with concrete rule name if concrete itself breaks).
       - If `a == a'`, accept as an abstract stutter step (optionally verifying `a'.invariant()`).
       - Otherwise, check that `a'` is reachable in one enabled abstract step from `a` (either via the explicitly mapped abstract event or existentially over `A::events(&a)`), and that the matching abstract step satisfies `Commit::require`, `A::transition`, and `A::invariant` (if an enabled abstract step reaches `a'` but every such step breaks an abstract rule, report that abstract rule; if none reaches `a'`, fail with `"RefinementStep"`).
    3. **Quiet check**: when concrete is quiet (`c.quiet()` passes), first verify that **no abstract event is enabled** at `a = project(&c)` (failing with `"RefinementQuiet"` if concrete stopped while the abstract spec still had enabled transitions, preventing premature deadlocks on specs whose `quiet()` returns `Ok(())` unconditionally), and only then verify `a.quiet()` passes.
  - Optional `Fair` forwarding when `C: Fair` so `.live()` checks concrete liveness simultaneously with refinement (and allows checking abstract temporal properties lifted through `project`).
- Audit integration:
  - `.audit()` automatically checks determinism of `project` (and `map_event`), plus concrete `Machine` and abstract `Machine` determinism on visited projected states.
- Verification, examples, and docs:
  - Prove soundness with brute-force directed-graph simulation oracles (testing stuttering steps, non-deterministic abstract specs, invalid initial projections, illegal concrete steps, premature concrete quietness, and serial-vs-parallel + `walk` + `audit` parity).
  - Add a runnable example under `examples/` (e.g. a concrete protocol refining an abstract spec), update `README.md`, `llms.txt`, and `skills/klaw/SKILL.md`, and keep doctests passing.
- Verify with `nix develop --command quest gate just ci`, `just eval-check`, and `just site-check`.

## Related

- [/quest/m6/live-multi-crate-agent-evals.md](/quest/m6/live-multi-crate-agent-evals.md) - can add a cold-start refinement task once this API ships
