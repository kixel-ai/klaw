# [S] Compact keyed History table and eliminate double capped lookups

## Hosts

- linux - paired Linux `VmHWM` `bench/compare` measurements and `just tsan` require Linux
- x86_64 - `just tsan` requires Linux x86-64

## Goal

Replace `src/history/key.rs`'s hand-rolled `Bucket` + `Entry.next` linked list with a direct `HashTable<u32>` (saving 32+ bytes per admitted key and collapsing probes to one), eliminate double `key.seen()` lookups on `Visit::Capped`, and remove redundant root `set_path` locks and dead trait bounds — verified by `tests/memory_budget.rs`, Miri/TSan, and paired `bench/compare` throughput + `VmHWM` checks.

## Plan

- Decided 2027-01-01 (maintainer, `/quest-plan`): ✅ **Scope the `HashTable<u32>` compaction and `Visit::Capped` cleanup as an independent `[S]` follow-up quest related to #267 rather than mutating the in-flight PR #279** — avoids merge conflicts with PR #279's active benchmarks and `project_and_admit` work while ensuring the structural 32+ B/entry table overhead and `Visit::Capped` double-lock bugs are resolved cleanly (rejected: editing the claimed #267 quest file mid-PR; leaving `Bucket` + `Entry.next` in place).
- **Compact `TypedStore` storage (`src/history/key.rs`):**
  - Replace `HashTable<Bucket>` + `Entry.next: Option<usize>` with `HashTable<u32>` storing `entries` indices directly, keeping `Entry.hash` as the table's rehash source (so table growth never invokes user `Hash` under the mutex), as the lookup prefilter, and for `audit` sample hash-consistency checks. Preserve strict unwind/poison safety (all user `Eq`/`Hash` complete before mutating `entries` or `buckets`, and duplicate keys drop outside the mutex).
  - Break early in `lookup` once `same_depth` (or `matching` when `!per_depth`) is found, and keep the `equal history keys hash differently` assertion intact for `audit` sample checks.
  - Shrink `Entry.depth` from `usize` to `u32` (and store `path` compactly or audit-only if worthwhile), and drop the unused `K: Clone` bound inside `src/history/key.rs` (keeping public `0.10.x` method signatures unchanged).
- **Eliminate redundant locks in `src/history.rs`:**
  - Return whether a capped key was already seen from `evaluate_once` so `search()` does not call `key.seen()` a second time (4–8 mutex locks + repeated `Eq`/audit sample) on `Visit::Capped`.
  - Skip calling `key.set_path(entry, 0)` on the root when `!evaluator.audit`.
- **Verification:**
  - Tighten `tests/memory_budget.rs`'s `keyed history` bytes/state ceiling (currently `191 B/state`) to lock in the memory reduction.
  - Confirm all keyed cap, audit, merge-audit, and unwind/poison tests stay green, and run `just fix`, `nix develop --command quest gate just ci`, `just miri`, `just tsan`, and paired Linux `bench/compare` measurements on keyed `History` workloads.

## Related

- [revert-history-first-offer-lookahead.md](/quest/m0/revert-history-first-offer-lookahead.md) - simplifies `src/history.rs`
