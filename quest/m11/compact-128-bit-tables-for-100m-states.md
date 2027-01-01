# [M] Compact 128-bit visited storage and benchmark 100M-state scale

## Hosts

- linux - 100M-state Linux `VmHWM` and paired `bench/compare` measurements and `just tsan` require Linux
- x86_64 - `just tsan` requires Linux x86-64

## Goal

Add an opt-in 100M-state scale benchmark, profile the exact peak-memory breakdown of `klaw`'s in-RAM 128-bit safety engine (`39.4–49.3 B/state` on 10.97M `SendCreditStreams`), and ship lossless in-RAM storage/frontier optimizations where profiling proves a clear ≥ 15% peak-RSS win without regressing throughput or weakening the full 128-bit (`n^2 / 2^129`) collision bound.

## Plan

- Decided 2027-01-01 (maintainer, `/quest-plan`): ✅ **Split 100M–1B+ state scaling into a profile-gated in-RAM 128-bit benchmark & compaction quest first (`[M]`) and out-of-core disk-backed storage second (`[M]`), explicitly rejecting quotient-filter bit-elision and any lossy slot width** — PR `#68` previously implemented a quotient filter (`src/matching/quotient.rs`) that elided shard/bucket bits and avoided doubling, and PR `#201` (`836136e`, see `bench/compare/README.md` "Fingerprint matching ROI") deleted it because it peaked at 467–483 MiB (~43–44 B/state) on 8-thread `credit-four` at only ~0.77× the plain `HashTable<[u64; 2]>` throughput; any new compaction must be grounded in a fresh memory breakdown across the visited table, BFS frontier, and worker buffers while preserving every one of the 128 fingerprint bits losslessly (rejected: rebuilding `#68`'s quotient filter; truncating fingerprints into lossy 12-byte slots that silently drop bits and invalidate the `n^2 / 2^129` proof boundary; building out-of-core without first measuring and trimming in-RAM waste).
- **1. Add an opt-in 100M-state scale workload and profile (go/no-go gate) (`bench/compare/`):**
  - Add a `--scale` / explicit case (excluded from default nightly `bench-regress` so nightly stays fast) reaching ~100M distinct states (e.g., 5-group `SendCreditStreams` or a clean parameterized protocol workload).
  - Measure and report the exact 1-thread and 8-thread peak-RSS breakdown on both `credit-four` (10.97M) and the 100M workload: visited table live payload (16 B/state floor) vs `HashTable<[u64; 2]>` capacity slack & resize spikes vs BFS frontier `Vec<M>` peak vs per-worker discovery/bin buffers.
  - Derive the concrete target B/state from that measured breakdown. If profiling shows the plain `HashTable<[u64; 2]>` is already within < 15% of the lossless 128-bit + frontier floor (or no design beats ≥ 15% peak RSS at ≥ 0.98× throughput), keep only the 100M-state benchmark + frontier-trimming wins and hand off directly to `/quest/m11/out-of-core-bfs-and-fingerprint-store.md`.
- **2. Lossless in-RAM optimizations (`rattle/klaw_core/src/matching*.rt`, `src/parallel.rs`, `rattle/klaw/src/parallel.rt`):**
  - Implement visited-table compaction once in `rattle/klaw_core` (consumed by both native-Rattle `rattle/klaw` and crates.io `klaw` via `mir2rs`, keeping hand-written Rust `unsafe_code = "deny"` and zero new dependencies):
    - Trim BFS frontier and per-worker buffer peaks across levels (`src/parallel.rs`: e.g., releasing or shrinking oversized level/bin capacities once a peak level finishes, or compacting level transitions).
    - For visited storage, consider only **lossless** 128-bit layouts distinct from `#68`'s deleted quotient filter (e.g., chunked/sorted-block or open-addressed full-128-bit segments that avoid 2× power-of-two rehash spikes without linear quotient-filter probing regressions). Every one of the 128 fingerprint bits MUST be stored or exactly recoverable from position — zero silent bit truncation.
- **3. Verification:**
  - Add a unit test checking fingerprints differing in any single bit across all 128 bit positions (`0..128`) are always distinguished.
  - Verify exact state counts and shortest traces via brute-force differential tests, `tests/tlc_oracle.rs`, `just fuzz-smoke`, `tests/memory_budget.rs` (tighten `fingerprint` / `parallel fingerprint` B/state caps to lock in wins), `just miri`, and `just tsan`.
  - Run `just fix`, `nix develop --command quest gate just ci`, and paired Linux `bench/compare` + 100M-state runs reporting throughput, `VmHWM`, and `B/state`.

## Required

- [klaw-core-128bit-hash-and-visited-tables.md](/quest/m11/klaw-core-128bit-hash-and-visited-tables.md) - moves 128-bit visited tables into shared `rattle/klaw_core` so compaction is implemented once in Rattle

## Related

- [out-of-core-bfs-and-fingerprint-store.md](/quest/m11/out-of-core-bfs-and-fingerprint-store.md) - extends safety checking past single-machine RAM toward 1B+ states
- [deepen-reduction-and-hash-coverage-audits.md](/quest/m9/deepen-reduction-and-hash-coverage-audits.md) - guards the unsharded `Tables::One` prefix before `SPLIT`
