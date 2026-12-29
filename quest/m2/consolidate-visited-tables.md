# [M] Consolidate visited-state tables and benchmark quotient filter ROI

## Goal

Unify the duplicated sharded chunked visited-table implementations (`matching::dense::Dense` and `liveness::store::Index`) into one table abstraction, and either justify or delete the 417-LOC hand-rolled quotient filter (`src/matching/quotient.rs`) based on measured RSS and throughput benchmarks.

## Plan

- Unify `src/matching/dense.rs` (`Dense<M, N>`, `CHUNK = 32`) and `src/liveness/store.rs` (`Index<T, H>`, 1 MiB chunks, identical `SPLIT = 1 << 14` / `SHARDS = 1 << 10` sharding) into a single sharded chunked table supporting both unnumbered (`N = ()`) and numbered (`N = u32`) lookups with appropriately sized chunks to reduce per-chunk allocator overhead on multi-million-state runs.
- Run a controlled head-to-head benchmark on Linux (`bench/compare`) comparing `src/matching/quotient.rs` (`Fingerprints`, 417 LOC) against a plain sharded `HashTable<[u64; 2]>` (preserving out-of-line non-generic `wide::note`/`find` for dev-build speed) on `SendCreditStreams` (10.97M states) and `abp` (810k states) in both release and dev-opt-klaw builds:
  - Delete `src/matching/quotient.rs` and `src/matching/quotient/test.rs` unless it saves ≥20% total peak RSS on `SendCreditStreams` 4-group or `abp` without regressing throughput.
  - If it meets the ≥20% RSS threshold, keep it and record the exact measured delta in the PR.
- Keep zero new crate dependencies (`hashbrown` only) and preserve exact `Eq` / 128-bit `.fingerprint()` semantics and dev-build throughput.
- Verify with `nix develop --command quest gate just ci` and report before/after RSS and states/sec in the PR.

## Related

- [/quest/m2/parallel-liveness-single-pass.md](/quest/m2/parallel-liveness-single-pass.md) - consumes the unified numbered visited table in parallel liveness
