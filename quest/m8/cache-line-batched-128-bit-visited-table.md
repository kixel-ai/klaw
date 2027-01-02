# [M] Single-cache-line batched 128-bit visited table, DRAM MLP prefetching, and 100M-state scale

## Hosts

- linux - 100M-state Linux `VmHWM`, `perf` roofline profiling, paired `bench/compare` measurements, and `just tsan` require Linux
- x86_64 - `just tsan` and x86-64 hardware-counter / AES-VAES profiling require Linux x86-64

## Goal

Push `klaw`'s lossless 128-bit visited storage and lookup loop (`src/matching.rs`, `src/matching/dense.rs`, `src/matching/prefix.rs`, `src/search.rs`, `src/parallel.rs`) toward hardware DRAM bandwidth, LFB/MLP, and lossless memory limits: add an opt-in 100M-state scale benchmark and roofline profiler, prototype and land a purpose-built **1-cache-line-per-lookup**, **batched software-pipelined** lossless 128-bit table (pure `Vec`/chunks + bitwise ops — zero bit truncation, preserving the full `n^2 / 2^129` bound and `Prefix`'s exact-`Eq` `Hash` guard up to `SPLIT`) **if it passes the explicit numeric go/no-go gate below** (and upon passing, retire `hashbrown` from `src/matching*` and remove `kixel-ai/rattle#246` from `m11`'s `## Waiting`), targeting serial `credit-four` (10.97M states) peak RSS from `39.4 B/state` toward `≤ 28 B/state` (visited table toward `~18–21 B/state` vs the 16 B/state floor) and 1-thread `credit-four` safety throughput from `1.53M states/s` toward `≥ 2.5–3.5M states/s` by hiding DRAM miss latency across Line Fill Buffers.

Non-goals: lossy slot widths or quotient-filter bit elision (PR `#68` was deleted in PR `#201` because it ran at `0.77×` throughput and `43–44 B/state`); changing `Station`/multi-core lock-bouncing or 24-core scaling architecture (owned by [scale-parallel-safety-bfs-to-host-cores.md](/quest/m8/scale-parallel-safety-bfs-to-host-cores.md)); out-of-core disk storage (owned by [out-of-core-bfs-and-fingerprint-store.md](/quest/m11/out-of-core-bfs-and-fingerprint-store.md)).

## Plan

- Decided 2027-01-01 (maintainer, `/quest-plan`): ✅ **Unblock lossless 128-bit visited-table redesign now in Rust using plain `Vec`/chunks arrays (deleting `hashbrown` from `src/matching*` and dropping `kixel-ai/rattle#246` from `m11`), targeting DRAM cache-line count (2 → 1), LFB memory-level parallelism (MLP 1 → 12–16), and lossless 18–21 B/state storage simultaneously** — on `credit-four` (10.97M states, 35.2M transitions, 275 MiB working set = 7.6× L3), `hashbrown::HashTable<[u64; 2]>` suffers 2 sequential random DRAM misses per lookup (separate control and slot arrays) at MLP = 1 (`~140 ns/transition` stall ≈ 69% of 7.15s serial runtime; 8 threads pull only `~5–6 GB/s` ≈ 6% of DDR5 peak) at `~25 B/state` table cost (`39.4 B/state` total serial); a flat 1-cache-line bucket table with batched lookups attacks both latency and bytes/state at the root and ports directly to `rattle/klaw_core` without `std::collections::HashTable` (rejected: waiting on `snek#978` + `rattle#246` to port `hashbrown` and rewrite it twice; quotient-filter bit elision or lossy <128-bit slots).
- **1. Add 100M-state scale workload and compute hardware roofline (`bench/compare/`):**
  - Add an opt-in `--scale` / explicit 100M-state case (e.g., 5-group `SendCreditStreams` or parameterized protocol workload reaching ~100M distinct states, excluded from default nightly `bench-regress` so nightly stays fast).
  - Run `perf stat` (cycles, instructions, IPC, LLC-load-misses, L1d-misses, branch-misses) and a peak-memory breakdown (visited payload 16 B/state floor vs table capacity/resize slack vs BFS frontier peak vs worker buffers) on `credit-four` (10.97M) and 100M states (1 and 8 threads). Record the measured hardware ceiling (cycles/transition, DRAM lines/transition, GB/s vs STREAM peak, exact B/state floor) before editing code.
- **2. Purpose-built lossless 1-cache-line 128-bit table (`src/matching.rs`, `src/matching/dense.rs`, `src/matching/prefix.rs`):**
  - Prototype and hillclimb concrete lossless 128-bit bucket layouts in a throwaway benchmark (keeping only measured winners, reverting non-wins in full):
    - **Candidate A**: 64-byte cache-line-aligned buckets (`#[repr(align(64))]`) holding 4 × `[u64; 2]` fingerprints (64 B = 1 cache line, zero-sentinel `[0, 0]` tracked via a single `has_zero: bool` per shard so all `2^128` bit patterns are lossless!) with bounded linear/quadratic bucket probing at high load factor (~80–85% → **18.8–20 B/state** and **1 DRAM cache line per lookup**!).
    - **Candidate B**: 64-byte cache-line buckets with 3 × `[u64; 2]` slots + inline 16-byte tag/occupancy header or 2-choice / cuckoo / Robin-Hood / hopscotch bucket displacement (higher load factor ~88–92% → **17.4–18.2 B/state**, still 1 cache line on hit).
    - **Numbered table (`Dense` / `Index` in `src/matching/dense.rs`)**: eliminate the wasted 4-byte `worker: u32` in `(Fingerprint, Number)` (store compact 20 B `(Fingerprint, u32)` or split parallel numbering into global/level-relative `u32` so liveness visited drops from 24 B + slot overhead toward ≤ 22–24 B/state total).
  - **Explicit go/no-go gate for replacing `hashbrown`:** ship the custom flat 1-cache-line table (replacing `hashbrown` in `src/matching.rs`, `src/matching/dense.rs`, and optionally `src/matching/prefix.rs`) **only if** paired Linux benchmarks prove lossless 128-bit parity, no dev-profile `credit-live` regression (`≥ 0.95×`), and **at least one of**:
    1. `≥ 15%` peak-RSS reduction on `credit-four` (10.97M) / 100M states at `≥ 0.98×` paired throughput across `credit-live`, `credit-streams`, `credit-four`, and `abp`, **or**
    2. `≥ 1.25×` paired `credit-four` throughput (via 1-cache-line + LFB/MLP batching) at `≤ 1.00×` peak RSS across those workloads.
    If the custom table passes this gate, delete `hashbrown` usage from `src/matching*` and remove the `kixel-ai/rattle#246` wait from `/quest/m11/klaw-core-128bit-hash-and-visited-tables.md` in the same PR. If no custom flat layout beats `hashbrown` on this gate, keep `hashbrown` (keeping only the 100M-state scale benchmark, roofline profile, `Dense` 20 B compaction, and any proven batched-prefetch wins on `hashbrown`) and leave `kixel-ai/rattle#246` active in `m11`.
  - Remember `Cargo.toml` / `.github/scripts/manifests.py` still keep `hashbrown` while `src/history/key.rs` uses it; once all callers leave `hashbrown`, drop it from `Cargo.toml` and update `manifests.py` + `test_manifests.py`.
  - Keep `src/matching/prefix.rs`'s exact-`Eq` `Hash`-mismatch guard up to `SPLIT = 16_384` intact and unwind-safe.
- **3. Batched software-pipelined lookup & DRAM MLP saturation (`src/matching.rs`, `src/search.rs`, `src/parallel.rs`):**
  - Expose concrete `#[inline(never)]` batched table operations (`note_batch`, `find_batch`) so dev builds with `[profile.dev.package.klaw] opt-level = 3` stay fast while paying one call per batch instead of one call per transition!
  - **Parallel `Bin::look_up` (`src/parallel.rs`)**: already holds up to `BIN = 64` fingerprints in `self.prints` — drive `note_batch` / `find_batch` across the whole bin!
  - **Serial `src/search.rs`**: add a small fixed-size candidate batch buffer (e.g., 16–32 transitions accumulated from the frontier while preserving exact serial BFS admission order, invariant/violation priority, `max_states`/`max_depth` cut order, and panic blame!) so serial BFS also saturates core LFBs (MLP 1 → 12–16)!
  - Benchmark **pure-safe split-phase batching** (touching independent bucket headers across `16–32` fingerprints in a dependency-free pass so the CPU's OOO ROB issues all DRAM loads concurrently with zero `unsafe`!) vs explicit `core::arch::x86_64::_mm_prefetch` (gated on `not(miri)` and `manifests.py` allowlist ONLY if it delivers a clear measured gain beyond pure-safe split-phase batching).
- **4. Profile-gated hash follow-through (`src/hash.rs`, `src/hash/aes.rs`):**
  - Re-profile with `perf stat` AFTER DRAM stalls are hidden. Only if hashing now accounts for > 15% of runtime cycles, optimize `Buffer::push` (eliminate per-field variable shifts / store-forwarding stalls) or add runtime-detected 2-wide VAES (`vaes`+`avx2`) and keep strictly what beats the paired benchmark.
- **5. Verification:**
  - Verify every one of the 128 bit positions (`0..128`) plus the all-zero `[0, 0]` sentinel fingerprint is distinguished losslessly in unit tests.
  - Verify exact state counts, shortest traces, `Prefix` broken-`Hash` detection, and unwind safety via brute-force differential tests, `tests/tlc_oracle.rs`, `just fuzz-smoke`, `just miri`, and `just tsan`.
  - Tighten `tests/memory_budget.rs` (`safety`, `parallel safety`, `quotient`, `canonical`, `serial liveness`, `WF`, `SF`) caps to lock in the measured bytes/state wins.
  - Run `just fix`, `nix develop --command quest gate just ci`, and paired Linux `bench/compare` (release + dev-profile `credit-live` + 100M-state scale run) reporting cycles/transition, DRAM GB/s, throughput, `VmHWM`, and `B/state`.

## Related

- [scale-parallel-safety-bfs-to-host-cores.md](/quest/m8/scale-parallel-safety-bfs-to-host-cores.md) - scales the multi-core BFS architecture on top of this 1-cache-line batched table
- [klaw-core-128bit-hash-and-visited-tables.md](/quest/m11/klaw-core-128bit-hash-and-visited-tables.md) - ports this `hashbrown`-free 1-cache-line 128-bit table directly into `rattle/klaw_core` without needing `kixel-ai/rattle#246`
- [out-of-core-bfs-and-fingerprint-store.md](/quest/m11/out-of-core-bfs-and-fingerprint-store.md) - extends safety checking past single-machine RAM toward 1B+ states
