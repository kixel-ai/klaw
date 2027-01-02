# [XS] Decide whether cover_quiet skips broken quiet states

## Goal

Decide whether `cover_quiet` should be skipped on terminal states whose `quiet()` rule returns `Err` (matching `invariant()`'s short-circuit and preventing a panicking `cover_quiet` predicate from masking `ViolationKind::Quiet`), or preserve the existing contract tested by `tests/integration/history.rs:1730-1752` (`goals_are_asked_once`) and shared by `Machine` (`src/search.rs:864-873`, `src/parallel.rs:1215-1229`), and either implement the chosen change or delete this quest.

## Plan

- Remaining item deferred from the read-only audit quest after landing the capped `History` soundness, parallel `Visit::Capped` stall, redundant `events()`, `audit_merges` blame, and `Key: Clone` fixes in PR #315.
- If the decision is to skip `cover_quiet` when `quiet()` fails:
  - Skip `self.ask(..., true, ...)` when `verdict.is_err()` in `Evaluator::settle` (`src/history.rs:1493-1495`) and `Evaluator::settle_early` (`src/history.rs:1516-1518`), and return `Vec::new()` for `terminal_goals` when `quiet_rule.is_some()` in `Evaluator::observe_behavior` (`src/history.rs:1269-1284`).
  - If chosen cross-engine, also move `state.quiet()` ahead of `cover_quiet` in `src/search.rs:864-873` and `src/parallel.rs:1215-1229`.
  - Update `tests/integration/history.rs:1730-1752` (`goals_are_asked_once`) to match the new contract and add a regression test verifying a panicking `cover_quiet` predicate does not mask a `Quiet` violation across serial, parallel, watched, and eager settling.
- If the decision is to keep the existing contract: delete this quest.

## Waiting

- Maintainer: Should `cover_quiet` skip terminal states whose `quiet()` rule returns `Err`, or keep the existing contract tested by `tests/integration/history.rs:1730-1752` (`goals_are_asked_once`) and shared by `Machine` (`src/search.rs:864-873`, `src/parallel.rs:1215-1229`)?
  - Keep existing contract and delete this quest (Recommended) - preserves `tests/integration/history.rs::goals_are_asked_once`, keeps `History` consistent with serial and parallel `Machine`, and matches `src/coverage/test.rs:226` (goals assume the invariant; a failing `quiet()` still fails `check()` with `Error::Violation`, never returning a witness)
  - Skip `cover_quiet` when `quiet()` fails across both `History` and `Machine` - prevents a panicking `cover_quiet` predicate from masking `ViolationKind::Quiet` consistently across both engines, while updating `goals_are_asked_once` for the contract change
  - Skip `cover_quiet` when `quiet()` fails in `History` only - updates `src/history.rs` and `goals_are_asked_once` as originally proposed in the read-only audit, leaving `Machine` calling `cover_quiet` before `state.quiet()`
