# [M] Modularize src/audit.rs and harden Eq/Hash sampling

## Goal

Decompose the 325-line `validate()` monolith in `src/audit.rs` into small, composable, single-responsibility audit passes and extend `Eq`/`Hash` conflict detection past the first 256 states without weakening existing deterministic guarantees or public audit APIs.

## Plan

- Split `src/audit.rs` (`validate()` lines 484–809) into focused internal modules/passes:
  - Determinism & purity checks (`events`, `step`, `invariant`, `transition`, `quiet`, `goals`, `temporal`).
  - `Eq`/`Hash` agreement and fingerprint collision checks.
  - Reduction checks (`canonical` symmetry vs `quotient` bisimulation, plus `audit_merges` one-step representative checks).
  - Behavior diff formatting (`Behavior` / `Names` diagnostic explanations).
- Keep the existing fixed first-256 `Sample` (`SAMPLED = 256`, added after #115) **intact** so any conflict with states `0..256` is still deterministically caught, and **add** a second fixed-seed reservoir (e.g., 256 slots via SplitMix64) over states past 256 to provide probabilistic `Eq`/`Hash` conflict detection across deeper states with bounded lookup cost.
- Keep all existing diagnostic panic messages, `audit()`, `audit_limit(n)`, and `audit_merges()` semantics intact; ensure all existing audit unit and integration tests (`src/audit/test.rs`, `tests/audit.rs`) pass unchanged and add regression tests for both (a) a late state (>256) conflicting with an early state (<256), and (b) two conflicting states both past state 256.
- Verify with `nix develop --command quest gate just ci`.

## Related

- [/quest/m2/canonical-graph-properties.md](/quest/m2/canonical-graph-properties.md) - adds symmetry property auditing in `src/audit.rs`
