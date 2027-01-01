# [M] Benchmark and recover keyed History throughput

## Hosts

- linux - `bench/compare` Linux `VmHWM` / `VmHWM - RssFile` measurements and `just tsan` require Linux
- x86_64 - `just tsan` requires Linux x86-64

## Goal

Add repeatable exhaustive and merge-heavy keyed `History` cases (verified sound via `.audit()` in `bench/check.py`) to `bench/compare/`, profile `src/history/key.rs`, and recover keyed `History` throughput to at least pre-PR-#262 (`6dc5960`) parity without regressing peak own RSS, cap admission, audit completeness, unwind/poison safety, or unboxed projection cleanup.

## Plan

- Decided 2027-01-01 (orchestrator, `/quest-plan`): ✅ **Add exhaustive and merge-heavy keyed `History` cases to `bench/compare/` on the existing `BASE` pin and optimize `src/history/key.rs` from profiling data** — the repeatable ~5.1% regression from PR #262 sits on a `VISION.md` core path (`History` + audited state-key deduplication) that `bench/compare/` currently leaves unmeasured, and pinned `BASE = 0496f9457a9b4fa1eb22375ac6869744c4c4a71b` (`bench/compare/run.py:211`) already exposes `Histories::key`, `.assume_sound()`, and `.audit_merges()`, so no `BASE` bump is needed (rejected: closing #267 as within nightly `MIN_RATE = 0.80`; placing cap/unwind assertions inside the timed benchmark loop, which distorts timings and is already covered by `src/history/test.rs:2396-2555` and `src/history/threads/test.rs:21-101`; adding keyed lookahead, explicitly out of scope per #246 and #267).
- **Add two keyed `History` cases to `bench/compare/`:**
  - *Exhaustive / no-merge keyed `async-sem`* (985,000 histories across 1,000 checks, matching unkeyed `async-sem` at `bench/compare/models/async_sem.rs:148-210` and `bench/compare/models/runner.rs:127-136`): isolates key projection + table admission + storage cost. Verify against the issue's `Vec<TaskStep>` repro (recording accepted events in `Observed` with `.key(|s| s.path.clone()).assume_sound()`) and pick a clean key representation (comparing compact fixed-size vs owned key so both table overhead and projection cleanup are transparent).
  - *Merge-heavy keyed workload* (a sound state projection of `async-sem` or a small realistic `History`/`Tasks` model): exercises duplicate-key lookups, early duplicate-key drop outside the mutex (`src/history/key.rs:270-280`), and tree pruning.
  - Add `#[cfg(test)]` tests in `bench/compare/models/` (run by `bench/check.py:30-51` in gate CI) asserting exact distinct/history counts and `.audit()` soundness so no unsound `.assume_sound()` benchmark can land.
  - Register both cases in `CASES`, `CASES_TO_RUN`, and history-tool dispatch (`bench/compare/run.py:23-30, 45, 218-224, 329`), wire them into `bench/compare/models/runner.rs:127-136, 177`, and update `bench/compare/test_regress.py:13-68` and `bench/compare/README.md`.
- **Profile before editing `src/history/key.rs`:**
  - Run paired alternating release comparisons (`6dc5960` vs `HEAD`) and CPU profiles on both workloads, reporting throughput, `VmHWM`, and `VmHWM - RssFile`.
- **Profile-driven optimizations in `src/history/key.rs` (and serial `src/history.rs`):**
  - Collapse the three `inner.buckets` probes per new key in `TypedStore::admit` (`src/history/key.rs:176-179, 281-284, 292-300`) into a single lookup/insert path while strictly preserving unwind/poison safety: every user `Eq` call completes before any table or candidate mutation, and duplicate keys drop outside the mutex.
  - If profiling confirms `Store::project` + `Store::admit` double-locking (`src/history/key.rs:79-86, 216-231, 257-309`; `src/history.rs:1388-1402, 1956-2019`), `candidates` slot round-trips, or 24-byte `Token<'a>` drop glue (`src/history/key.rs:17-31`) dominates, add a single-lock `project_and_admit` (or `admit_state`) fast path on `Store<S>` for the serial, unaudited, uncapped path while preserving RAII `Token<'a>` slot guards for workers, audits, and capped `seen()` lookups.
  - Keep keyed lookahead explicitly out of scope (per #246 / #267).
- **Verification:**
  - Confirm existing keyed cap, audit, and unwind tests (`src/history/test.rs:2396-2555`, `src/history/threads/test.rs:21-101`) and `tests/memory_budget.rs:282-291` (`keyed history`) stay green with no RSS regression.
  - Run `just fix`, `nix develop --command quest gate just ci` (including `bench-check`), `just verify` (triggers `just miri` and `just tsan` via `src/history/key.rs`), and paired alternating release runs reporting throughput, `VmHWM`, and `VmHWM - RssFile` against `6dc5960` (and `BASE = 0496f94`).

## Closes

- [#267](https://github.com/kixel-ai/klaw/issues/267)
