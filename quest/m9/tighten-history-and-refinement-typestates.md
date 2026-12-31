# [S] Unify Histories audit typestate and forbid silent Refinement::map_event overrides

## Goal

Eliminate two breaking-API anti-misuse holes at compile time once the `0.10.x` breaking-API freeze lifts: unify `Histories` onto `CanAudit`/`WeakenAudit` (matching `Checker`) and forbid chaining `Refinement::map_event` twice so a second mapper can never silently discard the first.

## Plan

- Decided 2026-12-31 (orchestrator, `/quest-plan`): ✅ **Defer compile-time typestate tightening on `Histories` and `Refinement::map_event` to `m9` (`0.11.0`) waiting on `moq-dev/moq#14949`, and drop restricting double `allow_early_quiet()` calls** — respects the `0.10.x` breaking-API freeze while `m0` already guards contradictory `Histories` audit chains at runtime and aligns `Refinement` `ViolationKind::Invariant`; double `allow_early_quiet()` is idempotent and harmless (rejected: break `0.10.x` immediately; restrict idempotent `allow_early_quiet()`).
- **Unify `Histories` audit typestate (`src/history.rs:756-865`, `src/audit/policy.rs`):**
  - Reuse `CanAudit` / `WeakenAudit` (with `Audited::Next = Audited`) on `Histories` so `.audit().key(f).check()` compiles cleanly and `.audit().key(f).assume_sound()`, `.audit().key(f).audit_merges()`, and `.audit().audit()` are rejected at compile time (matching `Checker`).
  - Replace the `m0` runtime panic tests for `.audit().key(f).assume_sound()` and `.audit().key(f).audit_merges()` with `compile_fail` doctests.
- **Forbid silent `Refinement::map_event` overrides (`src/refine.rs:51-67, 146-163`):**
  - Gate `Refinement::map_event` on a sealed typestate trait satisfied only when no explicit mapper has been set yet (`Existential` / `EarlyQuiet<Existential>`), so `.map_event(f1).map_event(f2)` fails to compile instead of silently dropping `f1`. Add a `compile_fail` doctest.
- **Verification:** Run `nix develop --command quest gate just ci`, `just site-check`, and verify `llms.txt` / `skills/klaw/SKILL.md` / `CHANGELOG.md` reflect the tightened builder signatures.

## Waiting

- moq-dev/moq: merge `moq-dev/moq`'s upgrade to `klaw 0.10.x` ([moq-dev/moq#14949](https://github.com/moq-dev/moq/issues/14949)) before landing breaking `0.11.0` public API changes; verify that the upgrade PR is merged (`Cargo.toml` on `moq-dev/moq` `main` depends on `klaw = "0.10"` or `#14949` has `stateReason == COMPLETED` with a merged PR, not merely closed as superseded)

## Related

- [/quest/m0/fix-history-key-bounds-and-audit.md](/quest/m0/fix-history-key-bounds-and-audit.md) - adds the `0.10.x` runtime guards this quest upgrades to compile-time errors
- [/quest/m0/fix-refinement-soundness-and-stay.md](/quest/m0/fix-refinement-soundness-and-stay.md) - fixes `Refinement` soundness and `ViolationKind::Invariant` in `0.10.x`
