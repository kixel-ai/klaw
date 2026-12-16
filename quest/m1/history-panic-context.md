# [S] Report the replaying history when a model panics

## Goal

When production code panics inside `History::replay` (or `Machine::step`) — such as tripping a `debug_assert!` — surface the shortest event sequence being evaluated instead of aborting without the failing path.

## Plan

Dogfooding `klaw 0.6.0` on `hyperium/h2` with debug assertions enabled tripped `h2`'s own `debug_assert!` during `History::replay`, which aborted the test without printing the shortest history that triggered it.

In `src/history.rs` (and `src/lib.rs` for `Checker` where the current trace is available or replayable), catch or observe unwinds from user callbacks (`replay`, `events`, `invariant`, `quiet`, `step`, `transition`) and re-panic with the shortest failing event sequence included in the panic message, preserving panic semantics and non-breaking `Error` behavior. Add tests verifying a panicking `replay` / `invariant` / `quiet` (and `Machine::step`) reports the shortest failing event sequence in both ordinary and `.audit()` runs without masking the original panic message.

Decided 2026-12-16 (maintainer, `/quest-run`): ✅ re-panic with the shortest failing history/event path included in context (rejected: catching unwind and returning `Broken`/`Violation`).
