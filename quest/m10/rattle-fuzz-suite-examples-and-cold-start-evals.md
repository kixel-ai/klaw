# [M] Port fuzzer, brute-force oracle, examples, memory budgets, and cold-start evals to native Rattle

## Hosts

- linux - runs native Rattle tests (`aarch64` via `mir2llvm` and `x86_64`), Linux `/proc/self/status` `VmHWM`, and `just eval-check`
- x86_64 - native Rattle execution of `async fn` examples/evals prior to [`kixel-ai/snek#950`](https://github.com/kixel-ai/snek/issues/950)

## Goal

Give native-Rattle `rattle/klaw` the same mechanical verification depth as Rust `klaw`: port the dependency-free SplitMix64 differential fuzzer and brute-force oracle (`rattle/klaw_fuzz/`), memory-budget checks (using Rattle's `#[global_allocator]` counting wrapper + Linux `/proc/self/status`), all 7 runnable examples (`rattle/klaw_examples/`), and add a gated native-Rattle cold-start agent eval suite (`eval/cold-start-rattle/`) with Rattle-native `skills/klaw-rattle/SKILL.md` / `llms-rattle.txt` references — while keeping existing Rust `examples/`, `tests/`, and `eval/cold-start/` intact to verify the published crates.io Rust binding.

Non-goals: deleting consumer-facing Rust `examples/`, `tests/`, or `eval/cold-start/` (those stay for as long as `klaw` ships on crates.io, as decided in [retire-remaining-rust-generic-shell.md](/quest/m12/retire-remaining-rust-generic-shell.md)); porting `tests/tlc_oracle.rs` or `bench/compare/` (waits on `std::process::Command` in [rattle-tlc-oracle-and-bench-compare.md](/quest/m12/rattle-tlc-oracle-and-bench-compare.md)).

## Plan

- **1. Native-Rattle brute-force oracle & SplitMix64 differential fuzzer (`rattle/klaw_fuzz/`):**
  - Port `src/oracle.rs` and `tests/fuzz/{mod,keyed,programs,properties,refinement,rules}.rs` into a native-Rattle test/executable crate `rattle/klaw_fuzz/` (`deps = ["klaw"]`) driven by `KLAW_FUZZ_SEEDS` / `KLAW_FUZZ_SEED` (omitting Rust unwind-trap tests since Rattle panics abort by design).
  - Keep non-coroutine fuzz suites running on both `aarch64` (merge queue) and `x86_64`, and wire `rattle-fuzz-smoke` into `quest.toml`'s `nightly` tier plus fast unit seeds in `gate`.
- **2. Native-Rattle memory budgets & runnable examples (`rattle/klaw_examples/`):**
  - Port all 7 examples (`job_cancel`, `history`, `async_tasks`, `liveness_fairness`, `graph_properties`, `parallel_symmetry` [single-threaded until `m11` parallel BFS], `refinement`) to `rattle/klaw_examples/`.
  - **ARM64 merge-queue compatibility:** run the 6 non-coroutine examples (`job_cancel`, `history`, `liveness_fairness`, `graph_properties`, `parallel_symmetry`, `refinement`) in the `aarch64`-compatible `gate` tier via `mir2llvm`, and run `async_tasks` (and `eval/cold-start-rattle/tasks/05-async-tasks`) under `platforms = ["linux/x86_64"]` in `nightly` (matching `[tests.tsan]`) until [`kixel-ai/snek#950`](https://github.com/kixel-ai/snek/issues/950) unblocks `mir2llvm` execution of `async fn` on `aarch64`.
  - Add a native-Rattle allocation/RSS budget test binary using Rattle's `std::alloc::global_allocator!` counting wrapper (`rattle/library/std/src/alloc.rt:23`) and `/proc/self/status` `VmHWM` to lock in peak bytes/state across safety, quotient, liveness, properties, refinement, and keyed history.
- **3. Native-Rattle cold-start agent eval suite (`eval/cold-start-rattle/`):**
  - Port all 9 cold-start verification tasks (`01-safety-walk` through `09-keyed-link`) to standalone `.rt` starter + reference + hidden grader + `wrong/*.rt` negative controls evaluated against local `rattle/klaw` via `snek prove` / `snek test`, and wire `--verify-reference` into `just eval-check` (keeping task `05-async-tasks` x86-64-gated until `#950` lands).
  - Keep existing Rust `eval/cold-start/` running unchanged against the crates.io Rust binding.
- **4. Verification:**
  - Run `just fix`, `nix develop --command quest gate just ci`, `just eval-check`, and `rattle-fuzz-smoke`.

## Required

- [rattle-klaw-history-and-async-tasks.md](/quest/m10/rattle-klaw-history-and-async-tasks.md) - completes native-Rattle `History` and `Tasks` needed by `async_tasks`, `history`, fuzzer programs, and eval tasks `04`, `05`, `09`

## Related

- [rattle-klaw-parallel-bfs-and-liveness.md](/quest/m11/rattle-klaw-parallel-bfs-and-liveness.md) - adds multi-threaded seeds and parallel symmetry checks to `rattle/klaw_fuzz/` and `rattle/klaw_examples/` once parallel BFS lands
- [rattle-tlc-oracle-and-bench-compare.md](/quest/m12/rattle-tlc-oracle-and-bench-compare.md) - adds TLC differential oracle and `bench/compare` native Rattle benchmarks once `std::process::Command` lands
