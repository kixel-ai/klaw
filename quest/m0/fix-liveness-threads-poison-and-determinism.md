# [S] Fix parallel liveness mutex poisoning race, class display order, and lasso_fairness invariant

## Goal

Eliminate the `PoisonError` worker-panic race and partial-mutation risk in `src/liveness/threads.rs`, make parallel `LassoFairness` reporting order deterministic, and fail loudly on any impossible starved strong class in `src/liveness.rs`.

## Plan

- Decided 2026-12-31 (orchestrator, `/quest-plan`): ✅ **Canonicalize `LassoFairness` display/report order deterministically without promising serial-identical cycle tie-breaks** — aligns with the `0.9.0` contract allowing parallel searches to pick among tied traces while making `Violation::lasso_fairness()` and `Violation::to_string()` reproducible across worker schedules (rejected: force full global class-index remapping to guarantee serial-identical cycle ties).
- **Fix mutex poisoning race & partial mutation (`src/liveness/threads.rs:165-174, 189, 258, 264-269`):**
  - Replace every `.lock().unwrap()` on `Recording::shared` and `Recording::batches` with `crate::parallel::crew::lock` (`unwrap_or_else(PoisonError::into_inner)`) so a panic in one worker (e.g., `same_strength` or panicking `Class::eq`/`hash`/`clone`) cannot poison the mutex and cause a sibling worker to overwrite `shared.panic` with `PoisonError`.
  - Insert into `classes` before pushing to `graph.strong`, **and** reorder `Classes::add` (`src/liveness.rs:1395-1403`) so the fallible `index.insert(class.clone(), index)` runs *before* `few.push` and `strong.push` (similarly for worker-local `self.classes.add` before `self.strong.push`), ensuring a panicking `Clone`/`Hash`/`Eq` leaves neither `few` nor `graph.strong` out of sync on lock recovery.
- **Make `LassoFairness` reporting order deterministic (`src/liveness.rs:1264-1304`):**
  - Sort `report.taken`, `report.disabled_weak`, and `report.never_enabled` deterministically at report time (e.g., by `(step, name)` or `name` with stable tie-break) so thread-race class numbering in `Writer::label` cannot scramble `Violation::lasso_fairness()` or `Violation::to_string()` across parallel runs.
- **Fail loudly on starved strong classes (`src/liveness.rs:1296-1301`):**
  - Replace the silent `else if !graph.strong[class]` fallthrough with an explicit `else { unreachable!("a fair cycle cannot starve a strong class") }` when a class is enabled on the cycle and never taken (and simplify the `graph.enables` scan into a single `O(L * (C + out_degree))` pass per cycle state while touching `lasso_fairness`).
- **Verification:** Add a multi-class parallel liveness test verifying deterministic `LassoFairness` and `Violation::to_string()` across runs, add a test exercising concurrent panic in `Writer::label` (conflicting `Weak`/`Strong` strength and panicking `Class::hash`/`eq`/`clone`), run a paired `bench/compare` throughput + peak RSS check per `AGENTS.md`, and run `nix develop --command quest gate just ci`, `just miri`, and `just tsan`.

## Hosts

- linux - `just tsan` and Linux `VmHWM` peak RSS checks require Linux
- x86_64 - `just tsan` requires x86_64

## Required

- [/quest/m0/fail-closed-miri-tsan-filters.md](/quest/m0/fail-closed-miri-tsan-filters.md) - ensures Miri and TSan filters fail closed before relying on them

## Related

- [/quest/m8/optimize-liveness-stems-and-recall.md](/quest/m8/optimize-liveness-stems-and-recall.md) - follows this quest in `lasso.rs` and `threads.rs`
- [/quest/m8/release-0-10-1.md](/quest/m8/release-0-10-1.md) - ships these fixes in `0.10.1`
