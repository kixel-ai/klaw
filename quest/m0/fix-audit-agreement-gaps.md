# [S] Close audit soundness gaps on key Clone, determinism order, and step goals

## Goal

Close the verified false-negative and ordering gaps in `src/audit/agreement.rs`, `src/audit/determinism.rs`, and `src/audit.rs` so `audit()` validates `Clone` consistency on reduced keys, reports nondeterministic `events()` before duplicate-event panics, and avoids spurious `next.invariant()` / `step_goals` evaluation.

## Plan

- Decided 2026-12-31 (orchestrator, `/quest-plan`): ✅ **Drop frontier fingerprint-collision tracking under `audit_limit`/`max_depth` and fix the three verified `audit()` gaps (`Agreement::key` `Clone` check, determinism-before-duplicates, and `step_goals` evaluation)** — `audit_limit` explicitly disclaims states past the limit and `max_depth` never admits colliding frontier states, whereas unvalidated `K::clone` can corrupt `Dense<K>` / `Sample` directly (rejected: record un-admitted frontier keys in `Agreement::fingerprints`).
- **Validate `Clone` consistency on reduced key types `K` (`src/audit/agreement.rs:76-110`):**
  - When `C::REDUCED`, check `let cloned = first.clone();` satisfies `cloned == first` and `Wide::probe(self.engine, &cloned) == hash` inside `Agreement::key`, catching key types whose `Clone` drops or mutates fields compared by `Eq` or hashed by `Hash`.
- **Check determinism before duplicate events (`src/audit/determinism.rs:226-231`):**
  - Move `same(&events, &again, ...)` *before* the duplicate-event assertion so a nondeterministic `events()` that happens to emit a duplicate on call 1 reports nondeterminism rather than misleadingly blaming duplicates.
- **Tighten `Checks::step_goals` and `audit.rs` step handling (`src/audit/determinism.rs:252-259`, `src/audit.rs:177-189`):**
  - Do not run `next.invariant()` inside `Checks::step_goals` when no step goals are registered (only state-only `cover` goals exist) or when `next` is past bounds and not needed for reduced-key behavior comparison. When skipping evaluation on healthy steps with only state-only goals, return one `false` per registered goal (or update `Names::step` at `src/audit/behavior.rs:144-146` in the same change) so audit failure messages never print `"too broken to ask a goal"` on healthy steps.
  - Check whether `audit.rs:178` should skip calling `canonical`/`quotient` key closures on broken-step targets (`!kept`) when `C::REDUCED` (preserving `Reduction` comparison of broken-step verdicts without passing invalid post-violation concrete states into user key closures where `search.rs` never keys them); add tests documenting the exact contract.
- **Verification:** Add unit/integration tests in `tests/integration/audit.rs` for (a) a `canonical`/`quotient` key type whose `Clone` corrupts `Eq` or `Hash`, (b) a nondeterministic `events()` that also returns duplicates on its first call, and (c) state-only `cover` goals not invoking `next.invariant()` redundantly inside `step_goals`. Run `nix develop --command quest gate just ci`.

## Related

- [/quest/m8/release-0-10-1.md](/quest/m8/release-0-10-1.md) - ships these fixes in `0.10.1`
