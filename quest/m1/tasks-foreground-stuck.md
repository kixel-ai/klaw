# [XS] Support foreground vs background stuckness in klaw::tasks

## Goal

Let async models using `klaw::tasks::Tasks` detect lost wakeups among foreground request tasks even when persistent background driver tasks (such as a connection loop) stay parked waiting on I/O.

## Plan

Dogfooding `klaw::tasks` on `hyperium/h2` showed that real protocol models spawn background connection-driver tasks alongside foreground request tasks. Those drivers remain parked waiting on I/O, so `Tasks::is_stuck()` returns `true` whenever no task is ready — including after every foreground request has finished — and cannot be asserted directly in `invariant`.

Add `Tasks::spawn_background(fut)` in `src/tasks.rs` so driver tasks are marked at spawn time: `ready()` and `poll()` still drive them when woken (and `cancel()` can still cancel them), while `is_settled()` checks whether all foreground tasks are `Done` or `Cancelled`, `all_done()` checks whether all foreground tasks are `Done` (so models with parked background drivers can assert `tasks.all_done()` cleanly), and `is_stuck()` returns `true` iff at least one foreground task is active and NO task in the entire pool (foreground or background) is `Ready`. Add unit tests covering ready driver + parked foreground (not stuck), parked driver + parked foreground (stuck), parked driver + settled/done foreground (not stuck, settled), and update `skills/klaw/SKILL.md`.

Decided 2026-12-16 (maintainer, `/quest-run`): ✅ add `Tasks::spawn_background(fut)` (rejected: `Tasks::is_stuck_among(ids)`).
