# [S] Report the replaying history when a model panics

## Goal

When production code panics inside `History::replay` (or `Machine::step`) — such as tripping a `debug_assert!` — surface the shortest event sequence being evaluated instead of aborting without the failing path.

## Plan

Dogfooding `klaw 0.6.0` on `hyperium/h2` with debug assertions enabled tripped `h2`'s own `debug_assert!` during `History::replay`, which aborted the test without printing the shortest history that triggered it.

In `src/history.rs` (and `src/lib.rs` for `Checker` where the current trace is available or replayable), attach the exact event path being evaluated when a user callback unwinds, following the choice in `## Waiting`. Add tests verifying a panicking `replay` / `invariant` / `quiet` reports the shortest failing history in both ordinary and `.audit()` runs without masking the original panic message.

## Waiting

- Maintainer: Choose how panics inside production callbacks (`replay`, `invariant`, `quiet`) are reported:
  - Re-panic with the shortest failing history path included in context (Recommended) - preserves panic semantics and non-breaking `Error` behavior while immediately printing the minimal reproducer
  - Catch the unwind and return `Broken { rule: "Panic", events }` for histories and `Violation { rule: "Panic", .. }` for `Checker` - lets callers inspect panics uniformly via `err.broken()`/`err.violation()`, changing panic behavior
