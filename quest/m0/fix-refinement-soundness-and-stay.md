# [S] Fix Refinement allow_early_quiet, bounded RefinementStep semantics, and stay fast path

## Goal

Fix `Refinement`'s soundness bugs in `allow_early_quiet()` and bounded `RefinementStep` suppression, align depth-≥1 abstract invariant checks with `ViolationKind::Invariant`, restore `Step::stay()`'s zero-clone fast path, and eliminate redundant `audit()` abstract-step evaluations in `src/refine.rs` without breaking `0.10.x` public API compilation.

## Plan

- Decided 2026-12-31 (orchestrator, `/quest-plan`): ✅ **Report step/refinement failures on the edge and leave all state invariants (concrete and abstract) to `Refinement::invariant()`** — removes `&& concrete_next.invariant().is_ok()` from `Refinement::step` and drops `reached.invariant()` / stutter-invariant checks from `abstract_step`, fixing both the `max_depth(0)`/`max_states(1)` swallowed `RefinementStep` bug and the depth-≥1 `ViolationKind::StepRule` vs depth-0 `ViolationKind::Invariant` inconsistency while keeping `preserves_concrete_transition_and_invariant_kinds` passing unchanged (rejected: suppress `RefinementStep` on broken concrete invariants and leave bounded checks inconsistent; add special-case engine hooks for `Refinement`).
- **Fix `Refinement::abstract_quiet` (`src/refine.rs:277-289`):**
  - Always check whether any abstract event is enabled on `abstract_state`. If an abstract event is enabled, return `Err("RefinementQuiet")` when `E::CHECK_ENABLED` and `Ok(())` when `!E::CHECK_ENABLED` (`allow_early_quiet()`). Call `abstract_state.quiet()` *only* when no abstract event is enabled.
- **Fix `Refinement::step` and `abstract_step` (`src/refine.rs:202-246, 399-424`):**
  - In `abstract_step`, return `Ok(())` directly on abstract stutter (`before == after`, after audit checks) and remove `reached.invariant().err()` from `try_event` so `abstract_step` checks only abstract step matching and abstract transition/step rules (`Refinement::invariant()` already checks `concrete.invariant()?` then `abstract_state.invariant()` on admitted states).
  - In `Refinement::step`, remove `&& concrete_next.invariant().is_ok()` from the `abstract_rule` guard (keeping only `self.concrete.transition(event, concrete_next).is_ok()` so concrete transition rules still precede `RefinementStep`). Note explicitly that when a step *simultaneously* breaks `concrete_next.invariant()` and has no matching abstract step, unbounded checks will now report `RefinementStep` (`ViolationKind::StepRule`) before `ConcreteInvariant` (`ViolationKind::Invariant`), matching bounded checks; add a test locking this precedence and record both the `ViolationKind::Invariant` and `RefinementStep`-before-`ConcreteInvariant` changes in `CHANGELOG.md` for `0.10.1`.
  - Update `reports_abstract_transition_and_invariant_rules` and the deliberate semantic expectations in `rich_candidate_rule` / `rich_oracle` (`tests/integration/refinement.rs:880-890, 923-941`) so the differential oracle checks abstract invariants on admitted states rather than rejecting candidate abstract events inside `try_event`.
- **Restore `Step::stay()` fast path (`src/refine.rs:410-424`):**
  - When `spare` is `None` (concrete called `cx.stay()`), call `cx.stay()` instead of cloning `concrete`, `project`, and `mapping` into `cx.replace(...)`, restoring `search.rs`'s zero-lookup stutter shortcut and avoiding redundant `invariant()` calls in `walk.rs`.
- **Eliminate 8× audit redundancy & audit gaps (`src/refine.rs:171-289, 430-436`):**
  - Reuse the audited abstract-step results instead of calling `take_abstract_step` 4× inside `abstract_step` (8× per concrete step under `determinism::step`).
  - Audit `abstract_state` determinism even when `init_mismatch` is true, and audit abstract step determinism inside `abstract_quiet` when `audit::is_running()`.
- **Verification:** Add tests for `allow_early_quiet()` with a default `Err("Deadlock")` abstract machine, `max_depth(0)` and `max_states(1)` reporting `RefinementStep` with and without a broken concrete invariant, concrete `cx.stay()` step/invariant call counts, `Refinement` + `audit()` failure paths (nondeterministic `project`, `map_event`, `abstract.events`, `abstract.step`), and a small brute-force differential test over concrete/abstract pairs. Run `nix develop --command quest gate just ci`.

## Related

- [/quest/m8/close-oracle-and-fuzz-blind-spots.md](/quest/m8/close-oracle-and-fuzz-blind-spots.md) - adds `Refinement` fuzzing and TLC checks
- [/quest/m8/release-0-10-1.md](/quest/m8/release-0-10-1.md) - ships this fix in `0.10.1`
- [/quest/m9/tighten-history-and-refinement-typestates.md](/quest/m9/tighten-history-and-refinement-typestates.md) - forbids silent `map_event` double-chaining at compile time
