# [S] Simplify Tasks::offer_with_cancels and offer_cancels_into signatures

## Goal

Clean up the `Tasks` offer helper signatures introduced in [PR #204](https://github.com/kixel-ai/klaw/pull/204) for `0.10.0`: count cancelled tasks directly from `Tasks` instead of taking `history` and an `extract` closure, and place `out` consistently last across every offer method.

## Plan

- Decided 2026-12-29 (maintainer, `/quest-plan`): ✅ **Simplify `offer_with_cancels` and `offer_cancels_into` to count cancelled tasks from `Tasks` directly and align the `out` parameter position consistently last in `m4` for `0.10.0`** — cancelled tasks in `Tasks` (`Slot::Cancelled`) never transition back to active or done, so `Tasks` already knows the exact cancellation count without scanning `history` or requiring a 5-argument `extract` closure (rejected: keep PR #204's `Tasks` signatures as-is; defer to a later minor release).
- Update `src/tasks.rs:354-386` so `out: &mut Vec<_>` is consistently the final argument (matching `Machine::events`, `History::events`, `Fair::fairness`, and `Tasks::offer`):
  - `pub fn offer(&self, out: &mut Vec<TaskStep>)`
  - `pub fn offer_into<E>(&self, map: impl Fn(TaskStep) -> E, out: &mut Vec<E>)`
  - `pub fn offer_with_cancels(&self, max_cancels: usize, out: &mut Vec<TaskStep>)`
  - `pub fn offer_cancels_into<E>(&self, max_cancels: usize, map: impl Fn(TaskStep) -> E, out: &mut Vec<E>)`
- Compute the cancellation count directly from `self.tasks.iter().filter(|task| matches!(task.slot, Slot::Cancelled)).count()` (and document that it counts cancelled tasks in the pool rather than scanning a history slice).
- Update callers and docs across `examples/async_tasks.rs`, `bench/compare/models/async_sem.rs`, `site/wasm/src/models/semaphore.rs`, `eval/cold-start/tasks/05-async-tasks/reference/model.rs`, `tests/integration/tasks.rs`, `llms.txt`, `skills/klaw/SKILL.md`, and `CHANGELOG.md`.
- Verify with `nix develop --command quest gate just ci`, `just eval-check`, and `just site-check`.

## Related

- [/quest/m4/release-0-10-0.md](/quest/m4/release-0-10-0.md) - gated on this quest before publishing `0.10.0`
- [/quest/m4/polish-builder-api-and-docs.md](/quest/m4/polish-builder-api-and-docs.md) - companion `0.10.0` API cleanup
