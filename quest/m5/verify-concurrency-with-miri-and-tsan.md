# [M] Verify concurrency and unsafe code with Miri, TSan, and Crew model checking

## Goal

Wire the existing `cfg!(miri)` test suites into CI, add ThreadSanitizer coverage for all multithreaded search engines, and exhaustively model-check `klaw`'s own custom atomic `Bell`/`Crew` scheduler and `peel` CAS loops so memory-ordering races, lost wakeups, and unwind UB are caught mechanically.

## Hosts

- linux - Miri and ThreadSanitizer CI targets run on Linux

## Plan

- Decided 2026-12-29 (maintainer, `/quest-plan`): ✅ **Add Miri + TSan CI suites and model-check `src/parallel/crew.rs` (`Bell`/`Crew`) and `src/liveness/fair.rs::peel` concurrency** — 8 modules already contain `cfg!(miri)` guards that CI never runs, and `klaw`'s own `SeqCst`-fenced `Bell`/`Crew` synchronization and CAS peeling are currently checked only by native stress tests (rejected: rely on native thread tests alone).
- Miri suite (`just miri`, `[tests.miri]` in `quest.toml` `nightly`, and `.github/workflows/nightly.yml`):
  - Run the `cfg!(miri)`-guarded unit tests across `src/hash/`, `src/parallel/`, `src/liveness/`, `src/coverage/`, `src/audit/`, and `src/history/` (explicitly including panic/unwind tests in `src/history/` and `src/parallel/`) using a pinned nightly toolchain with `miri` fetched on demand (via `nix shell` / rust-overlay nightly in CI, keeping the default Rust devShell unchanged).
  - Run with strict provenance and preemption flags (`MIRIFLAGS="-Zmiri-strict-provenance -Zmiri-preemption-rate=0.2"`) where supported.
  - Add dedicated `miri` and `tsan` matrix jobs in `.github/workflows/nightly.yml` and add matching `--skip miri --skip tsan` flags to the `rust` matrix arm so neither runs twice or exhausts the `rust` job's 20-minute step timeout.
- ThreadSanitizer suite (`just tsan`, `[tests.tsan]` in `quest.toml` `nightly`, and `.github/workflows/nightly.yml`):
  - Run parallel BFS, parallel liveness/properties, and parallel history tests under `-Z sanitizer=thread` on Linux x86-64.
- Protocol & weak-memory verification of `klaw`'s own synchronization primitives:
  - Write a `klaw::Machine` + `Fair` model of the `Bell`/`Crew` turn-and-halt protocol (`src/parallel/crew.rs`) and `peel` (`src/liveness/fair.rs`) — sharing pure state-transition logic where practical — to exhaustively check protocol-level deadlock freedom and liveness under sequentially consistent interleavings; explicitly leave weak-memory ordering verification (`fence(SeqCst)`, `Acquire`/`Release` pairs) to Miri, TSan, and/or a targeted `loom` test (never overclaim that a sequentially consistent `klaw` model proves memory ordering).
- Update `AGENTS.md` to require `just miri` / `just tsan` for `unsafe` or lock-free concurrency changes once both commands exist.
- Verify with `nix develop --command quest gate just ci`, `just miri`, and `just tsan`.

## Related

- [/quest/m4/fix-history-engine-and-tests.md](/quest/m4/fix-history-engine-and-tests.md) - fixes `HistoryPool::run` unwind safety ahead of Miri/TSan checks
- [/quest/m5/harden-ci-gates-and-lints.md](/quest/m5/harden-ci-gates-and-lints.md) - pairs compile-time `unsafe_code = "deny"` with runtime UB verification
