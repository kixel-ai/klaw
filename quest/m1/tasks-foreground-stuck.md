# [XS] Support foreground vs background stuckness in klaw::tasks

## Goal

Let async models using `klaw::tasks::Tasks` detect lost wakeups among foreground request tasks even when persistent background driver tasks (such as a connection loop) stay parked waiting on I/O.

## Plan

Dogfooding `klaw::tasks` on `hyperium/h2` showed that real protocol models spawn background connection-driver tasks alongside foreground request tasks. Those drivers remain parked waiting on I/O, so `Tasks::is_stuck()` returns `true` whenever no task is ready — including after every foreground request has finished — and cannot be asserted directly in `invariant`.

Implement the API chosen in `## Waiting` in `src/tasks.rs`, ensuring a foreground task is considered stuck only when no task in the entire pool (foreground or background) is `Ready`, since a ready driver task may still wake the parked foreground task. Add unit tests covering ready driver + parked foreground (not stuck), parked driver + parked foreground (stuck), and parked driver + settled foreground (not stuck), and update `skills/klaw/SKILL.md`.

## Waiting

- Maintainer: Choose the public API for distinguishing background driver tasks from foreground tasks in `klaw::tasks::Tasks`:
  - Add `Tasks::spawn_background(fut)` (Recommended) - marks driver tasks at spawn time so `is_stuck()` and `is_settled()` automatically ignore parked background tasks while `ready()`/`poll()` still drive them
  - Add `Tasks::is_stuck_among(ids: impl IntoIterator<Item = TaskId>) -> bool` - keeps `Tasks` stateless about task roles with one additive query method, requiring callers to track foreground IDs
