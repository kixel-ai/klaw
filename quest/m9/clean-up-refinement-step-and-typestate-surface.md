# [S] Move Refinement abstract checks into transition and expose CanMapEvent cleanly

## Hosts

- linux - runs `just fix`, `nix develop --command quest gate just ci`, and `just verify`

## Goal

Finish pre-`0.11.0` `Refinement` semantics and typestate cleanup before `0.11.0` locks the public surface: move `Refinement::abstract_step` out of `Machine::step` into `Machine::transition` (deleting `Broken { yields }`, stopping `find()` from running `project`/`abstract.transition`, and ensuring `concrete.transition` always runs before `project(next)`), promote `Refinement::map_event`'s leaked private `sealed::CanMapEvent<C, A>` trait bound to a public documented sealed `klaw::builder::CanMapEvent` trait, and implement `Refinement::clone_from`.

## Plan

- Decided 2027-01-02 (orchestrator, `/quest-plan`): ✅ **Move `Refinement::abstract_step` from `Refinement::step` into `Refinement::transition` (after `concrete.transition`), reporting `RefinementStep` and abstract transition failures as `ViolationKind::Transition` and deleting `Broken { yields }` from `src/step.rs` / `src/search.rs`** — keeping `abstract_step` in `step` forces `checker(refinement(...)).find(...)` to project states, allocate `Vec<A::Event>`, and run `abstract.transition()` (blaming panics on `step`), runs `project(next)` before `concrete.transition(event, next)` has validated the step, and exists solely alongside the single-purpose `Broken { yields }` workaround. Because `0.11.0` is already a breaking release and `RefinementStep` is fundamentally a transition-level relation failure, moving it into `transition` is strictly cleaner and deletes dead engine plumbing (rejected: keeping `Broken { yields }` and adding a separate `find()` bypass flag on `Step`).
- **1. Move `abstract_step` into `Refinement::transition` and delete `Broken { yields }` (`src/refine.rs`, `src/step.rs`, `src/search.rs`, `tests/integration/refinement.rs`, `CHANGELOG.md`, `llms.txt`):**
  - Run `self.concrete.transition(event, &next.concrete)?` first in `Refinement::transition`, then call `self.abstract_step(event, (!std::ptr::eq(self, next)).then_some(&next.concrete))`.
  - Delete `Broken::yields` from `src/step.rs:54-58` and simplify `Mode::step` in `src/search.rs`.
  - Verify `checker(refinement(...)).find(...)` never calls `project` or `abstract.transition`, and verify `project(next)` is not called when `concrete.transition` rejects a step.
  - Update `src/refine.rs:85-86` rustdoc (aligning with `llms.txt:112`), `tests/integration/refinement.rs`, `CHANGELOG.md`, and `llms.txt` for `ViolationKind::Transition`.
  - Implement `Refinement::clone_from` (`src/refine.rs:321-337`) so state reuse avoids unnecessary concrete reallocations.
- **2. Clean up `Refinement` typestate bounds (`src/refine.rs`, `src/lib.rs`, `src/audit/policy.rs`):**
  - Promote `CanMapEvent` to a public documented sealed trait in `klaw::builder` (matching `CanAudit`, `AuditReady`, `WeakenAudit`) and drop its unused `<C, A>` type parameters.
  - Prevent redundant `EarlyQuiet<EarlyQuiet<...>>` nesting with a matching public sealed trait (e.g. `CanAllowEarlyQuiet`), with a `compile_fail` doctest verifying `.allow_early_quiet().allow_early_quiet()` fails cleanly.
- **3. Verification:**
  - Verify new tests fail before the fix (for `find()` calling `project`/`abstract.transition`, `project(next)` running on failing `concrete.transition`, and double `.allow_early_quiet()`).
  - Run `just fix`, `nix develop --command quest gate just ci`, `just eval-check`, and `just verify`.

## Related

- [release-0-11-0.md](/quest/m9/release-0-11-0.md) - ships this pre-`0.11.0` public API cleanup in `0.11.0`
- [rattle-klaw-api-audit-refinement-and-properties.md](/quest/m10/rattle-klaw-api-audit-refinement-and-properties.md) - ports the settled `0.11.0` `Refinement` contract to `rattle/klaw`
