# [M] Unify incremental History engine, fix panic context and HistoryWalkError, and restore strict differential tests

## Goal

Rework the `History` search engine and test suite landed in [PR #208](https://github.com/kixel-ai/klaw/pull/208) for `0.10.0`: keep the `History::init` + consuming `History::step` / `HistoryStep` / `Rules` / `walk_history` API while replacing the duplicated `search` / `search_incremental` implementation with one compact BFS engine, fixing panic formatting, unwind safety, and `HistoryWalkError` / `HistoryCommit` polish, and restoring strict serial-vs-parallel and oracle differential assertions.

## Plan

- Decided 2026-12-29 (maintainer, `/quest-plan`): ✅ **Keep the `History`/`walk_history` API; rewrite the engine into one compact search, fix panic formatting/`HistoryPool` guard/`HistoryWalkError` derives, and restore strict differential tests in `m4` for `0.10.0`** — preserves the `VISION.md` anti-misuse API win without re-churning 31 files twice, while fixing every correctness, memory, UB, and test-integrity regression from PR #208 (rejected: revert PR #208 outright and re-implement from scratch; patch only panic messages/derives/`HistoryPool` while leaving the duplicated engine and loosened tests).
- Decided 2026-12-30 (maintainer, `/quest-plan`): ✅ **Fold remaining PR #208 `walk_history`, `HistoryStep`/`Transition`, and `04-history-replay` eval-task cleanups into this quest** — ships `0.10.0` with fail-closed `HistoryCommit::done()`, consistent panic context across `walk_history`, and no stale `"replay"` prompt wording (rejected: leave these `#208` gaps unfixed for a later release).
- Unify `src/history.rs::search` and `search_incremental` into a single `Node { parent: u32, event: E }`-backed BFS loop:
  - Delete `search_incremental`, `IncrementalEntry`, and the dummy `ahead(&Level { parents: 0..0, ... }).is_empty()` sentinel probe in `src/history.rs:1287-1305` and `src/history/threads.rs:259-266,305-312`.
  - Keep memory bounded: store compact `Node` parent links rather than cloning full `Vec<E>` paths and offer vectors per entry, and never hold live `H::State` values across an entire wide single-offer BFS level. Carry at most one live `H::State` along a single-parent/single-offer chain (or consume an already-held state on a parent's final offer) so branching models do not accumulate unbounded live futures/connections in RAM.
  - Delete the unreachable `"the empty history is disabled"` panic (`src/history.rs:1340`) and fix the garbled rustdoc on `Histories::check` (`src/history.rs:720-723`, removing the broken `"or if a refused step breaks a rule\nbroke a rule"` text).
  - Keep `distinct()` linear-scan honestly documented (since `History::Event` requires `Eq`, not `Hash`).
- Fix `src/history/threads.rs`:
  - Remove the eager `replay_native_clean(path)` before the offer loop in `extend` (`src/history/threads.rs:394`), which saved zero replays on `offer_count >= 1` while doubling replays on early stop (`level.past`, `Broken`, `Find`) and wasting a replay on empty-offer `!settles`. Replay lazily only for the actual offers/quiet check needed.
  - Make `HistoryPool::run` (`src/history/threads.rs:74-114`) unwind-safe: guarantee `crew.finish(0, active)` / worker synchronization via an RAII guard (or remove raw `*const ()` pointers to stack-local `&Level`) so a thread-0 unwind can never leave workers reading a dropped `Level`.
  - Deduplicate the `budget` / `parents` calculation repeated between `spread` and `HistoryPool::run`.
- Fix `History` panic context formatting and `walk_history` unwind/panic parity across `src/history.rs` (`step_native`, `replay_native_clean`, `Evaluator::replay`, `walk_history`, `HistoryWalk::apply`, `HistoryWalk::rebuild`):
  - Pass the prefix **before** `event` (not the path already containing `event`) to `panic::context("`step`", &prefix, Some(event))`, matching `Checker` and `Walk` so `step` panics never duplicate the failing event.
  - Pass `None` as the event argument to `panic::context("`invariant`", &path, None)` in `step_native` and `HistoryWalk::apply` so audited and unaudited `invariant` panics format identically (`"klaw: `invariant` panicked after events [...]"`).
  - Wrap `model.init(&mut rules)` in `walk_history` (`src/history.rs:146-156`) and `init`/`step` in `HistoryWalk::rebuild` (`src/history.rs:349-362`) with `panic::blame(..., || context(...))` so panics match `Histories::check`; ensure `HistoryWalk::step` (`src/history.rs:230-255`) handles a panic inside `apply` cleanly (not leaving `self.state = None` to trigger an internal `"history walk state"` panic on later inspection, e.g., catching unwind to restore or documenting/panicking cleanly without exposing internal `.expect` messages).
  - Remove the workaround in `tests/integration/panic.rs:475-496` (`expected.replace(" panicked on B after", " panicked after")` and duplicated `B` expectation) and assert exact parity across serial, audited, threaded, and `walk_history` runs.
- Polish the `History` public API, fail-closed `Transition` semantics, and cold-start task docs:
  - Derive `Clone, PartialEq, Eq` on `HistoryWalkError<E>` (`src/history.rs:169-177`), matching `WalkError`, `Refusal`, `NotQuiet`, and `Violation`.
  - Make `HistoryStep`/`HistoryCommit` fail closed (`src/history.rs:62-90`) mirroring `Outcome.accepted` in `src/step.rs`: stop calling `Transition::accepted()` inside `HistoryStep::refuse()` (use a distinct `Transition::refused()` or `Transition::new()`), keep `*output = Some(state)` in `commit()` so `commit()` can still return `&'a S`, track a separate `accepted: bool` flag set only by `HistoryStep::accept()` and `HistoryCommit::done()` with every reader checking `accepted` rather than `output.is_some()`, and add `#[must_use = "finish the accepted step with .done()"]` on `HistoryCommit` (`src/history.rs:94`), matching `Commit`.
  - Add `HistoryWalk::taken(&self) -> usize` (matching `Walk::taken`).
  - Clean up stale `"replay"` phrasing in `eval/cold-start/tasks/04-history-replay/prompt.md` (and `eval/cold-start/README.md`, keeping or updating the task slug consistently with `just eval-check`).
- Restore strict differential test integrity:
  - Restore `assert_eq!(many, one)` in `src/history/test.rs:420` (reversing PR #208's loosening to `ended_kind(&many) == ended_kind(&one)`).
  - Restore exact replay/evaluation accounting assertions in `src/history/test.rs:124` and `Oracle::expect_coverage` in `tests/integration/history.rs:277` (removing the discarded `let _ = ...` calls at lines 690, 739, and 748).
  - Add direct non-`Clone` incremental `History` differential tests (not wrapped in `ReplayHistory`/`NativeModel`) covering branching, refusal, quiet settling, `max_histories`, `on_progress`, parallel threads, and `walk_history` prefix restoration after refusal or violation.
- Verify with `nix develop --command quest gate just ci`, `just eval-check`, and `just site-check`.

## Related

- [/quest/m4/release-0-10-0.md](/quest/m4/release-0-10-0.md) - gated on this quest before publishing `0.10.0`
- [/quest/m4/polish-builder-api-and-docs.md](/quest/m4/polish-builder-api-and-docs.md) - companion `0.10.0` API cleanup
