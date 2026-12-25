# [S] Check overlapping fairness classes against TLC

## Goal

Extend `tests/tlc_oracle.rs` so random differential tests against `TLC` generate edges carrying multiple overlapping fairness classes (such as `WF_s(Next) /\ SF_s(A)` and outcome-dependent fairness) instead of at most one class per edge, directly verifying `0.7.0`'s multi-class `Fair::fairness` semantics against TLC.

Non-goals: changing `klaw`'s `Fair` trait or liveness engine; moving `tlc-oracle` out of `tier = "nightly"`.

## Plan

Settled design choices:

- **Extend `Edge` to a class bitmask/set in `tests/tlc_oracle.rs`**: ✅ Replace each random `Edge`'s single optional class with a small bitmask/set of classes (`0..=3` classes per edge, including mixed weak and strong classes on the same edge), keep TLC's existing per-class action emission unchanged except for filtering edges by set membership, and add explicit regression cases covering `WF_s(Next) /\ SF_s(Loop)` and outcome-dependent fairness (rejected: adding a second separate TLC harness binary, which duplicates TLC runner plumbing).

### Implementation

1. **Multi-class edges in `tests/tlc_oracle.rs`**:
   - Change `Edge::class: Option<usize>` in `tests/tlc_oracle.rs` to a bitmask `classes: u8` over `0..CLASSES` (`CLASSES = 3`, so each edge carries 0..=3 classes).
   - Update `Graph::random` so edges draw arbitrary class bitmasks (`0..(1 << CLASSES)`, including cases where a coarse weak class overlaps a narrower strong class on the same edge).
   - Update `impl Fair for At<'_>` (`fairness(&self, event: &usize, next: &Self, out: &mut Vec<Fairness<usize>>)`) to push every `class` whose bit is set in `self.graph.edges[*event].classes` (as `Strong` or `Weak` per `self.graph.strong[class]`, verifying `next.node == edge.to`), plus add a control/variant exercising outcome-dependent fairness where `next` selects classes.
   - Update TLC's `.tla` action filter (`edges.iter().filter(...)` per class) to include every edge where `(edge.classes >> class) & 1 == 1`.
2. **Planted overlapping-fairness controls (`controls()` in `tests/tlc_oracle.rs`)**:
   - Add deterministic controls covering `WF_s(Next) /\ SF_s(Loop)` on `0 <-> 1`, `0|1 -> 2` (`<>(s = 2)` must fail with a fair lasso in both `klaw` and `TLC`) and outcome-dependent fairness, asserting identical verdicts and replayable lassos.

### Verification

- Run `just tlc-oracle` (`nix develop --command quest test --tier nightly --only tlc-oracle`) and verify all random overlapping-fairness cases and deterministic controls match TLC with zero mismatches.
- Run `just ci` (`tier = "gate"` remains JVM-free and green, and `tests/tlc_oracle.rs`'s JVM-free klaw checks pass).

Public API: none. Wire: none.

## Required

- [Support overlapping and next-state fairness in Fair::fairness](/quest/m1/v0.7/overlapping-fairness.md) - allows one step to push multiple fairness classes and read `next`

## Closes

- [#110](https://github.com/kixel-ai/klaw/issues/110)

## Related

- [Schedule nightly CI workflow and adopt setup-nix](/quest/m0/nightly-workflow-and-setup-nix.md) - runs `tlc-oracle` automatically every night
