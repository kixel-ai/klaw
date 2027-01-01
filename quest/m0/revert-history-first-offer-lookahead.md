# [M] Revert History first-offer lookahead and simplify search

## Hosts

- linux - `just tsan` and paired Linux `VmHWM` `bench/compare` measurements require Linux
- x86_64 - `just tsan` requires Linux x86-64

## Goal

Revert PR #254 (`1e8d0d3`, History first-offer lookahead) while preserving PR #239's flat offer buffers and `eager_quiet`, restore clean `Drop`, `.cover()`, and single-threaded panic semantics, gate `eager_quiet` under `on_progress`, and decompose `src/history.rs`'s `search()` monolith and duplicated `Full`/`Parallel` entrypoints.

## Plan

- Decided 2027-01-01 (maintainer, `/quest-plan`): ✅ **Revert PR #254 (`1e8d0d3`) and drop `quest/m8/harden-history-lookahead-fanout-and-coverage.md` (#270 / PR #280), keeping only the `justfile` sanitizer filter fix in a dedicated sanitizer quest** — lookahead delivered only ~1.21× on one unkeyed/unaudited/uncapped/no-progress workload at +11–13% peak RSS while pushing `src/history.rs` to 2,191 LOC, regressing terminal first offers (bypassing `eager_quiet`), doubling peak offer-buffer RAM for non-tiny events, weakening `.cover()` and `State::drop` semantics, introducing single-threaded speculative stderr panic printing, and creating wide-level fan-out starvation and `Tag::GoalPanic` complexity (rejected: keeping PR #254 and piling #270's fan-out heuristic and `Tag::GoalPanic` variant onto it).
- **Remove first-offer lookahead cleanly (`src/history.rs`, `src/history/threads.rs`):**
  - Remove `Peeked`, `Ahead`, `Evaluator::peek`, `LOOKAHEAD_OFF`, `without_lookahead`, `current_peeked_*` / `next_peeked_*` buffers, and lookahead branches in `search()` and `threads::extend()`.
  - Collapse `Tag` back to the minimal quiet-settlement tag (preserving PR #239's `eager_quiet` and flat offer buffers, as well as PR #254's lazy `distinct` iterator and `u32` offer offsets if they stay clean and independent of lookahead).
  - Gate `eager_quiet` inside `Evaluator::watched_by` (`on_progress`) so stopping a search from `on_progress` never evaluates or prints panics for level-$L$ empty-offer `quiet()` callbacks ahead of their settling turn.
  - Restore the strict `.cover()` "at most once per history" contract, `State::drop` parity, and single-threaded panic silence on unevaluated histories in rustdoc, `skills/klaw/SKILL.md`, and `CHANGELOG.md`.
- **Decompose `src/history.rs` and remove `Full`/`Parallel` duplication:**
  - Split the 500+ line `search()` function into small cohesive helpers (level setup/dispatch, child admission & audit, quiet settlement).
  - Unify the duplicated `check`/`find`/`find_quiet`/`seek` wrappers between `Full` (`src/history.rs`) and `Parallel` (`src/history/threads.rs`).
- **Tests, oracles, and benchmarks:**
  - Remove lookahead-only tests and the `if last == 0 { without_lookahead(run) }` workaround from `threads_finishing_out_of_order_match_the_serial_search`; restore strict `eager_quiet` leaf replay counts in `tests/integration/history.rs` and `src/history/test.rs`.
  - Keep regression tests for `threads_report_a_panicking_drop_of_the_state_a_find_ends_at`, `on_progress` gating `eager_quiet`, the unaudited one-thread and two-thread history fuzz cases PR #254 added in `tests/fuzz.rs` (`history_fuzz_smoke_matches_brute_force_and_parallel` and `history_fuzz_smoke_exercises_generated_bounds_and_stops`) so `eager_quiet` and carried live states keep their brute-force fuzz oracle, and `tests/memory_budget.rs` (`history`, `history dead ends`, `parallel history`).
  - Run `just fix`, `nix develop --command quest gate just ci`, `just miri`, `just tsan`, and paired Linux `bench/compare` measurements on `async-sem` confirming parity with PR #239 (`0496f94`) on throughput and lower peak RSS.

## Related

- [compact-keyed-history-table-and-capped-lookup.md](/quest/m8/compact-keyed-history-table-and-capped-lookup.md) - touches `src/history.rs` and `src/history/key.rs`
- [default-include-sanitizers-and-fix-guards.md](/quest/m8/default-include-sanitizers-and-fix-guards.md) - absorbs the `justfile` sanitizer coverage fix from dropped #270
