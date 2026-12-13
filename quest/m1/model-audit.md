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
  1. **`Hash`/`Eq` completeness (`Checker`, non-`.exact()` only):** track visited states with exact `Eq` matching internally, and when the caller did not opt into `.exact()`, also index each admitted state (or canonical key) by its 128-bit SipHash fingerprint; panic showing both values if two unequal states/keys produce the same 128-bit fingerprint (catches custom `Hash` omitting fields that `Eq` compares without false positives on sound `.exact()` models with a deliberately coarse `Hash`).
  2. **Determinism (`Checker` and `Histories`):** stay within the existing trait bounds—re-evaluate `events()`, `step()`, `invariant()`, `transition()`, `quiet()`, and `History::replay()` to confirm repeated evaluations agree on offered event lists (via `Debug` on `Machine::Event`, `Eq` on `History::Event`), enabledness, resulting states (`Eq`), outputs (via `Debug`), and rule/goal verdicts (without adding `Eq` or `Debug` bounds to `History::Observation`); panic naming the operation and both results on divergence.
  3. **Symmetry soundness (`Checker::canonical`):** expand the full reachable **concrete** state graph under exact `Eq` state matching (do not prune states whose canonical key was already seen, so an asymmetric deeper successor cannot be hidden by matching immediate successor keys). Group reachable concrete states by canonical key and verify every state agrees with its key's representative on `invariant()`, `quiet()`, active `find`/`.cover()` goal predicates, and canonical successor key sets plus `transition()` verdicts; panic showing both states and the mismatch if not.
- Verify with tests that every audit check fails loudly on deliberately broken models (incomplete `Hash` without `.exact()`, nondeterministic `events`/`step`/`replay`/`invariant`, unsound `.canonical()` key including a deeper asymmetric successor hidden behind matching immediate successor keys and an asymmetric `find`/`.cover()` predicate), that `.exact().audit()` passes on a sound coarse-`Hash` model without false positives, and that sound models return identical verdicts and traces to non-audit runs.

## Required

- [Support History::quiet terminal states in bounded history checks](/quest/m1/history-quiet.md) - audit `History::quiet` determinism alongside `replay` and `invariant`
- [Add single-pass named .cover() goals with shortest witnesses](/quest/m1/coverage-goals.md) - ensure `.audit()` composes cleanly with `.cover()`
