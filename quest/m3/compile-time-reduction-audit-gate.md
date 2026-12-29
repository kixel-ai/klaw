# [M] Require explicit audit or opt-out for canonical, quotient, and fingerprint searches

## Goal

Make silently running a soundness-weakening `Checker` mode (`.canonical()`, `.quotient()`, or `.fingerprint()`) without auditing unrepresentable at compile time—mirroring `Histories`'s required depth policy—while rejecting silent `.audit_limit(0)` no-ops, blocking silent audit overwrites, and checking `Clone`/`Eq`/`Hash` agreement on reduced concrete states.

## Plan

- Decided 2026-12-29 (afk, /quest-afk): ✅ **Compile-time audit gate (`Exact` / `Unaudited` / `Audited` / `Assumed`) on soundness-weakening modes only** — Keep plain exact `klaw::checker(init).check()` zero-ceremony (`Exact`), and transition to `Unaudited` whenever `.canonical(key)`, `.quotient(key)`, or `.fingerprint()` is enabled without an audit. Terminal methods (`check`, `live`, `properties`, `find`, `find_quiet`, `find_step`) fail to compile (`E0599`) on `Unaudited` until the caller selects `.audit()`, `.audit_merges()`, `.audit_limit(n)`, or `.assume_sound()`. Calling `.audit*()` before `.canonical()`/`.quotient()`/`.fingerprint()` stays `Audited` so builder order stays flexible, while chaining another weakening mode after `.assume_sound()` re-arms `Unaudited` so assuming one reduction sound never silently excuses a later `.fingerprint()` (rejected: silently run a default bounded prefix audit like `audit_limit(256)` on every search, which gives false confidence on large models, changes callback counts, and adds hidden overhead; require `.audit()` on exact searches too, adding ceremony where no soundness assumption is weakened; fold `Assumed` back into `Exact`, which would mislabel an assumed-sound fingerprinted search as `Exact`).
- Decided 2026-12-29 (afk, /quest-afk): ✅ **Reject `.audit_limit(0)` and second `.audit*()` calls** — Panic loud if `audit_limit(0)` is called (matching `.threads(0)`), and gate `.audit()`, `.audit_limit(n)`, `.audit_merges()` so calling a second audit method on an already-`Audited` or `Assumed` checker fails to compile (`E0599`) instead of silently weakening `.audit()` to `.audit_limit(n)` ("last setting wins"). Gate `.assume_sound()` strictly on `Unaudited` so meaningless `.assume_sound()` on an exact or audited checker fails to compile (rejected: keep "last audit setting wins" and silent `audit_limit(0)` no-op).
- Implement audit-policy type-state on `Checker` (`src/lib.rs`, `src/audit.rs`, `src/coverage.rs`, `src/liveness.rs`):
  - Add defaulted marker parameter `A = Exact` on `Checker<'a, M, S = Full, C = Identity, A = Exact>` (preserving `Checker<'_, M>` for default callers) with public zero-sized marker structs `Exact`, `Unaudited`, `Audited`, and `Assumed` (re-exported cleanly without clashing with `pub(crate) matching::Exact`).
  - Define sealed helper traits:
    - `AuditReady` (implemented for `Exact`, `Audited`, `Assumed`; not `Unaudited`) gating `check`, `live`, `properties`, `find`, `find_quiet`, `find_step`.
    - `WeakenAudit { type Next; }` mapping `Exact -> Unaudited`, `Unaudited -> Unaudited`, `Assumed -> Unaudited`, and `Audited -> Audited` for `.canonical()`, `.quotient()`, and `.fingerprint()`.
    - `CanAudit` (implemented for `Exact` and `Unaudited`; not `Audited` or `Assumed`) gating `.audit()`, `.audit_limit(n)`, and `.audit_merges()` (the latter still also requiring `C: matching::Reduced`).
  - Expose `pub fn assume_sound(self) -> Checker<'a, M, S, C, Assumed>` only on `Checker<'a, M, S, C, Unaudited>`, documenting that it opts out of auditing when the reduction or `Hash` implementation was already audited on a smaller instance.
  - Assert `max_concrete_states > 0` in `Checker::audit_limit` with a clear panic message.
- Close the reduced-mode `Clone`/`Eq`/`Hash` check gap in `src/audit/agreement.rs`:
  - Check `state.clone() == state` and `hash(state.clone()) == hash(state)` for concrete states in `C::REDUCED` mode as well as `Identity` mode (`src/audit/agreement.rs:79-99` currently checks only the key's `Clone`/`Eq`/`Hash` when reduced).
- Add compile-fail doctests (`E0599`) paired with positive checks proving the `AuditReady` gate itself (not another bound) rejects unaudited searches:
  - Unaudited `.canonical(k).check()`, `.quotient(k).live(...)`, `.quotient(k).properties(...)`, and `.fingerprint().check()` fail to compile, paired with passing `.audit()` equivalents (and once `/quest/m2/canonical-graph-properties.md` lands, pair compile-fail `.canonical(k).properties(...)` with passing `.canonical(k).audit().properties(...)`).
  - `.canonical(k).assume_sound().fingerprint().check()` fails to compile (re-arming after `.assume_sound()`).
  - `.audit().audit_limit(10)` and `.canonical(k).audit_merges().audit()` fail to compile.
  - `checker(init).assume_sound()` and `checker(init).audit().assume_sound()` fail to compile.
  - Both `.audit().canonical(k).check()` and `.canonical(k).audit().check()` compile and audit properly.
- Update `examples/` (`examples/parallel_symmetry.rs` uses `.assume_sound()` on the already-audited parallel run), `bench/compare/models/`, `site/wasm`, `eval/cold-start/`, `tests/` (replacing silent `audit_limit(0)` and unaudited reduction/fingerprint calls with explicit `.audit*()` or `.assume_sound()`; for tests that toggle `.fingerprint()` at runtime across `Exact` vs `Assumed` branches—such as `tests/integration/{liveness,recover,deadline,past}.rs`—either audit both branches so both have type `Audited`, or invoke a generic helper separately on each branch rather than unifying `Exact` and `Assumed` in one `if` expression), `README.md`, `llms.txt`, `skills/klaw/SKILL.md`, and rustdoc.
- Verify with `nix develop --command quest gate just ci`, `just eval-check`, and `just site-check`.

## Related

- [/quest/m2/canonical-graph-properties.md](/quest/m2/canonical-graph-properties.md) - `.canonical().properties()` is gated by the same `AuditReady` bound
- [/quest/m3/checker-api-ergonomics.md](/quest/m3/checker-api-ergonomics.md) - shares `Checker` marker parameter layout (`S`, `C`, `A`, goal marker)
- [/quest/m3/release-0-9-0.md](/quest/m3/release-0-9-0.md) - ships this breaking change in `0.9.0`
