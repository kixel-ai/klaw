# [M] Verify concurrency and unsafe code with Miri and TSan

## Goal

Wire the existing `cfg!(miri)` test suites into CI (with multi-seed preemption runs on `crew` synchronization tests) and add ThreadSanitizer coverage for all multithreaded search engines so data races, strict-provenance bugs, unwind UB, and preempted wakeup interleavings in `Bell`/`Crew` are exercised mechanically, with explicit boundaries where TSan does not model standalone atomic fences.

## Hosts

- linux - Miri and ThreadSanitizer CI targets run on Linux

## Plan

- Decided 2026-12-29 (maintainer, `/quest-plan`): ✅ **Add Miri + TSan CI suites** — 8 modules already contain `cfg!(miri)` guards that CI never runs, and `klaw`'s multithreaded search engines (`src/parallel/crew.rs`, `src/liveness/fair.rs::peel`, `src/history/threads.rs`) are currently checked only by native thread tests (rejected: rely on native thread tests alone).
- Decided 2026-12-30 (maintainer, `/quest-plan`): ✅ **Drop the sequentially-consistent `klaw::Machine` model of `Bell`/`Crew`/`peel` from this quest** — sequentially consistent state-machine modeling cannot verify weak memory ordering (`SeqCst`/`Acquire`/`Release`), so focus this quest on Miri (with preemption & strict provenance) and TSan CI where actual races and UB are caught (rejected: maintain a parallel SC model of `Crew` and `peel`).
- Miri suite (`just miri`, `[tests.miri]` in `quest.toml` `nightly`, and `.github/workflows/nightly.yml`):
  - Run the `cfg!(miri)`-guarded unit tests across `src/hash/`, `src/parallel/`, `src/liveness/`, `src/coverage/`, `src/audit/`, and `src/history/` (explicitly including panic/unwind tests in `src/history/` and `src/parallel/`) using a pinned nightly toolchain with `miri` fetched on demand (via `nix shell` / rust-overlay nightly in CI, keeping the default Rust devShell unchanged).
  - Run with strict provenance and preemption flags (`MIRIFLAGS="-Zmiri-strict-provenance -Zmiri-preemption-rate=0.2"`) where supported, lower `SPINS` in `src/parallel/crew.rs:11` to `0` (or a small single-digit count) under `cfg!(miri)` so `Bell::wait` actually reaches the `parked`/`fence(SeqCst)`/`thread::park()` path instead of spinning out all 20 Miri turns, and run `parallel::test::a_ring_is_never_lost` (`src/parallel/test.rs:456`) and the `Crew` tests across a fixed batch of deterministic Miri seeds (e.g., 16–32 `-Zmiri-seed=<k>` runs) so fence-paired park/unpark interleavings are exercised thoroughly rather than relying on a single seed.
  - Add dedicated `miri` and `tsan` matrix jobs in `.github/workflows/nightly.yml` and add matching `--skip miri --skip tsan` flags to the `rust` matrix arm so neither runs twice or exhausts the `rust` job's 20-minute step timeout.
- ThreadSanitizer suite (`just tsan`, `[tests.tsan]` in `quest.toml` `nightly`, and `.github/workflows/nightly.yml`):
  - Run parallel BFS, parallel liveness/properties, and parallel history tests under `-Z sanitizer=thread` on Linux x86-64.
  - Explicitly document the verification boundary: ThreadSanitizer does not model standalone `fence(SeqCst)` synchronization (`Bell::wait`/`ring` in `src/parallel/crew.rs:64,74`), so TSan checks data races on concurrent accesses while multi-seed Miri preemption (or a future targeted `loom` dev-test if `Bell` changes) covers fence-based wakeup ordering.
- Update `AGENTS.md` to require `just miri` / `just tsan` for `unsafe` or lock-free concurrency changes once both commands exist.
- Verify with `nix develop --command quest gate just ci`, `just miri`, and `just tsan`.

## Related

- [/quest/m4/fix-history-engine-and-tests.md](/quest/m4/fix-history-engine-and-tests.md) - fixes `HistoryPool::run` unwind safety ahead of Miri/TSan checks
- [/quest/m5/harden-ci-gates-and-lints.md](/quest/m5/harden-ci-gates-and-lints.md) - pairs compile-time `unsafe_code = "deny"` with runtime UB verification
