# [M] Move 128-bit fingerprinting and visited tables into rattle/klaw_core and retire hashbrown + src/hash/aes.rs

## Hosts

- linux - runs paired Linux `bench/compare` throughput + `VmHWM` peak RSS checks, `just miri`, and `just tsan`
- x86_64 - verifies AES-NI hardware dispatch and `just tsan`

## Goal

Implement and prove `klaw`'s 128-bit state fingerprinting (SipHash-1-3-128 + 4-round `core::simd::aes` word-packed batching) and insertion-ordered dense + 1024-shard 128-bit visited tables inside `rattle/klaw_core/`, switch both native-Rattle `rattle/klaw/` and crates.io `klaw` (via `mir2rs`) onto `klaw_core` while preserving `m9`'s exact-prefix `Eq` `Hash`-coverage guard up to `SPLIT`, migrate `src/history/key.rs` off `hashbrown::HashTable`, and delete `src/hash/aes.rs` (the last hand-written `unsafe` block in `src/`), `src/matching.rs`, `src/matching/dense.rs`, and the `hashbrown` Cargo dependency — matching or beating `bench/compare` throughput and `tests/memory_budget.rs` peak bytes/state.

Non-goals: cutting in-RAM storage below the current `hashbrown` layout (owned by [compact-128-bit-tables-for-100m-states.md](/quest/m11/compact-128-bit-tables-for-100m-states.md)); moving Rust `M::hash` trait dispatch into `mir2rs` (the Rust facade feeds pre-hashed/word-packed chunks or `[u64; 2]` fingerprints until `m12`).

## Plan

- **1. 128-bit fingerprinting in `rattle/klaw_core` (`rattle/klaw_core/src/hash.rt`):**
  - Implement portable SipHash-1-3-128 and 4-round `core::simd::aes::enc_round` word-packed batching (matching `src/hash.rs` and `src/hash/aes.rs`), proved `#![never_panics]` on 64-bit MIR.
  - Benchmark `mir2rs` AES-NI / ARMv8 AES dispatch ([`kixel-ai/snek#947`](https://github.com/kixel-ai/snek/issues/947)) against current `src/hash/aes.rs` on `bench/compare`: if an opaque byte-slice boundary loses measurable throughput vs Rust's inlined `#[target_feature(enable = "aes")] fn digest<T: Hash>`, keep the thin word-packing `Hasher` buffer inline in the Rust facade and invoke `mir2rs`'s specialized 4-block AES permutation per batch, verifying ≥ 0.95× paired throughput before deleting `src/hash/aes.rs`.
- **2. 128-bit visited & dense fingerprint tables (`rattle/klaw_core/src/matching.rt`, `dense.rt`) while preserving `m9`'s exact-prefix `Eq` guard:**
  - Build `Visited`, post-`SPLIT` 1024-shard `Shards` (`SPLIT = 16_384`), and insertion-ordered `Dense` / `Index` tables over `std::collections::HashTable` / raw custom-hash entry ([`kixel-ai/rattle#246`](https://github.com/kixel-ai/rattle/issues/246)) using `fp[0]` directly as the 64-bit hash with zero re-hashing and zero key duplication.
  - **Preserve `m9`'s exact-prefix `Hash`-coverage guard ([deepen-reduction-and-hash-coverage-audits.md](/quest/m9/deepen-reduction-and-hash-coverage-audits.md)):** because non-generic `klaw_core` cannot hold generic user states or call user `Eq`, keep the pre-`SPLIT` exact-state prefix check (`Tables::One` holding states alongside their fingerprints and comparing with user `Eq` up to `SPLIT`) in the generic layer — both in crates.io `klaw`'s Rust facade and in native-Rattle `rattle/klaw/` — and delegate post-`SPLIT` sharded/dense 128-bit storage to `klaw_core`. Verify all `m9` broken-`Hash` detection tests continue failing loudly!
  - Export concrete `Sync` sharded-table handles under `[rs]` in `rattle/klaw_core/snek.toml` so both single-threaded and multi-threaded `Checker` (and native-Rattle `rattle/klaw/`) share one proven visited table.
- **3. Replace `src/history/key.rs`'s `hashbrown::HashTable` and retire `hashbrown` + `src/hash/aes.rs` (`Cargo.toml`, `src/hash*`, `src/matching*`, `src/history/key.rs`, `.github/scripts/manifests.py`):**
  - Replace `src/history/key.rs:9`'s `hashbrown::HashTable<usize>` (which indexes user keys by `Eq`) with either `std::collections::HashMap` (or an index table over `klaw_core` / `std` with a custom `Eq` check) verified against `bench/compare` `async-sem-keyed` and `tests/memory_budget.rs` (if `hashbrown` cannot be retired from `src/history/key.rs` without regressing `async-sem-keyed`, keep `hashbrown` scoped strictly to `src/history/key.rs` and document why).
  - Switch `rattle/klaw/src/search.rt` from `HashMap<C::Key, usize>` onto `klaw_core`'s 128-bit visited tables (with its generic pre-`SPLIT` exact-prefix guard).
  - Switch crates.io Rust `klaw` onto `mir2rs`-emitted `klaw_core` matching/hashing, drop `hashbrown` from `Cargo.toml` (once `src/history/key.rs` is migrated, leaving zero runtime crates.io dependencies), update `.github/scripts/manifests.py` (`manifests.py:16` dependency check and `unsafe` allowlist removing `src/hash/aes.rs`) plus `test_manifests.py`, and delete the replaced Rust code.
- **4. Verification:**
  - Verify all 128 single-bit flip tests, `m9`'s exact-prefix `Hash`-coverage guard tests, `tests/memory_budget.rs`, `just fuzz-smoke`, `tests/tlc_oracle.rs`, `just miri`, `just tsan`, `cargo check --locked --target wasm32-unknown-unknown`, `just verify-package`, and paired Linux `bench/compare` throughput (≥ 0.95×) + `VmHWM` peak RSS (≤ 1.05×) across `credit-live`, `credit-streams`, `credit-four`, `abp`, and `async-sem-keyed`.
  - Run `just fix` and `nix develop --command quest gate just ci`.

## Waiting

- kixel-ai/rattle: expose public `std::collections::HashTable` / raw custom-hash entry API ([kixel-ai/rattle#246](https://github.com/kixel-ai/rattle/issues/246)) and land `simd::aes` MIR ops (`quest/m1/crypto-simd-and-zeroize-mir-ops.md`, PR `#208`); verify both are merged on `kixel-ai/rattle` `main` and picked up by `snek`'s bundled Rattle pin
- kixel-ai/snek: land `quest/m21/lower-crypto-simd-and-zeroize.md` (sub-item of [kixel-ai/snek#596](https://github.com/kixel-ai/snek/issues/596), verified by `quest/m21/lower-crypto-simd-and-zeroize.md` being deleted on `kixel-ai/snek` `main`) and `mir2rs` runtime-detected hardware AES-NI / ARMv8 AES dispatch ([kixel-ai/snek#947](https://github.com/kixel-ai/snek/issues/947)); verify both are landed on `kixel-ai/snek` `main`

## Required

- [extract-klaw-core-graph-and-liveness-mir2rs.md](/quest/m10/extract-klaw-core-graph-and-liveness-mir2rs.md) - establishes `rattle/klaw_core` and `mir2rs` integration
- [deepen-reduction-and-hash-coverage-audits.md](/quest/m9/deepen-reduction-and-hash-coverage-audits.md) - defines the pre-`SPLIT` exact-prefix `Eq` `Hash` guard that must be preserved across the port

## Related

- [compact-128-bit-tables-for-100m-states.md](/quest/m11/compact-128-bit-tables-for-100m-states.md) - builds 100M-state compaction directly on top of `rattle/klaw_core`'s 128-bit tables
- [rattle-klaw-parallel-bfs-and-liveness.md](/quest/m11/rattle-klaw-parallel-bfs-and-liveness.md) - shares `klaw_core`'s 1024-shard 128-bit tables across native-Rattle BFS workers
