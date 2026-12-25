# [S] Harden Tasks with per-poll waker rotation and opt-in spurious polling

## Goal

Automatically catch stale-waker registration bugs (`!will_wake`) in `klaw::tasks::Tasks` without breaking existing APIs or expanding `History` state spaces, add an opt-in `Tasks::poll_spurious` helper to catch missing spurious-wakeup guards, and document remaining unchecked async failure modes in `skills/klaw/SKILL.md`.

Non-goals: replacing multi-threaded async runtime schedulers like `shuttle` or `loom`; adding spurious polls to `Tasks::offer` by default (which would expand every model's search tree).

## Plan

Settled design choices:

- **Stale-waker detection**: ✅ Always rotate to a fresh `Arc<Signal>`/`Waker` inside `Tasks::poll(id)` (rejected: opt-in `with_rotating_wakers()`). Rotating per poll is explicitly allowed by Rust's `Future::poll` contract (only the most recent `Context`'s `Waker` need be scheduled), adds zero API surface and zero extra `History` states, and causes any future that caches an earlier `Waker` without updating it to leave the new `Signal` at `strong_count == 2`, triggering `Tasks::orphaned()` and `Tasks::is_stuck()` immediately on that poll.
- **Spurious polls**: ✅ Add an opt-in `Tasks::poll_spurious(id)` helper rather than offering spurious polls automatically (rejected: skipping a spurious-poll helper altogether).

### Implementation

1. **Per-poll `Waker` rotation (`src/tasks.rs`)**:
   - In `Tasks::poll(id)`: after verifying `Slot::Active` and `signal.take()`, replace `signal` and `waker` with a freshly allocated `Arc::new(Signal(AtomicBool::new(false)))` and `Waker::from(Arc::clone(&new_signal))` before calling `future.as_mut().poll(&mut Context::from_waker(waker))`.
   - Document this behavior on `Tasks::poll` and `Tasks::orphaned`: a future returning `Poll::Pending` must register the `Waker` from the latest `Context` (or update via `will_wake`), matching Rust's `Future` contract.
   - Verify existing `Tasks` tests still pass (including `self_wake_keeps_task_ready`, `wake_after_done_or_cancel_is_ignored`, `orphaned_waker_is_caught_on_the_step_that_loses_it`, and `examples/async_tasks.rs`).
2. **Opt-in spurious poll helper (`src/tasks.rs`)**:
   - Add `pub fn poll_spurious(&mut self, id: TaskId) -> Result<Poll<&T>, Disabled>`:
     - Panics on an unspawned `id` (matching `poll`/`cancel`).
     - Returns `Err(Disabled)` only if `id` is `Done` or `Cancelled`.
     - For `Slot::Active` (whether `Ready` or `Parked`), clears readiness by rotating to a fresh `Signal`/`Waker` (ready = `false`) and polls the future once.
   - Keep `Tasks::offer` and `Tasks::offer_with_cancels` unchanged (spurious polling remains opt-in so existing `History` search trees stay tight).
3. **Docs & agent skill (`src/tasks.rs`, `skills/klaw/SKILL.md`)**:
   - Document `Tasks::poll_spurious` and update `skills/klaw/SKILL.md` to explain: (a) stale-waker bugs are now caught automatically by `Tasks::poll` + `orphaned()`/`check_stuck()`, (b) how to add bounded spurious polls via `poll_spurious` when testing manual `Future` state machines, and (c) what remains unchecked (cyclic wakers retained by a future itself, and foreground wakers stranded in a permanently parked background driver while external events or another ready background task keep `is_stuck()` false).

### Verification

- Add unit & `History` regression tests in `src/tasks/test.rs`:
  - A future that registers `cx.waker()` only on its first `Poll::Pending` (`if slot.is_none()`) and ignores later `Waker`s is caught on its second poll by `tasks.orphaned()` / `tasks.check_stuck()` (`Err("LostWakeup")`), while the fixed `!waker.will_wake(cx.waker())` version passes.
  - A future that panics or returns garbage on a spurious wakeup (assuming readiness without re-checking its flag) is caught via `poll_spurious(id)`, while a properly guarded future passes; also verify `poll_spurious` returns `Err(Disabled)` on `Done`/`Cancelled` and panics on unspawned `TaskId`.
- Run `just ci` (including `examples/async_tasks.rs`).

Public API: additive (`Tasks::poll_spurious`); `Tasks::poll` now rotates `Waker` per poll within Rust's `Future::poll` contract. Wire: none.
