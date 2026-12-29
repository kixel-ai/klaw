# [S] Allow symmetry reduction (.canonical) on graph .properties()

## Goal

Unlock `Checker::canonical(key).properties(&[...])` on one and several threads so symmetric multi-peer models can check recoverability, step deadlines, and past-time rules without giving up symmetry reduction.

## Plan

- Split `matching::LiveCanonical<M>` (`src/matching.rs`) into:
  - `GraphCanonical<M>`: implemented for `Identity`, `Quotient<F>`, and `Symmetry<F>` (used by `Checker::properties`, since `Graph` properties—`recoverable`, `can_reach`, `*_within`, `once`, `historically`, `since`—read no fairness classes and no step predicates, and are preserved by graph isomorphism/symmetry).
  - `FairCanonical<M>`: implemented for `Identity` and `Quotient<F>` only (used by `Checker::live`, since symmetry may rename fairness classes).
- Ensure `audit()`, `audit_limit()`, and `audit_merges()` under `.canonical(key).properties(&[...])` check that every `Graph` property's state predicates agree across states sharing a canonical key (and fail loud when a user supplies an asymmetric predicate).
- Add differential oracle tests (`src/oracle.rs` and `tests/`) verifying that `.canonical(key).properties(...)` matches unreduced `properties(...)` on 1 and N threads, exact and `.fingerprint()`, for every `Graph` property kind—including shortest counterexample trace lengths and replay validity.
- Update compile-fail doctests in `src/liveness.rs`, plus `llms.txt`, `skills/klaw/SKILL.md`, and rustdoc to document `.canonical(key).properties(...)` support while keeping `.canonical(key).live(...)` compile-fail (`E0599`).
- Verify with `nix develop --command quest gate just ci`.

## Related

- [/quest/m2/modular-audit.md](/quest/m2/modular-audit.md) - refactors `src/audit.rs` where symmetry/property checks live
