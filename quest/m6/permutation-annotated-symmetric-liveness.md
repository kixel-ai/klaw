# [M] Support permutation-annotated symmetric liveness and document quotient global fairness

## Goal

Enable sound symmetry reduction under `.live()` for protocols with per-entity fairness classes (such as `WF(Deliver(peer_id))` across interchangeable peers) via permutation-annotated symmetry edges (Emerson-Sistla annotated quotient graphs), while explicitly documenting that existing `.quotient(key).live()` already handles symmetry-invariant global fairness classes.

## Plan

- Decided 2026-12-29 (maintainer, `/quest-plan`): ✅ **Document that `.quotient(key).live()` already covers symmetry-invariant fairness classes, and implement permutation-annotated symmetric liveness (Emerson-Sistla) in `m6` for per-entity fairness classes** — naive `.canonical(key).live()` is unsound when edges permute peer IDs (cycles can rotate starved entities), whereas tracking the canonicalizing permutation on each edge lets fair-SCC analysis check class orbits soundly under `.audit()` (rejected: defer per-entity symmetric liveness to `VISION.md` only).
- Document existing global-fairness symmetry cleanly:
  - Clarify in `src/lib.rs`, `llms.txt`, and `skills/klaw/SKILL.md` that models with symmetric peers and symmetry-invariant fairness classes (e.g., global `WF(Next)`) can use `.quotient(canonical_key).live()` today.
- Permutation-annotated symmetric liveness design (`src/matching.rs`, `src/liveness/`, `src/audit/`):
  - Define a minimal permutation/group-action interface (e.g. a small `Perm` / `SymmetryAction` or `Checker::symmetric_live(canonicalize, permute_class)` gated by `AuditReady`) where canonicalizing a concrete successor `next` yields `(key, perm)` mapping `next` to its representative's coordinate frame, and `permute_class(perm, class) -> class` applies that finite-group permutation to `Fair::Class`.
  - Store the compact edge permutation ID alongside edges in `StateGraph` (`src/liveness/graph.rs`) only when symmetric liveness is active (zero overhead on plain/quotient graphs).
  - Extend fair-SCC and lasso analysis (`src/liveness/fair.rs`, `src/liveness/lasso.rs`) using annotated-quotient fairness semantics (Emerson-Sistla / Gyuris-Sistla):
    - Track how composed permutations around cycles map each `Fair::Class` across its finite orbit so a cycle is fair iff every orbit-enabled weak/strong obligation is discharged across the unrolled concrete cycle.
    - Unroll violating annotated cycles cleanly back into a concrete, directly replayable `Trace` + `cycle` lasso on the original `Machine` (verified by `violation.replay()`).
  - Audit checks (`src/audit/`): verify group/permutation equivariance — concrete states sharing a key have equivariant invariants, quietness, property state predicates, step predicates, and permuted outgoing transitions and fairness classes; panic loudly with concrete counterexample paths on any equivariance violation.
- Verification:
  - Differential tests against unreduced brute-force and TLC oracles on random symmetric multi-peer WF/SF graphs (including cycle-rotating permutations that would fool naive canonicalization, overlapping WF+SF per-peer classes, and exact lasso replay verification on the concrete `Machine`).
- Verify with `nix develop --command quest gate just ci`, `just tlc-oracle`, `just eval-check`, and `just site-check`.

## Related

- [/quest/m6/lean-proofs-fair-scc-and-lasso.md](/quest/m6/lean-proofs-fair-scc-and-lasso.md) - formalizes the fair-SCC and lasso foundations
