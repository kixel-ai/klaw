# [S] Harden Tasks with orphaned-waker detection, opaque TaskId, and schedule helpers

## Goal

Make `klaw::tasks::Tasks` catch dropped/unregistered foreground wakers immediately via `Arc::strong_count` in `Tasks::orphaned()` and `Tasks::is_stuck()`, make `TaskId`'s inner `usize` private and fail loud (panic) on unspawned `TaskId`s instead of silently returning `Disabled`, and provide `TaskStep` offer/replay/check helpers that cut async `History` model boilerplate by ~70%.

Non-goals: adding a state-graph `WaitToken` task runner (closed in #57); adding an async runtime dependency.

## Plan

Settled design choices:

- **Orphaned waker reporting**: ✅ Report orphaned foreground wakers (`!signal.is_ready() && Arc::strong_count(signal) == 2`) via `Tasks::orphaned() -> Option<TaskId>` and include them in `Tasks::is_stuck()` (producing clean `Violation` traces in `invariant()` / `check_stuck()` rather than panicking inside `Tasks::poll()`) (rejected: panicking or returning a separate error inside `poll()`, which would break negative controls and miss wakers dropped later by another task).

Implementation:

1. **Opaque `TaskId` and fail-loud bounds checks (`src/tasks.rs`)**:
   - Change `pub struct TaskId(pub usize)` to `pub struct TaskId(usize)` and add `pub fn index(self) -> usize { self.0 }` (keep `Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Display`).
   - In `Tasks::poll(&mut self, id: TaskId)` and `Tasks::cancel(&mut self, id: TaskId)`: replace `let Some(slot) = self.slot_mut(id) else { return Err(Disabled); };` with an explicit panic (`assert!(id.0 < self.tasks.len(), "task {id} was not spawned in this pool")`) so out-of-bounds unspawned IDs never hide as refused steps. Keep `TaskId` spawn-order-indexed (no per-pool generation tag) so `History::events` can pass `TaskId`s recorded in one replay into a fresh `Tasks::new()` on the next replay, as `examples/async_tasks.rs` requires; document this explicitly. Keep `Tasks::state(id)` / `output(id)` returning `Option`.
2. **Immediate orphaned-waker detection (`src/tasks.rs`)**:
   - In `Slot::Active { future, signal, waker }`, `Tasks` holds exactly two strong references to `signal` (`signal` + `waker`). Whenever `Role::Foreground` has `Slot::Active { signal, .. }` with `!signal.is_ready() && Arc::strong_count(signal) == 2`, zero external clones of that task's `Waker` exist, so it can never be woken again (even if other tasks are ready, external events exist, or `Cancel` is offered).
   - Add `pub fn orphaned(&self) -> Option<TaskId>` returning the first such foreground task in spawn order (1 atomic load per parked foreground task, zero allocations).
   - Update `Tasks::is_stuck(&self) -> bool` to return `self.orphaned().is_some() || (!self.is_settled() && self.ready().next().is_none())`.
   - Document `orphaned()` and why background tasks (`spawn_background`) are excluded (a background driver may intentionally park on `std::future::pending()`).
3. **Built-in `TaskStep` schedule helpers (`src/tasks.rs`, `examples/async_tasks.rs`)**:
   - Export `#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)] pub enum TaskStep { Poll(TaskId), Cancel(TaskId) }`.
   - Add concise helpers on `Tasks`:
     - `pub fn offer(&self, out: &mut Vec<TaskStep>)`: pushes `TaskStep::Poll(id)` for every `self.ready()`.
     - `pub fn offer_with_cancels(&self, history: &[TaskStep], max_cancels: usize, out: &mut Vec<TaskStep>)`: pushes `Poll(id)` for every `ready()`, plus `Cancel(id)` for every `active()` while fewer than `max_cancels` cancellations appear in `history`.
     - `pub fn apply(&mut self, step: TaskStep) -> Result<(), Disabled>` and `pub fn replay(&mut self, steps: &[TaskStep]) -> Result<(), Disabled>`.
     - `pub fn check_stuck(&self) -> Result<(), &'static str>` (`Err("LostWakeup")` when `is_stuck()`) and `pub fn check_settled(&self) -> Result<(), &'static str>` (`Err("Unsettled")` when `!is_settled()`).
   - Simplify `examples/async_tasks.rs` using `TaskStep` + helpers to verify the ergonomics end-to-end.
4. **Verify**:
   - Unit and `History` tests in `src/tasks/test.rs`:
     - Future returning `Poll::Pending` without cloning/waking `cx.waker()` is caught immediately by `orphaned()` and `is_stuck()` **even while a second task stays ready** (and while `Cancel` is offered).
     - Future cloning `cx.waker()` into a channel/slot that another task later drops without calling `.wake()` is caught immediately on the drop step by `orphaned()` and `is_stuck()`.
     - Background task returning `Poll::Pending` without cloning `waker` does NOT trigger `orphaned()` or `is_stuck()`.
     - `#[should_panic]` tests proving `poll()` and `cancel()` panic on unspawned `TaskId` from another larger `Tasks` pool.
     - Existing `examples/async_tasks.rs` passes both fixed (0 refused, witnesses hit) and negative control (`LostWakeup` in 5 steps).

Public API: minor breaking (`TaskId(usize)` inner field private, invalid ID panics in `poll`/`cancel`; adds `TaskId::index`, `Tasks::orphaned`, `TaskStep`, and schedule helpers). Wire: none.

## Related

- [Require History depth policy and pass &mut ReplayCx for mid-replay rules](/quest/m1/v0.7/history-depth-and-replay.md) - `examples/async_tasks.rs` uses both
