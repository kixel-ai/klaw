# [M] Add opt-in .audit() runtime model contract validation

## Goal

Add an opt-in `.audit()` builder modifier on `Checker` and `Histories` that validates `klaw`'s silent model-soundness assumptions at runtime—incomplete `Hash`, nondeterministic transitions/replays/rules, and unsound `.canonical()` reductions—and panics loudly with a concrete diagnostic when a model breaks its contract.

Non-goals: static compile-time purity analysis (handled by `kixel-ai/rust2`'s `rust-pure`), or changing pass/fail verdicts on sound models.

## Plan

Decided 2026-12-12 (maintainer, `/quest-plan`):
- ✅ Opt-in `.audit()` checking `Hash`/`Eq` agreement, `events`/`step`/`replay`/rule determinism, and `.canonical()` soundness (rejected: `Hash`-only check inside `.exact()`; deferring auditing).
- ✅ Builder modifier `.audit()` composing with `check`/`find`/`live`/`canonical`/`cover`/bounds and panicking loudly on broken model contracts, matching existing refusal/replay panics (rejected: a separate terminal `.audit()` method returning `Result<Stats, AuditError>`).

Implementation:
- Add `.audit()` on `Checker` and `Histories`, composing with `.check()`, `.find()`, `.live()`, `.canonical()`, `.cover()`, `.max_states()`, and `.max_depth()`.
- Checks performed in `.audit()` mode:
  1. **`Hash`/`Eq` completeness (`Checker`):** run exact matching (`Eq`) while indexing each admitted state (or canonical key) by its 128-bit SipHash fingerprint; if two unequal states/keys produce the same 128-bit fingerprint, panic showing both values (catches custom `Hash` omitting fields that `Eq` compares).
  2. **Determinism (`Checker` and `Histories`):** re-evaluate `events()`, `step()`, `invariant()`, `transition()`, `quiet()`, and `History::replay()` to confirm repeated evaluations return identical event sequences, enabledness, resulting states/outputs, and rule verdicts; panic naming the operation and both results on divergence.
  3. **Symmetry soundness (`Checker::canonical`):** when a reached state maps to an already-seen canonical key and differs from the representative state (`state != rep`), verify both states produce the same `invariant()` and `quiet()` verdicts and that their enabled steps reach the same canonical successor keys with matching `transition()` verdicts; panic showing both states and the mismatch if not.
- Verify with tests that every audit check fails loudly on deliberately broken models (incomplete `Hash`, nondeterministic `events`/`step`/`replay`/`invariant`, unsound `.canonical()` key) and passes with identical verdicts, stats, and traces on sound models compared against non-audit `.exact()` runs.

## Required

- [Support History::quiet terminal states in bounded history checks](/quest/m1/history-quiet.md) - audit `History::quiet` determinism alongside `replay` and `invariant`
- [Add single-pass named .cover() goals with shortest witnesses](/quest/m1/coverage-goals.md) - ensure `.audit()` composes cleanly with `.cover()`
