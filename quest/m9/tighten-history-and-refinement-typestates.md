# [S] Unify Histories audit typestate and forbid silent Refinement::map_event overrides

## Goal

Eliminate two breaking-API anti-misuse holes at compile time for `0.11.0`: unify `Histories` onto `CanAudit`/`WeakenAudit` (matching `Checker`) and forbid chaining `Refinement::map_event` twice so a second mapper can never silently discard the first.

## Plan

- Decided 2027-01-01 (maintainer, `/quest-plan`): ✅ **Unblock landing breaking `0.11.0` quests on `main` immediately and gate only `/quest/m9/release-0-11-0.md` on `moq-dev/moq#14949`** — landing to `main` without bumping `Cargo.toml` publishes nothing to crates.io, aligns with PR `#282` (`always-128-bit`), and prevents freezing `0.11.0` engine and typestate work behind an external repo upgrade (rejected: keeping `main` frozen on `0.10.x` until `moq-dev/moq#14949` merges; dropping the `0.11.0` crates.io release gate on `moq-dev/moq#14949`).
- Decided 2026-12-31 (orchestrator, `/quest-plan`): ✅ **Drop restricting double `allow_early_quiet()` calls** — double `allow_early_quiet()` is idempotent and harmless (rejected: restricting idempotent `allow_early_quiet()`).
- **Unify `Histories` audit typestate (`src/history.rs:756-865`, `src/audit/policy.rs`):**
  - Reuse `CanAudit` / `WeakenAudit` (with `Audited::Next = Audited`) on `Histories` so `.audit().key(f).check()` compiles cleanly and `.audit().key(f).assume_sound()`, `.audit().key(f).audit_merges()`, and `.audit().audit()` are rejected at compile time (matching `Checker`).
  - Replace the `m0` runtime panic tests for `.audit().key(f).assume_sound()` and `.audit().key(f).audit_merges()` with `compile_fail` doctests.
- **Forbid silent `Refinement::map_event` overrides (`src/refine.rs:51-67, 146-163`):**
  - Gate `Refinement::map_event` on a sealed typestate trait satisfied only when no explicit mapper has been set yet (`Existential` / `EarlyQuiet<Existential>`), so `.map_event(f1).map_event(f2)` fails to compile instead of silently dropping `f1`. Add a `compile_fail` doctest.
- **Keep `0.10.x` agent consumers off unreleased `main` guidance (`README.md:164`):**
  - Update the agent prompt in `README.md` to reference the release-deployed `https://klaw.kixel.me/SKILL.md` (matching `llms.txt`) instead of `raw.githubusercontent.com/.../main/skills/klaw/SKILL.md`, so `0.10.x` users do not pick up unreleased `0.11.0` docs from `main` before `0.11.0` ships.
- **Verification:** Run `just fix`, `nix develop --command quest gate just ci`, `just site-check`, and verify `llms.txt` / `skills/klaw/SKILL.md` / `CHANGELOG.md` (`## [Unreleased]`) reflect the tightened builder signatures without bumping `Cargo.toml`.

## Related

- [release-0-11-0.md](/quest/m9/release-0-11-0.md) - publishes these breaking changes once `moq-dev/moq#14949` merges
