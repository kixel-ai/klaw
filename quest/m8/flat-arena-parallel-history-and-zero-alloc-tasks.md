# [M] Flat-arena parallel History, uncontended keyed store, and low-allocation Tasks polling

## Hosts

- linux - paired Linux `bench/compare` (`async-sem`, `async-sem-keyed`, `async-sem-merged`), allocation profiling, and `just tsan` require Linux
- x86_64 - `just tsan` requires Linux x86-64

## Goal

Eliminate the 24× memory / 300× allocation bloat in parallel `Histories` (`src/history/threads.rs`: currently `33,792` allocations and `216 B/state` for `16,383` histories vs serial `109` allocations and `9 B/state`), remove single-mutex contention in `src/history/key.rs`, and cut per-poll/per-spawn heap allocation overhead in `Tasks` (`src/tasks.rs`), pushing `async-sem`, `async-sem-keyed`, `async-sem-merged`, and parallel `Histories` toward hardware allocation and core-scaling limits while preserving byte-for-byte identical verdicts, witnesses, panic blame, and stale-waker/orphan detection.

Non-goals: changing the public `History` or `Tasks` trait/method signatures; weakening stale-waker or orphan detection semantics; retiring `src/history/key.rs`'s exact `Eq` semantics on keyed histories.

## Plan

- Decided 2027-01-01 (maintainer, `/quest-plan`): ✅ **Rewrite parallel `History` worker buffering onto persistent `Crew` + flat per-worker arenas, shard/batch `TypedStore` admission, and eliminate redundant `Tasks` per-poll `Arc<Signal>` and double-box allocations** — `tests/memory_budget.rs:274` exposes a 24× peak-byte and 300× allocation gap between serial (`9 B/state`, 109 allocs) and parallel (`216 B/state`, 33,792 allocs) `History` caused by per-level `thread::scope` spawns and per-child `Vec<E>` allocations; `src/history/key.rs` funnels all threads through one `Mutex<Inner<K>>`; and `src/tasks.rs` allocates a fresh `Arc<Signal>` on every `poll()` even when no external clone exists (`strong_count == 2`) plus double-boxes every spawned future and its output (rejected: leaving parallel `History` and `Tasks` at "first working result" with 2+ heap allocations per history/poll).
- **1. Profile allocations, cycles, and contention first:**
  - Measure allocation count per history/poll, peak live heap bytes, and wall time on `async-sem`, `async-sem-keyed`, `async-sem-merged`, `tests/memory_budget.rs`'s `parallel history` / `keyed history`, and a multi-threaded `Histories::threads(8)` benchmark (including both cheap-step and keyed workloads).
- **2. Persistent `Crew` and flat per-worker arenas for parallel `History` (`src/history/threads.rs`, `src/history/search.rs`):**
  - Reuse a persistent `Crew` worker pool across levels of a `Histories::threads` search instead of calling `thread::scope` + `scope.spawn` on every level.
  - Replace `Extended { children: Vec<Child> }` and `Child { offers: Vec<E>, ... }` (which allocate a separate `Vec` for every parent and every accepted child!) with flat per-worker arena buffers (mirroring serial `Kept`'s flat `offers`/`ends` + flat child/verdict slices indexed by range), reusing worker arena allocations across levels.
  - Target cutting `tests/memory_budget.rs` `parallel history` from `33,792` allocations / `216 B/state` down to `≤ 512` allocations (`O(workers * log N)`) and `≤ 32 B/state`, while keeping exact serial parent/offer order, panic blame, speculative cut rules, and unwind safety.
- **3. Eliminate global `Mutex` bottleneck and evaluate `hashbrown` retirement in `src/history/key.rs`:**
  - Remove the single-global-`Mutex<Inner<K>>` contention in `TypedStore` under parallel keyed histories: keep per-worker local candidate buffers (no mutex lock on `project` / `discard`!) and batch/shard key admission cleanly without breaking exact serial admission order, `audit`/`audit_merges`, or unwind safety (dropping duplicate keys outside any lock).
  - Profile `keyed history` (`103 B/state` in `tests/memory_budget.rs`) and `async-sem-keyed`/`async-sem-merged`: if replacing `TypedStore`'s `hashbrown::HashTable<u32>` with a flat open-addressed index table matches or beats `async-sem-keyed` and `async-sem-merged` throughput and memory, do so cleanly (and if `src/matching*` has also retired `hashbrown`, drop `hashbrown` from `Cargo.toml` and update `.github/scripts/manifests.py` + `test_manifests.py` to enforce zero runtime dependencies!).
- **4. Zero-alloc signal reuse and lazy waker/stale allocation in `Tasks` (`src/tasks.rs`):**
  - **Lazy initial `Signal` and reuse of uncloned `Signal` on poll (`src/tasks.rs:276-288, 334-340`)**: a freshly spawned task has never been polled and needs neither a `Signal`/`Waker` nor a `stale: Arc<AtomicBool>` until polled/superseded. On `poll_spurious`, when `Arc::strong_count(signal) == 2` (only the slot's own `signal` and `waker` exist — zero external waker clones survive, so no stale wake can ever fire on this `Signal`!), reset `signal.ready.store(false, Ordering::Release)` in place and reuse the existing `signal` + `waker` with **zero heap allocation**; only when `Arc::strong_count(signal) > 2` (a prior waker clone actually escaped) mark `superseded = true` and allocate a fresh `Signal`!
  - **Eliminate per-task `stale: Arc<AtomicBool>` allocation**: replace per-task `Arc::new(AtomicBool::new(false))` with a single pool-level bitset (`Arc<AtomicU64>` for tasks `0..64`, overflowing cleanly for `≥ 64` tasks) or lazy allocation created only when a waker with `strong_count > 2` is actually superseded — keeping `unsafe_code = "deny"` and 100% identical `stale_waker` / `is_stale_waker` / `orphaned` semantics while cutting per-task heap allocations by ~3–5×!
- **5. Verification:**
  - Verify exact stale-waker detection (including waker cloned before ready poll vs uncloned), orphan detection (`strong_count == 2`), cancellation drop timing, panic unwind safety, and exact serial-vs-parallel `History` report/witness parity via `src/history/test.rs`, `src/history/key/test.rs`, `src/history/threads/test.rs`, `src/tasks/test.rs`, `just fuzz-smoke`, `just miri`, and `just tsan`.
  - Tighten `tests/memory_budget.rs` (`parallel history`, `keyed history`, `history`) allocation and byte caps to lock in the wins.
  - Run `just fix`, `nix develop --command quest gate just ci`, `cargo check --locked --target wasm32-unknown-unknown`, and paired Linux `bench/compare` on `async-sem`, `async-sem-keyed`, and `async-sem-merged`.

## Related

- [cache-line-batched-128-bit-visited-table.md](/quest/m8/cache-line-batched-128-bit-visited-table.md) - removes `hashbrown` from `src/matching*` (enabling zero runtime dependencies once `src/history/key.rs` migrates too)
- [rattle-klaw-history-and-async-tasks.md](/quest/m10/rattle-klaw-history-and-async-tasks.md) - carries clean `History` and `Tasks` designs into native-Rattle `rattle/klaw`
