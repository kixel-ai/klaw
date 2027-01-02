# [M] Extract proven rattle/klaw_core (graph, liveness, properties, digest, sample) and wire via mir2rs

## Hosts

- linux - runs `snek prove` (`aarch64` and `x86_64`), paired Linux `bench/compare` (`VmHWM`), `just miri`, and `just tsan`
- x86_64 - runs `just tsan`

## Goal

Extract `klaw`'s non-generic graph, liveness, past-time/deadline/recoverability, digest, and reservoir-sampling algorithms (`src/liveness/{store,graph,fair,lasso,recover,deadline,past}.rs`, `Digest` in `src/hash.rs`, and `src/audit/sample.rs`) into the shared, `#![never_panics]`-proved native-Rattle crate (`rattle/klaw_core/`), consume it from **both** `rattle/klaw/` and the crates.io Rust crate via `snek rs` / `mir2rs`, and delete the replaced hand-written Rust algorithm implementations with zero throughput/RSS regression.

Non-goals: moving `src/hash.rs` other than `Digest`, or moving `src/hash/aes.rs`, `src/matching.rs`, or `src/matching/dense.rs` (kept in Rust until [klaw-core-128bit-hash-and-visited-tables.md](/quest/m11/klaw-core-128bit-hash-and-visited-tables.md) clears its upstream `HashTable` and hardware-AES gates); re-doing release/CI wiring (already landed by [crates-io-snek-materialize-release-pipeline.md](/quest/m10/crates-io-snek-materialize-release-pipeline.md)).

## Plan

- **1. Port & prove non-generic kernels in `rattle/klaw_core/` (`#![never_panics]`):**
  - Because [scale-parallel-liveness-and-graph-analysis.md](/quest/m8/scale-parallel-liveness-and-graph-analysis.md) lands in `m8` ahead of `m10`, extract the already-optimized, zero-`recall::Shared`, 4-byte-`Offsets`, bitset-`wedged`, fast-peel/SCC `StateGraph` and analysis kernels directly so they are ported once.
  - Keep `rattle/klaw_core/` target-agnostic (no `#![targets("x86_64-linux")]`, avoiding `usize::BITS` / `{:p}` so `mir2rs` compiles cleanly on `wasm32-unknown-unknown`, 32-bit, `aarch64`, and `x86_64`).
  - Port and prove `#![never_panics]` on 64-bit MIR:
    - `store.rt` & `graph.rt`: `Id(NonZeroU32)`, bit-packed dynamic-width `Packed`, `Offsets` (`u32` → `u64` promotion), CSR `StateGraph`, class-set interning (`Sets`).
    - `fair.rt`: in-degree peeling (`peel` exposed both single-threaded and as `Sync` per-block slice kernels so outer Rust `std::thread::scope` preserves parallel peeling until [`kixel-ai/snek#949`](https://github.com/kixel-ai/snek/issues/949) lands), iterative Pearce-Tarjan SCC (`Tarjan`), iterative WF/SF starvation elimination (`Split`/`Tally`).
    - `lasso.rt`: shortest-stem BFS (`Stems`, `Levels`) and minimal fair counterexample cycle builder (`Search::cycle`).
    - `recover.rt`: reverse CSR graph (`Reverse`) and backward BFS for `recoverable` / `can_reach` (`_within`).
    - `deadline.rt`: backward topological rank (`missed`/`rank`) for `eventually_within` / `leads_to_within`.
    - `past.rt`: forward monitor-less past-time evaluator (`once` / `historically` / `since`).
    - `digest.rt`: `Digest(u128)` golden-ratio rolling digest (currently in `src/hash.rs`, used by `src/liveness/recall.rs` and `Prefix::split`).
    - `sample.rt`: SplitMix64 + Algorithm R 256-slot reservoir index selector.
  - Export clean concrete handles and zero-copy `&[u32]`/`&[u64]`/`Vec<u32>` entry points under `[rs]` in `rattle/klaw_core/snek.toml`.
- **2. Share `klaw_core` in `rattle/klaw/` and replace Rust implementations via `mir2rs`:**
  - Switch `rattle/klaw/snek.toml` (`deps = ["klaw_core"]`) to delegate `StateGraph`, `fair::split`, and `lasso` directly to `klaw_core` (deleting the duplicate `rattle/klaw/src/liveness/{graph,fair,lasso}.rt` copies).
  - Rewrite `src/liveness/{store,graph,fair,lasso,recover,deadline,past}.rs`, `Digest` in `src/hash.rs`, and `src/audit/sample.rs` to thin wrappers around `mir2rs`-emitted `klaw_core` (preserving parallel `peel` via `std::thread::scope` over `Sync` `klaw_core` block slices) and delete all replaced algorithmic Rust code (~1,500+ LOC).
  - Prove and upload refreshed `rattle/klaw_core/mir/{rpkg.sha256,sources.sha256,cases.txt}`.
- **3. Differential, sanitizer, package, and benchmark verification:**
  - Prove exact verdict, shortest-stem lasso, property, and recall parity via unit tests, `tests/integration/`, `tests/tlc_oracle.rs`, `just fuzz-smoke`, `tests/memory_budget.rs`, `just miri`, `just tsan`, `cargo check --locked --target wasm32-unknown-unknown`, and `just verify-package` (offline without `snek` on `PATH`).
  - Run paired Linux `bench/compare` throughput + `VmHWM` peak RSS checks across `credit-live`, `credit-streams`, `credit-four`, and `abp` (1 and 8 threads), confirming zero sustained throughput (> 0.95×) or RSS (< 1.05×) regression.
  - Run `just fix` and `nix develop --command quest gate just ci`.

## Required

- [crates-io-snek-materialize-release-pipeline.md](/quest/m10/crates-io-snek-materialize-release-pipeline.md) - lands `build.rs`, `Cargo.toml` `include`, unprivileged `release.yml` materialization, `quest.toml`/`justfile` path wiring, and `bench`/`eval` copy lists before moving production Rust code
- [scale-parallel-liveness-and-graph-analysis.md](/quest/m8/scale-parallel-liveness-and-graph-analysis.md) - lands the zero-`recall::Shared`, 4-byte-`Offsets`, bitset-`wedged`, and fast-peel/SCC graph-analysis redesign in Rust first so `rattle/klaw_core` ports the clean engine once without racing `m8` edits

## Related

- [kixel-ai/snek#949](https://github.com/kixel-ai/snek/issues/949) - `mir2rs` `intrinsic spawn` support (removes the outer Rust `std::thread::scope` driver for parallel peeling)
