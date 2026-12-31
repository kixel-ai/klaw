# [M] Fix Histories::key cap admission, merge-audit depth, token leaks, and audit-downgrade guards

## Goal

Fix the bound-contract, merge-audit depth, token-leak, parallel `defer_find`, and silent audit-downgrade bugs in `src/history.rs`, `src/history/key.rs`, and `src/history/threads.rs` without breaking the `0.10.x` public API.

## Plan

- Decided 2026-12-31 (orchestrator, `/quest-plan`): ✅ **Panic loudly in `0.10.x` when `.audit().key(f).assume_sound()` or `.audit().key(f).audit_merges()` would silently downgrade a prior `.audit()`, while keeping `.audit().key(f).audit()` working** — prevents silent loss of an explicitly requested audit immediately without breaking `0.10.x` signatures, until `m9` makes contradictory chains compile errors (rejected: preserve `self.audit` inside `assume_sound()`; defer all protection to `m9`).
- **Fix `max_histories` + `key()` admission (`src/history.rs:1600, 1679-1786`, `src/history/key.rs:192-269`):**
  - Currently `reduced_cap` does not check `exceeded.is_none()`, and at `reduced_cap`, `evaluate` runs `invariant`/`events`/`goal` past `max_histories` before `key.admit` inserts the unadmitted key into `TypedStore`. A later child reaching that same key then sees `first: false`, bypasses `beyond`, and can return an unadmitted `find()` witness past `max_histories` (or run `audit_merge` against an unadmitted history).
  - Keep `past` per-level (so parallel `(past || !probe)` never flips mid-level and resumes speculative worker panics a serial search never reaches), add `exceeded.is_none()` to `reduced_cap` (so `cap && !reduced_cap` immediately makes later children `beyond`), split read-only lookup (`seen`) from insertion (`admit`) on `key::Store`, and at `reduced_cap` project + check `seen` *without* mutating `TypedStore` and *before* running `invariant`/`events`/`goal` on unadmitted children (matching `src/search.rs:699-731`).
- **Fix `audit_merge` depth bound (`src/history.rs:1544, 1598, 1724-1728, 1244-1298`):**
  - Under `max_depth(d)` with `key().audit()` / `audit_merges()`, `audit_merge` calls `observe_behavior` at depth `d + 1`, running `invariant`, `key`, and `goal` past `max_depth`.
  - Keep comparing acceptance at `depth + 1` (since terminality of depth-`d` histories depends on whether an offer is accepted), but skip `invariant`, `key`, and `goal` evaluation at `depth + 1` when `length == depth`.
- **Eliminate `key::Token(usize)` leaks without reintroducing per-state boxing (`src/history/key.rs:16, 134-189`, `src/history.rs:1386, 1709, 1815`):**
  - `Histories` holds a type-erased `Box<dyn key::Store<H::State>>`, so do **not** box keys per child (`Box<dyn Any + Send>` would regress #241). Keep projected keys unboxed — either by keeping `Token` unboxed inside `TypedStore` and releasing/discarding it cleanly on every early exit (mid-level `probe`, child-loop break, `GoalPanic`, and dropped worker `Extended` batches) or by running the internal search generically behind `key::Store` without changing the `0.10.x` public API.
- **Guard contradictory `0.10.x` audit chains (`src/history.rs:756-865`):**
  - In `Histories::assume_sound` and `Histories::audit_merges`, panic loudly if `self.audit != HistoryAudit::Off` (e.g., `".audit() before .key() would be discarded by .assume_sound(): remove .audit(), or call .audit() after .key() instead"`). Keep `.audit().key(f).audit()` working cleanly.
- **Fix parallel `defer_find` early abort (`src/history/threads.rs:289-290, 315`):**
  - Check `evaluator.found().is_some()` instead of `evaluator.mode.found().is_some()` in `extend()` and `Extended::stops` so `key().audit().threads().find()` does not abort the parallel batch on the first goal hit.
- **Clean up minor `History` inconsistencies:**
  - Fix `Evaluator::observe_behavior` (`src/history.rs:1265`) invariant panic context to `context("`invariant`", &child_path, None)` (matching `evaluate_once` and `HistoryWalk`).
  - Deduplicate offers via `distinct()` in `HistoryWalk::check_quiet` (`src/history.rs:324`) and deduplicate the `Evaluator` setup shared between `src/history.rs:878-931` and `src/history/threads.rs:114-174`.
- **Verification:** Add targeted regression tests (including the 4-state `max_histories(3)` + `key` + `find` counterexample, parallel `max_histories` + `max_depth` speculative panic regression, `max_depth` + `audit_merges`, `audit().key().assume_sound()`/`audit_merges()` `#[should_panic]` tests, and parallel `defer_find`), extend `src/history/test.rs`'s randomized oracle to cover `max_histories` + `key`, `max_depth` + `key` + `audit`/`audit_merges`, `cover`/`find` + `key` + `threads`, verify no keyed-history throughput/RSS regression with paired `bench/compare`, and run `nix develop --command quest gate just ci`, `just miri`, and `just tsan`.

## Hosts

- linux - `just tsan` and Linux `VmHWM` peak RSS checks require Linux
- x86_64 - `just tsan` requires x86_64

## Required

- [/quest/m0/fail-closed-miri-tsan-filters.md](/quest/m0/fail-closed-miri-tsan-filters.md) - ensures Miri and TSan filters fail closed before relying on them

## Related

- [/quest/m7/history-one-step-lookahead.md](/quest/m7/history-one-step-lookahead.md) - also edits `src/history.rs` and `src/history/threads.rs` (disabled when `key.is_some()`)
- [/quest/m8/close-oracle-and-fuzz-blind-spots.md](/quest/m8/close-oracle-and-fuzz-blind-spots.md) - adds keyed-history fuzzing in `tests/fuzz.rs`
- [/quest/m8/release-0-10-1.md](/quest/m8/release-0-10-1.md) - ships these fixes in `0.10.1`
- [/quest/m9/tighten-history-and-refinement-typestates.md](/quest/m9/tighten-history-and-refinement-typestates.md) - replaces the runtime `assume_sound`/`audit_merges` panics with compile-time typestate
