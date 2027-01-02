# [M] Add opt-in out-of-core BFS and partitioned disk fingerprint store

## Hosts

- linux - large-scale Linux `VmHWM` and disk-backed throughput measurements and `just tsan` require Linux
- x86_64 - `just tsan` requires Linux x86-64

## Goal

Enable `Checker` safety searches to scale past single-machine RAM (100M–1B+ states) via an opt-in, zero-dependency disk-backed BFS frontier and external-merge partitioned 128-bit fingerprint store, preserving exact shortest-trace counterexamples, `.cover*()` witnesses, and sound `max_states`/`max_depth`/`on_progress` semantics.

## Plan

- Decided 2027-01-01 (maintainer, `/quest-plan`): ✅ **Add an explicit opt-in out-of-core storage mode on `Checker` (std-only `std::fs`, no new dependencies, zero impact on in-RAM default) backed by sorted partitioned 128-bit fingerprint runs and disk-spilled BFS levels, decoupled from `m10`/`m11` `rattle/klaw_core` migration waits** — `VISION.md` explicitly targets *"scale past single-machine RAM (100M–1B+ states, in-RAM and out-of-core)"*, and even compacted in-RAM 128-bit tables at ~20 B/state exceed 20 GiB at 1B states; out-of-core BFS lives in `Checker`'s generic Rust `std::fs` path (`src/lib.rs`, `src/search.rs`, `src/matching.rs`) and depends only on `m8`'s in-RAM 100M-state baseline rather than `rattle/klaw_core` (rejected: adding RocksDB/LMDB/mmap crates; silently swapping to disk without caller opt-in; blocking billion-state disk spilling behind `kixel-ai/snek#947`/`#978`).
- **1. Clean public API & zero-trait state codec (`src/lib.rs`, `src/matching.rs`, `src/search.rs`):**
  - Keep the API minimal, zero-dependency, and fail-closed: an opt-in builder configuration on `Checker` (gated to native targets, unavailable on `wasm32`) taking a scratch directory, a positive RAM budget (panicking on zero budget or unwritable paths at setup), and explicit `encode: impl Fn(&M, &mut Vec<u8>)` / `decode: impl Fn(&[u8]) -> M` callbacks (keeping `serde` out and avoiding a new public `Encode`/`Decode` trait or orphan-rule friction; rejecting event-prefix replay as `O(N * d)` CPU-prohibitive at 100M–1B+ states).
  - Document the disk-spill contract, RAM budget semantics, and exact proof boundaries in `src/lib.rs`, `llms.txt`, and `skills/klaw/SKILL.md`.
- **2. Out-of-core BFS + external-merge fingerprint set (streaming sequential I/O near NVMe/SSD bandwidth):**
  - Compute the disk bandwidth roofline first (sequential read/write MB/s of the scratch volume; at 16 B/fingerprint + encoded state size, zero random seeks, large sequential buffered I/O blocks `≥ 256 KiB–1 MiB`, and overlapped double-buffered I/O vs CPU expansion/radix-sort).
  - Partition 128-bit fingerprints by high bits into `P` sorted disk-backed runs plus an in-RAM write buffer up to the configured RAM budget; use linear-time MSB/LSB radix sort over 128-bit fingerprints (instead of `O(N log N)` comparison sort) so CPU sort never bottlenecks streaming merge.
  - At each BFS level boundary (or when the in-RAM fingerprint buffer fills), merge candidate fingerprints against the on-disk sorted fingerprint partitions in sequential streaming I/O (eliminating random disk reads), emitting only genuinely new states into the next level's disk-backed frontier queue.
  - Record compact `(parent_index, event_index)` links in a sequential append-only file (only when witnesses are requested or rebuilt on violation) so failing searches and `.cover*()` goals still replay exact shortest traces from `init`.
  - Clean up scratch files reliably on normal return, `Error`, `Bound::Stopped`, and panic unwind (RAII temp-dir/file guard).
- **3. Soundness, differential oracle, and scale validation:**
  - Prove exact parity (distinct count, generated steps, quiet count, violation rule, shortest trace, coverage witnesses, `max_states`/`max_depth`, and `on_progress` stop) against the in-RAM engine across randomized graphs and `SendCreditStreams` with artificially tiny RAM budgets (e.g., 64 KiB–4 MiB) forcing multi-pass spills and merges on every run.
  - Add a Linux scale measurement exercising a 100M+ state search under a tight RAM cap (e.g., 512 MiB–1 GiB), reporting sustained states/s, `VmHWM` staying under budget, and total disk footprint.
  - Verify `just fix`, `nix develop --command quest gate just ci` (including `wasm-check`), `just miri` (for any buffer/file-guard paths where supported), `just tsan`, and `just fuzz-smoke`.

## Required

- [cache-line-batched-128-bit-visited-table.md](/quest/m8/cache-line-batched-128-bit-visited-table.md) - establishes the 100M-state benchmark and minimizes in-RAM bytes/state before spilling
