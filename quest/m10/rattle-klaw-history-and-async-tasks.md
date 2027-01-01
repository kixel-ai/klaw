# [M] Port History (bounded + keyed) and Tasks (native Rattle futures) into rattle/klaw

## Hosts

- linux - proves 64-bit Rattle MIR via `snek prove` on `aarch64` and `x86_64` and runs `snek test`
- x86_64 - executes `async fn` future tests natively prior to [`kixel-ai/snek#950`](https://github.com/kixel-ai/snek/issues/950)

## Goal

Implement full `History` / `Histories` (including `up_to`/`max_depth`, `HistoryWalk`, `.key()` deduplication with `CanAudit`/`WeakenAudit` typestates and merge auditing) and single-threaded `Tasks` (exhaustive polling, spurious wakes, cancellation, stale-waker detection, and orphaned background-driver detection over Rattle's native `core::future::Future` + `core::task::Waker`) inside `rattle/klaw/`, preserving copyable cross-replay `TaskHandle<T>` semantics and loud misuse detection (never returning `Disabled` on an unspawned id).

Non-goals: parallel `Histories::threads` speculative expansion (added alongside parallel BFS in [rattle-klaw-parallel-bfs-and-liveness.md](/quest/m11/rattle-klaw-parallel-bfs-and-liveness.md)); `site/wasm` `snek js` compilation (owned by [rewrite-site-wasm-to-snek-js.md](/quest/m12/rewrite-site-wasm-to-snek-js.md)).

## Plan

- **1. `History`, `Histories`, and `HistoryWalk` (`rattle/klaw/src/history.rt`, `rattle/klaw/src/history/{search,key}.rt`):**
  - Port `History` (`type Event: Clone + Eq + Debug + Drop`, `type State: Drop` without requiring `Clone`/`Eq`/`Hash`), `HistoryStep`, `HistoryCommit`, `walk_history`/`HistoryWalk`/`HistoryWalkError`, and `history()`/`Histories` with `Unset` → `DepthPolicy` (`.max_depth(d)` / `.up_to(d)`), `max_histories`, `cover*`, `find*`, `on_progress`, and sole-parent live-state carry.
  - Port `.key(f)` deduplication unifying `Histories` onto `CanAudit`/`WeakenAudit` (matching [tighten-history-and-refinement-typestates.md](/quest/m9/tighten-history-and-refinement-typestates.md)), compact parent-link replay (`Paths`), and merge auditing.
- **2. `Tasks` over native Rattle `core::future::Future` and `core::task::Waker` (`rattle/klaw/src/tasks.rt`):**
  - Use Rattle's native `core::future::{Future, DynFuture}`, `PinBoxDyn<dyn DynFuture<Output = Box<dyn Any + Drop>> + Drop>`, `core::task::{Context, Poll, Task, Waker}` (`Waker::new(Arc::clone(&signal))`), and `Arc::strong_count` for orphan detection (`!signal.is_ready() && Arc::strong_count(signal) == 2`), preserving exact semantics for `spawn`, `spawn_background`, `poll`, `poll_handle`, `poll_spurious`, `cancel`, `apply`, `replay`, `offer*`, `output`, `orphaned`, `stale_waker`, `is_stuck`, `check_stuck`, `check_settled`, and `all_done`.
  - **Preserve `Copy` cross-replay `TaskHandle<T>` semantics:** keep `TaskHandle<T>` as a `Copy` `(usize, PhantomData<fn() -> T>)` index looked up in whichever `Tasks` pool is passed (so handles copied out of borrowed states — as in `eval/cold-start/tasks/05-async-tasks` — and reused across replays work identically to Rust `klaw`). Store the typed output inside the pool's slot (`Option<Box<dyn Any + Drop>>`) with `output(&self, handle: TaskHandle<T>) -> Option<&T>` marked `#[partial]` where Rattle's `core::any::Any` proof contract (`rattle/library/core/src/any.rt:13-15`) does not cover generic `T` (documenting the proof boundary cleanly and checking `TypeId` loudly on mismatch).
  - **Explicit misuse vs `#![never_panics]` contract (never return `Disabled` on model bugs):** mark misuse-trapping methods (`Tasks::poll`, `Tasks::poll_handle`, `Tasks::poll_spurious`, `Tasks::cancel`, `Tasks::output` on unspawned/wrong-type ids, and failed audits) explicitly `#[partial]` with tight `panics_only_if { ... }` preconditions — keeping internal search/replay loops `#![never_panics]` while guaranteeing an unspawned `TaskId` or broken model ALWAYS fails loudly and is never silently skipped as `Disabled`.
- **3. Verification:**
  - Port native-Rattle tests mirroring `src/history/test.rs`, `src/history/key/test.rs`, `src/tasks/test.rs`, `examples/history.rs`, and `examples/async_tasks.rs` (including cross-replay `Copy` `TaskHandle<T>` reuse, loud unspawned-id failure, cancel-safety, lost wakeups, stale wakers, and orphaned background drivers).
  - Run `snek prove --check klaw` + non-coroutine `snek test` on both `aarch64` and `x86_64` (gating `async fn` test execution to `platforms = ["linux/x86_64"]` until [`kixel-ai/snek#950`](https://github.com/kixel-ai/snek/issues/950) lands), `just fix`, and `nix develop --command quest gate just ci`.

## Required

- [rattle-klaw-api-audit-refinement-and-properties.md](/quest/m10/rattle-klaw-api-audit-refinement-and-properties.md) - provides consuming `Step`/`Commit`, `Rules`, and unified `CanAudit`/`WeakenAudit` typestates

## Related

- [compact-keyed-history-table-and-capped-lookup.md](/quest/m8/compact-keyed-history-table-and-capped-lookup.md) - keyed-history lookup invariants to match
- [rewrite-site-wasm-to-snek-js.md](/quest/m12/rewrite-site-wasm-to-snek-js.md) - consumes `rattle/klaw` `History` + `Tasks` for `semaphore`
- [kixel-ai/snek#950](https://github.com/kixel-ai/snek/issues/950) - required for running `async fn` Rattle futures via `mir2llvm`/`snek js` on `aarch64`/`wasm32` (native `x86_64` Rattle already executes `async fn`)
