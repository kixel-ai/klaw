# [M] Implement parallel BFS, parallel liveness, and parallel Histories in native-Rattle rattle/klaw

## Hosts

- linux - runs multi-threaded native-Rattle benchmarks, interleaving verification, and differential tests on Linux x86-64 / ARM64
- x86_64 - native Rattle execution and scaling verification

## Goal

Implement multi-threaded level-synchronous parallel BFS (`Checker::parallel`/`threads`), parallel liveness graph recording & peeling, and parallel speculative history expansion (`Histories::parallel`/`threads`) in native-Rattle `rattle/klaw/`, backing every lock-free/wakeup path with an exhaustive interleaving oracle plus multi-arch stress/TSan verification, and matching Rust `klaw`'s exact serial-vs-parallel semantics and scaling across 1–8+ threads on both Rattle `-O3` and `mir2llvm`.

Non-goals: Rust-engine parallel liveness optimization (already landed in [scale-parallel-liveness-and-graph-analysis.md](/quest/m8/scale-parallel-liveness-and-graph-analysis.md)); running parallel `rattle/klaw` inside `mir2rs` (tracked in [`kixel-ai/snek#949`](https://github.com/kixel-ai/snek/issues/949)).

## Plan

- **1. Worker pool & synchronization (`rattle/klaw/src/parallel/crew.rt`, `parallel.rt`):**
  - Prefer Rattle's proved `std::sync::promise` / `std::sync::futex` and `Mutex<T, Leveled>` (deadlock-free lock levels, eliminating Rust poison handling!) wherever they match `Crew`/`Bell` throughput; where a spin-then-park `Bell` (`core::hint::spin_loop()`, `std::thread::{park, current}`, `SeqCst` fences) is needed for throughput, implement it cleanly alongside 128-byte cache-line-aligned `#[repr(align(128))] Padded<T>` and `Station`, adaptive `Spread` timing via `std::time::Instant`, and `std::thread::{scope, available_parallelism}`.
  - Use `klaw_core`'s 1024-shard 128-bit visited tables and lock-free/atomic witness tracking (`OnceLock` + `AtomicU64::fetch_min`).
- **2. Parallel liveness & parallel `Histories` (`rattle/klaw/src/liveness/threads.rt`, `rattle/klaw/src/history/threads.rt`):**
  - Port parallel BFS graph recording (`Recording`, per-worker `Writer`/`Batch`, level-barrier commit into `klaw_core::StateGraph`), parallel in-degree peeling (`AtomicU32` CAS over `BLOCK = 4096` slices), and parallel speculative history expansion (`spread`/`extend` preserving exact serial output order).
- **3. Mandatory interleaving & weak-memory verification (matching `VISION.md`'s lock-free proof bar):**
  - Build an exhaustive `klaw` interleaving model (in `rattle/klaw`'s own test suite) verifying `Bell` wait/ring, `Crew` barrier/halt/shutdown, and `peel` atomic CAS decrements across every possible thread interleaving and relaxed/acquire/release/SeqCst visibility (confirming zero missed wakeups, zero deadlocks, and zero double-enqueues, and verifying a planted fence/ordering bug fails the model!).
  - Run `mir2llvm`-compiled parallel binaries under ThreadSanitizer (on Linux x86-64) and high-contention ARM64 weak-memory stress loops (on `aarch64-linux`) so both Rattle's MIR memory model and `mir2llvm`'s ARM64/x86-64 atomic lowerings are tested.
- **4. Differential & scaling verification:**
  - Port `src/parallel/test/*`, `src/liveness/test/{threads,spread}.rs`, `src/history/threads/test.rs`, and `examples/parallel_symmetry.rs` (multi-threaded) into native Rattle, exercising `Parallel { threads, spread: 1 }` and wide levels (`≥ 256`, `> 4096` states) so worker paths actually execute.
  - Prove exact serial-vs-parallel parity on `rattle/klaw_fuzz/` and measure 1..8 thread scaling on native Rattle (`-O3` and `mir2llvm`).
  - Run `snek prove --check klaw`, `snek test klaw`, `just fix`, and `nix develop --command quest gate just ci`.

## Waiting

- kixel-ai/rattle: land weakened `Ordering::Relaxed` and direct atomic RMWs (`quest/m2/relaxed-atomics-and-direct-rmw.md`, PR `#218` and `#119`) on `kixel-ai/rattle` `main`; verify both PRs are merged and picked up by `snek`'s bundled Rattle pin
- kixel-ai/snek: land `quest/m21/lower-relaxed-atomics-and-fences.md` (sub-item of [kixel-ai/snek#596](https://github.com/kixel-ai/snek/issues/596), verified by `quest/m21/lower-relaxed-atomics-and-fences.md` being deleted on `kixel-ai/snek` `main`) so `mir2llvm` lowers `Relaxed` and direct RMWs cleanly on x86-64 and ARM64

## Required

- [klaw-core-128bit-hash-and-visited-tables.md](/quest/m11/klaw-core-128bit-hash-and-visited-tables.md) - provides the shared 1024-shard 128-bit visited tables
- [rattle-klaw-history-and-async-tasks.md](/quest/m10/rattle-klaw-history-and-async-tasks.md) - provides single-threaded `History` for `Histories::threads`
- [scale-parallel-liveness-and-graph-analysis.md](/quest/m8/scale-parallel-liveness-and-graph-analysis.md) - establishes the optimized parallel liveness recording, zero-`recall::Shared`, persistent-`Crew`, and graph analysis design before porting to native-Rattle `rattle/klaw`
- [scale-parallel-safety-bfs-to-host-cores.md](/quest/m8/scale-parallel-safety-bfs-to-host-cores.md) - establishes the 1..24-core parallel safety BFS and slab-frontier design before porting to native-Rattle `rattle/klaw`

## Related

- [rattle-fuzz-suite-examples-and-cold-start-evals.md](/quest/m10/rattle-fuzz-suite-examples-and-cold-start-evals.md) - gains multi-threaded fuzz seeds and parallel examples
