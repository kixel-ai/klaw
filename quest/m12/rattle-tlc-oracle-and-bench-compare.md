# [S] Port TLC differential oracle and bench/compare klaw runner to native Rattle

## Hosts

- linux - runs Linux `VmHWM` / `wait4` `ru_maxrss` paired benchmarks and `just tlc-oracle` (JVM)
- x86_64 - native Rattle `-O3` and `mir2llvm` benchmark comparison

## Goal

Port `tests/tlc_oracle.rs` (invoking `TlcBatch` JVM via `std::process::Command`) and `bench/compare/`'s `klaw` models and runner (`send_credit`, `abp`, `async_sem`, Linux `/proc/self/status` `VmHWM`) to native Rattle (`rattle/klaw_tlc/` and `rattle/klaw_bench/`), wiring native-Rattle `klaw` (`-O3` and `mir2llvm`) directly into `bench/compare/run.py` alongside the crates.io Rust `klaw` crate, Stateright, and TLC.

Non-goals: deleting the Rust Stateright comparison or crates.io Rust `klaw` regression benchmark while crates.io `klaw` continues publishing (both native Rattle and crates.io `mir2rs` Rust numbers are measured side-by-side).

## Plan

- **1. Native-Rattle TLC differential oracle (`rattle/klaw_tlc/`):**
  - Port `tests/tlc_oracle.rs` and `tests/common/tlc.rs` into native Rattle using Rattle's modeled `std::process::Command` to drive `tests/common/TlcBatch.java` across randomized graphs (serial/parallel, plain/quotient/canonical, single/multi-property, refinement), verifying exact verdict agreement with TLC 1.7.4.
  - Wire into `quest.toml`'s `[tests.tlc-oracle]` (respecting any snapshot/tiering from [snapshot-tlc-oracle-and-slim-gate-tier.md](/quest/m0/snapshot-tlc-oracle-and-slim-gate-tier.md)).
- **2. Native-Rattle `bench/compare/` runner & models (`rattle/klaw_bench/`, `bench/compare/run.py`):**
  - Port `bench/compare/models/{send_credit,abp,async_sem}` and `runner.rs` (reading Linux `/proc/self/status` `VmHWM` and `RssFile`) to native Rattle (`rattle/klaw_bench/`), compiling both native Rattle `-O3` and `mir2llvm` executables.
  - Teach `bench/compare/run.py` to run native-Rattle `klaw` cases in paired `--pair` / `--regress` modes alongside crates.io `klaw`, Stateright, and TLC, gating native-Rattle throughput and `VmHWM` regressions directly in nightly CI.
- **3. Verification:**
  - Run `just tlc-oracle`, `just bench-check`, paired Linux `bench/compare` runs comparing native Rattle vs crates.io `klaw` vs Stateright/TLC, `just fix`, and `nix develop --command quest gate just ci`.

## Waiting

- kixel-ai/rattle: land `quest/m4/std-process-command.md` (`std::process::Command` for spawning external child programs like JVM `TlcBatch`) on `kixel-ai/rattle` `main` and pick it up in `snek`'s bundled Rattle pin; verify `rattle/library/std/src/process.rt` exposes `Command`
- kixel-ai/snek: lower Rattle `Coroutine` (`async fn`) MIR in `rattle-ir` and `mir2llvm` ([kixel-ai/snek#950](https://github.com/kixel-ai/snek/issues/950)) so `async_sem` compiles cleanly with `mir2llvm` alongside native `-O3`; verify `gh issue view 950 --repo kixel-ai/snek --json state` is `CLOSED`

## Required

- [rattle-klaw-parallel-bfs-and-liveness.md](/quest/m11/rattle-klaw-parallel-bfs-and-liveness.md) - provides multi-threaded native-Rattle BFS/liveness/history for 1..8 thread `bench/compare` and parallel TLC checks

## Related

- [snapshot-tlc-oracle-and-slim-gate-tier.md](/quest/m0/snapshot-tlc-oracle-and-slim-gate-tier.md) - TLC oracle tiering/snapshotting conventions
- [make-bench-compare-targeted-and-cached.md](/quest/m8/make-bench-compare-targeted-and-cached.md) - targeted `--pair` and baseline caching in `bench/compare/run.py`
