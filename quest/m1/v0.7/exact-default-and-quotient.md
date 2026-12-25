# [M] Default to exact matching and add fair bisimulation .quotient()

## Goal

Default `Checker` to exact `Eq` state matching (making 128-bit lossy fingerprinting an explicit `.fingerprint()` opt-in) so valid Rust partial `Hash` implementations can never silently drop states, and add a fair-bisimulation `.quotient(f)` projection usable with `.live()` and verified by `.audit()` so callers no longer stuff projections into manual `PartialEq`/`Hash` impls that blind `.audit()`.

Non-goals: supporting peer-permutation `.canonical(f)` under `.live()` (where fairness class names permute); adding a borrowed `StateKey` trait.

## Plan

Settled design choices:

- **Default matching mode**: ✅ Default `Checker` to exact (`Eq`) matching (keeping `Machine: Clone + Eq + Hash` so exact uses fast `HashTable<M>` and partial `Hash` is 100% sound) and expose `.fingerprint()` for opt-in 128-bit lossy hashing (documented as requiring `Hash` to feed every field `Eq` compares); remove `.exact()`.
- **Quotient key shape**: ✅ Owned closures `F: Fn(&M) -> K where K: Clone + Eq + Hash` on both `.quotient(f)` and `.canonical(f)` (rejected: adding a zero-alloc borrowed `StateKey` trait with extra generic machinery).

Implementation:

1. **Flip default matching to `Exact` and add `.fingerprint()` (`src/lib.rs`, `src/matching.rs`, `src/liveness.rs`, `bench/`)**:
   - Change `Checker`'s matching flag to default to exact (`Eq`) matching (`fingerprint: bool`, defaulting to `false`), replacing `.exact()` with `.fingerprint()`.
   - Update `bench/compare/` and `bench/state-matching/` harnesses to opt into `.fingerprint()` explicitly for fingerprint benchmarks (while keeping exact benchmark comparisons intact).
   - Update `src/lib.rs` docs explaining that exact matching is the safe default and `.fingerprint()` trades collision immunity + partial-`Hash` tolerance for 1.4–2.8× lower memory on large models where `Hash` covers every `Eq` field.
2. **Add fair-bisimulation `.quotient(f)` usable with `.live()` (`src/lib.rs`, `src/matching.rs`, `src/liveness.rs`, `src/audit.rs`)**:
   - Distinguish symmetry reduction (`.canonical(f)`, safety-only because fairness classes may rename across peers) from bisimulation quotienting (`.quotient(f)`, allowed on both safety and `.live()` because equivalent states share the exact same unrenamed fairness classes, e.g., clamping saturated timestamps or dropping reaped tasks/replay history).
   - Represent this cleanly in the `Canonical` marker/wrapper (e.g., `Quotient<F>` vs `Symmetry<F>` / `Identity`, where `LiveCanonical` is implemented for `Identity` and `Quotient<F>`, while `.canonical(f)` still compile-fails with `.live()`!).
   - Parameterize `Graph` in `src/liveness.rs` over `C: LiveCanonical<M>` (`States<C::Key, K, u32>`), so `.quotient(f).live(&props)` merges quotient-equivalent states into one graph node and replays lassos using concrete states via `C::key(&next)` lookups.
   - **Preserve intra-class non-stuttering steps (never collapse `next != state` into a stutter)**:
     - Only concrete `next == state` is a stutter and skipped by `Graph::step`.
     - Any concrete step with `next != state` whose target shares the source's quotient key (`to == from`) MUST be recorded as a self-edge `(from -> from, class)` with its `steps_settle` predicate mark in `Graph::edges` (otherwise a fair intra-class cycle like `a <-> a'` taking weakly fair class `C` or failing `steps_settle` forever would be dropped, causing false passes!).
     - Ensure `Tally::count`, `Tarjan`, `Graph::cycle`, and `Graph::replay` handle recorded self-edges cleanly (e.g. `Graph::cycle` allows taking a needed self-edge at `at == entry` rather than exiting early while `todo` is non-empty, and `Graph::replay` steps the concrete state along the matching `(to, class)` edge even when `to == from`, picking a concrete non-stuttering step `next != state`).
   - In `src/audit.rs`, when running `.quotient(f).audit()` (for safety or `.live()`):
     - Extend `Behavior` for quotients to record `property_marks` (for `live`) and `successors` including `(target_key_id, verdict, fairness_class, step_preds)` for every concrete non-stuttering step (`next != state`), **including intra-class edges where `target_key_id == group`**, plus verifying `invariant`, `quiet`, and `goals` agree across every concrete state in the quotient class.
     - Note: in `audit.rs`, compare concrete states using concrete `M::eq` while keying `representatives` by quotient key `K`, so an unsound quotient that drops a transition-, fairness-, or property-relevant field fails `.audit()` loudly!
3. **Verify**:
   - Differential tests proving `checker(Colliding).check()` now catches `NoThree` by default without extra flags, while `.fingerprint()` reproduces the documented 128-bit fingerprint behavior and `.fingerprint().audit()` panics on the hash collision.
   - Exhaustive differential oracle tests over random finite graphs with bisimulation quotients proving `.quotient(f).live(&props)` agrees 100% with unreduced `.live(&props)` on verdicts, stem lengths, and concrete replayed lassos (both `Exact` and `.fingerprint()`), explicitly including intra-class fair cycles (`a <-> a'` sharing key `[a]` with weakly fair class `C` on `a -> a'`, `a' -> a`, `a -> b`, `a' -> b` breaking `eventually(b)`) and intra-class `steps_settle` violations.
   - Audit negative-control tests in `tests/audit.rs` proving `.quotient(f).audit().live(&props)` catches: (a) quotient merging states with different fairness classes (including intra-class steps), (b) quotient merging states with different property predicates or `steps_settle` verdicts, (c) quotient merging states with different successor quotient keys; and `compile_fail` doctest confirming `.canonical(f).live(&props)` still fails to compile.

Public API: breaking (`.exact()` replaced by exact-by-default + opt-in `.fingerprint()`; adds `Checker::quotient`). Wire: none.

## Required

- [Redesign Fair with Fairness enum, audit liveness contracts, and forbid empty live()](/quest/m1/v0.7/fair-and-liveness-audit.md) - `audit.rs` fair-bisimulation checks build on `Fairness<C>` and liveness auditing

## Related

- [Fix audit() unbounded canonical loop and add bounded audit](/quest/m0/audit-canonical-bounds.md) - ensures bounded `.quotient().audit()` terminates on infinite concrete fibers
- [De-genericize Wide 128-bit visited tables](/quest/m1/wide-visited-tables.md) - optimizes the `Wide` tables backing `.fingerprint()` in `src/matching.rs`
