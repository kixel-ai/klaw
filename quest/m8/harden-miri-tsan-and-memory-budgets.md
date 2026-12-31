# [M] Expand Miri, TSan, and memory-budget coverage to uncovered engines and WASM ABI

## Goal

Close sanitizer and memory-budget blind spots across `src/tasks.rs`, `src/refine.rs`, `src/matching/dense.rs`, `src/chunks.rs`, `src/parallel/crew.rs`, `src/liveness/`, `src/history/`, `src/coverage.rs`, `site/wasm/src/buffer.rs`, and `tests/memory_budget.rs`.

## Plan

- **Expand `just miri` (`justfile:25-68`):**
  - Add unit tests in `src/tasks.rs` (exercising `Signal`, `Wake`, drop ordering, cancellation, spurious/stale wakes) and run them under Miri.
  - Add Miri coverage for `src/refine.rs`, `src/matching/dense/test.rs` (panicking `Clone` unwind safety & colliding `Index::split`), `src/chunks.rs` (new direct unit tests for ZSTs, oversized `T`, and `chunks::collect` panic propagation), `src/tests.rs` parallel panic tests, `liveness::test::threads::workers_must_agree_on_the_strength_of_a_class`, `liveness::test::threads::a_stutter_check_panic_survives_a_successful_replay`, `liveness::test::splits_into_the_fair_components`, and `site/wasm/src/buffer.rs` (`cargo miri test --manifest-path site/wasm/Cargo.toml --locked --lib -- --test-threads 1 buffer::test`, adding `"site/wasm/"` to `[tests.miri]` `paths` in `quest.toml` so changes to `site/wasm/src/buffer.rs` invalidate the Miri cache).
  - Expand `parallel::crew::test` under the preemptive Miri seed sweep to cover `Crew::halt()` racing with `Crew::finish()`/`Bell::wait()`, `active` shrinking and growing (`4 -> 2 -> 4`), and 3+ threads racing on `finished.fetch_add`.
  - Add a parallel `History` fault test whose model emits empty offer sets (`offered.is_empty()`) so `eager_quiet` / `BufferedQuiet` actually executes under Miri and TSan (currently `Script::events` always offers non-empty events in `src/history/test.rs:489-496`), and add `HistoryWalk` differential/panic-restoration tests.
- **Expand `just tsan` (`justfile:71-86`):**
  - Add `parallel::crew::test::`, `coverage::test::`, `tests::threads_report_`, `oracle::canonical_properties_replay_shortest_violations`, `history::test::a_failure_seen_once_never_passes`, keyed parallel `audit()`/`find()` tests, `tasks` unit tests, and `tests/integration/progress.rs` (exercising parallel `on_progress` mid-level stops and `Restart::Trace`).
- **Expand `tests/memory_budget.rs`:**
  - Add mechanical memory budgets covering parallel safety (`threads(4)` exact & fingerprint), serial liveness, `properties()`, `quotient` liveness, `canonical`, `Histories::key`, parallel `Histories`, coverage witness parent links, and `Refinement`.
- **Verification:** Run `nix develop --command quest gate just ci`, `just miri`, and `just tsan`.

## Hosts

- linux - `just tsan` requires Linux
- x86_64 - `just tsan` requires x86_64

## Required

- [/quest/m0/fail-closed-miri-tsan-filters.md](/quest/m0/fail-closed-miri-tsan-filters.md) - ensures every added Miri and TSan filter fails loudly on 0 matches
