# [S] Fix keyed History capped soundness, parallel stall, and audit blame

## Hosts

- linux - runs `just verify --full` (`just tsan`) and paired Linux `bench/compare` (`async-sem-keyed` / `async-sem-merged`)
- x86_64 - `just tsan` requires Linux x86-64

## Goal

Fix the critical soundness bug where keyed `History` searches at `max_histories(n)` silently drop broken `StepRule` / `Invariant` violations on already-admitted keys as `Error::Exceeded(Bound::Histories(n))`, fix the parallel worker stall at `Visit::Capped`, stop invoking `cover_quiet` on broken `quiet` states, fix child-history panic blame in `audit_merges`, and drop the unused `Key: Clone` bound on `Histories::key` (leaving `TypedStore` mutex-contention redesign to [flat-arena-parallel-history-and-zero-alloc-tasks.md](/quest/m8/flat-arena-parallel-history-and-zero-alloc-tasks.md) without adding any breaking `Key: Sync` bound).

## Plan

- **1. Preserve broken `StepRule` and `Invariant` verdicts on admitted keys at `Visit::Capped` (`src/history.rs`, `src/history/search.rs`):**
  - In `Evaluator::evaluate_once`, do not drop `projected` when `invariant()` fails on a `Visit::Capped` child whose key already matched (`seen.is_some()`): return `Some(projected)` so `Search::admit` classifies the child as `Place::Merged` instead of `Place::Beyond`.
  - When a `StepRule` breaks under `Visit::Capped` in `Evaluator::evaluate_once`, do not collapse `key = None` into `Place::Beyond` in `Search::admit`: project/check `capped_key` first (or report a `StepRule` violation from an already-admitted parent consistently with `Visit::Extend`) and return `Place::Beyond` only when a capped child genuinely misses the admitted key table (`Projected::Capped(_, None)`).
  - Ensure a `Verdict::Broken` child classified as `Place::Merged` **skips `audit_merge`** in `Search::admit` (matching uncapped searches), since `audit_merge` calls `rebuild` which panics on any broken step rule.
  - Add regression tests covering both broken `StepRule` and broken `Invariant` on a merged key at `max_histories(n)` across serial, parallel (`Parallel { threads, spread: 1 }`), `.assume_sound()`, and `.audit_merges()`.
- **2. Fix parallel `Visit::Capped` premature stop and redundant `events()` calls (`src/history/threads.rs`, `src/history.rs`):**
  - In `threads::spread` (`src/history/threads.rs`), `level.room == 0` under `Visit::Capped`, so checking `children > level.room` on every `Verdict::Accepted` child sets `stop = true` on the very first merged hit and serializes the rest of the capped level. Under `Visit::Capped`, set `stop = true` only when a child misses the cap (`matches!(child.key, Some(Projected::Capped(_, None)))`), not on merged hits (`Projected::Capped(_, Some(_))`). Add a multi-grain (> 64 parents) capped-merge test asserting parallel workers remain active and match serial verdicts.
  - Skip `self.model.events(...)` at `Visit::Capped { keep: true, .. }` when `!self.audit` in `Evaluator::evaluate_once`, since `Place::Merged` children are never queued.
- **3. Contract and diagnostics cleanups (`src/history.rs`, `llms.txt`):**
  - In `Evaluator::settle` and `Evaluator::settle_early`, skip `self.ask(..., true, ...)` when `verdict.is_err()` so `cover_quiet` predicates are never called on rule-breaking terminal states (matching `invariant()`'s short-circuit). Add a regression test verifying a panicking `cover_quiet` predicate does not fire when `quiet()` fails.
  - In `Evaluator::audit_merge`, pass `&extend(path, event)` instead of `path` to `key::step_same` so child `Key::eq` panics blame the child history.
  - Drop the unused `Key: Clone` bound on `Histories::key` and update `llms.txt`.
- **4. Verification:**
  - Verify each new regression test fails before the fix and passes after.
  - Run `just fix`, `nix develop --command quest gate just ci`, `just verify --full` (including `just miri` and `just tsan`), and a paired Linux `bench/compare` check on `async-sem-keyed` / `async-sem-merged`.

## Related

- [flat-arena-parallel-history-and-zero-alloc-tasks.md](/quest/m8/flat-arena-parallel-history-and-zero-alloc-tasks.md) - removes `TypedStore` single-mutex contention and flat-arenas parallel `History` without requiring `Key: Sync`
