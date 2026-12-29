# [M] Heterogeneous Tasks with typed handles, stale-waker detection, and composable offers

## Goal

Upgrade `klaw::Tasks` (`src/tasks.rs`) so one pool holds futures with different return types via typed `TaskHandle<T>`, exposes an opt-in diagnostic when a superseded waker is woken, and offers ergonomic event-mapping helpers for mixed `Event` enums.

## Plan

- ✅ **Heterogeneous `Tasks` API** (maintainer, 2026-12-28): Remove `T` from `Tasks<'a>` and type-erase outputs inside `Slot::Done(Box<dyn Any + 'a>)` behind typed `TaskHandle<T>` (rejected: keep `Tasks<'a, T = ()>` and rely on output enums; add a separate heterogeneous pool/wrapper without removing `T`).
- Remove the `<T = ()>` type parameter from `Tasks<'a>`:
  - `spawn<F: Future + 'a>(&mut self, future: F) -> TaskHandle<F::Output>` and `spawn_background<F: Future + 'a>(&mut self, future: F) -> TaskHandle<F::Output>`.
  - `TaskHandle<T>` is `Clone + Copy + Debug + PartialEq + Eq + Hash` (using `PhantomData<fn() -> T>`), exposes `.id() -> TaskId` and `.index() -> usize`, and lets callers read typed outputs with `tasks.output(handle) -> Option<&T>` and `tasks.poll_handle(handle) -> Result<Poll<&T>, Disabled>` (while `poll(TaskId) -> Result<Poll<()>, Disabled>`, `cancel(TaskId)`, `apply(TaskStep)`, and `state(TaskId)` remain uniform over `TaskId`).
- Add **opt-in superseded-waker wake diagnostics** in `Signal` (without altering `check_stuck()` or `is_stuck()`):
  - Track a `superseded: AtomicBool` flag on each `Signal` so when a future is re-polled with a fresh `Waker`, its prior `Signal` is marked superseded.
  - If any code calls `wake()` or `wake_by_ref()` on a superseded waker, record the task ID as having received a superseded wake and expose `tasks.stale_waker() -> Option<TaskId>` and `tasks.is_stale_waker(id) -> bool`.
  - Do **not** fail `check_stuck()` on a superseded wake: the `Future` contract allows primitives (such as a `Vec<Waker>` notify list) to wake older wakers alongside the latest waker, while failing to register the latest waker is already caught by `orphaned()` / `check_stuck()`. Models that specifically want to forbid waking superseded wakers can opt in via `tasks.stale_waker()`.
- Add composable offering helpers for mixed `History::Event` enums (the common real-world case):
  - `tasks.offer_into(out, Event::Task)` (pushes `map(TaskStep::Poll(id))` for ready tasks).
  - `tasks.offer_cancels_into(history, max_cancels, |e| match e { Event::Task(s) => Some(*s), _ => None }, Event::Task, out)` (or a cleaner predicate/extractor signature) so models with external events (`Connect`, `Packet`, `Timeout`, `Spurious`) never fall off the helper cliff.
- Keep `Tasks` std-only with zero new dependencies.
- Update `examples/async_tasks.rs`, `bench/compare/models/async_sem.rs`, `site/wasm`, `eval/cold-start/tasks/05-async-tasks`, `llms.txt`, `skills/klaw/SKILL.md`, and `tests/integration/tasks.rs` (including tests verifying: (a) a legal `Vec<Waker>` primitive that wakes both old and latest wakers passes `check_stuck()` while flagging `stale_waker()`, and (b) an opt-in model checking `stale_waker()` catches a superseded wake while another task is still ready).
- Verify with `nix develop --command quest gate just ci`, `just eval-check`, and `just site-check`.

## Related

- [/quest/m3/incremental-history.md](/quest/m3/incremental-history.md) - incremental `History` stepping that drives `Tasks`
- [/quest/m3/release-0-9-0.md](/quest/m3/release-0-9-0.md) - ships this breaking change in `0.9.0`
