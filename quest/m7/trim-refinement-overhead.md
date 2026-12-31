# [S] Eliminate Refinement hot-path duplication and per-state overhead

## Goal

Eliminate `Refinement`'s duplicate evaluation of `concrete.transition()` and `concrete.invariant()` on valid steps and shrink its per-state constant `init_error: Option<&'static str>` (16 bytes) overhead in `src/refine.rs`, while preserving the `0.10.x` public API and `ViolationKind` contracts.

## Plan

- Replace `init_error: Option<&'static str>` in `Refinement` (`src/refine.rs:85`) with a 1-byte `init_mismatch: bool` set only when `project(&concrete) != abstract_init`, since `Refinement::invariant()` already calls `abstract_state.invariant()` on the initial state and reports any abstract invariant failure directly. Note explicitly that when *both* the initial concrete state and its matching projection break invariants, `self.concrete.invariant()?` now runs first and takes precedence (consistent with every non-initial state); add a test documenting this precedence.
- Keep `abstract_step` inside `Refinement::step` (`src/refine.rs:379-424`) so abstract failures (`RefinementStep`, `AbstractTransition`, `AbstractInvariant`) retain `ViolationKind::StepRule`, and stop eagerly calling `concrete.transition()` and `concrete_next.invariant()` on valid steps:
  - When `concrete_rule.is_none()`, run `self.abstract_step(&self.concrete, event, concrete_next)` directly.
  - On `Ok(())` (every valid step), emit no abstract rule error so `Checker` calls `concrete.transition()` once and `concrete.invariant()` once.
  - Only on `Err(abstract_rule)` (the rare failing step), check `self.concrete.transition(event, concrete_next).is_ok() && concrete_next.invariant().is_ok()`: if either concrete check fails, suppress `abstract_rule` in `step` so `Checker` immediately reports the concrete `ViolationKind::Transition` or `ViolationKind::Invariant`; otherwise record `commit.rule(Err(abstract_rule))`.
  - Document that `project(concrete_next)` now runs before `concrete_next.invariant()` on invalid concrete states (and verify all existing refinement models and property tests handle it cleanly).
- Preserve every existing precedence test in `tests/integration/refinement.rs`, add explicit `ViolationKind::StepRule` assertions for `RefinementStep`, `AbstractTransition`, and `AbstractInvariant`, add call-count regression tests proving `concrete.transition` and `concrete.invariant` each run once per valid accepted step, and add a `size_of` regression assertion verifying `Refinement` no longer carries a 16-byte `Option<&'static str>`.
- Verify with `nix develop --command quest gate just ci`.

## Related

- [repin-bench-baseline](/quest/m7/repin-bench-baseline.md) - final `m7` verification pass
