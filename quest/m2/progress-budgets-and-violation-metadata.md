# [M] Engine progress telemetry, cooperative budgets, and violation metadata

## Goal

Add zero-dependency synchronous progress/cancellation hooks (`on_progress` with `ControlFlow<()>` and `Bound::Stopped`), a history-count cap (`Histories::max_histories`), and structured `Violation` metadata (`ViolationKind` and `Option<Stats>`) to `klaw`, enabling live exploration telemetry, deterministic cooperative stopping, and rich trace diagnostics without regressing native search throughput.

Non-goals: making `klaw`'s BFS engine `async` (sync search inside a Web Worker keeps throughput high and the core crate simple); reading wall-clock timers or environment variables inside `klaw` (callers enforce time budgets via `on_progress`); adding JSON serialization or CLI commands (owned by [Canonical klaw.trace.v1 JSON exporter and shared trace viewer](/quest/m2/canonical-trace-json-and-viewer.md) and [Ship klaw trace CLI for terminal diffs and offline HTML reports](/quest/m2/klaw-trace-cli.md)).

## Plan

Settled design choices:

- **Sync `on_progress` returning `ControlFlow<()>` instead of async chunking**: ✅ Expose `Checker::on_progress` (on single-threaded `Full`) and `Histories::on_progress` taking `impl FnMut(&Progress) -> ControlFlow<()> + 'a`, polled at every BFS level boundary and every `4096` expanded states (or `256` evaluated histories) via bitmask check so unset hooks cost nothing and callers can stream telemetry or stop on wall-clock/step budgets cleanly (rejected: rewriting `Run::explore` as an `async` state machine, which penalizes hot-loop throughput and complicates soundness).
- **Pending violation finishes its level before stopping**: ✅ If `on_progress` returns `ControlFlow::Break(())` while `Run::explore` already holds a broken rule in `deeper` (or `history::search` holds one in `pending`), defer the stop until the end of the current level where the existing code finishes quiet checks and returns the shortest `Error::Violation`, preserving pass-1/pass-2 `Search::same` parity and `Violation > Exceeded` precedence without needing a special replay limit; and update `Exceeded`'s rustdoc to document that `Bound::Stopped` halts at the poll point before queued states' quiet rules or outgoing steps are checked (rejected: returning mid-level on `Break(())`, which breaks pass-2 `Search::same` parity and can skip a shorter quiet violation in the current level).
- **Deterministic two-pass replay after cooperative stop**: ✅ When `on_progress` returns `ControlFlow::Break(())` during `Checker::check`'s parentless first pass (with no pending violation), record the exact admitted frontier index (`ReplayLimit::Stopped(index)`) and run pass 2 deterministically without invoking `on_progress` again, so a non-deterministic wall-clock callback in pass 1 never breaks the pass-1/pass-2 parity assertion (rejected: re-invoking `on_progress` during pass 2, which would diverge on wall-clock budgets).
- **Non-breaking `Violation` metadata via `#[non_exhaustive]`**: ✅ Extend `Violation<P>` with `pub kind: ViolationKind` (`Invariant`, `StepRule`, `Transition`, `Quiet`, `Liveness`, `Recoverability`, `Deadline`, `Past`) and `pub stats: Option<Stats>` (`Some(stats)` for `Checker`/`Histories`, `None` for `Walk`), rather than discarding `Search::Hit`'s `stats` at `Run::verdict` (rejected: fabricating synthetic `Stats` for `Walk`, or adding a parallel violation wrapper type).
- **Explicit `Histories::max_histories(n)` bound**: ✅ Add `Bound::Histories(usize)` and `Histories::max_histories(n)` alongside `max_depth`/`up_to` so branching `klaw::Tasks` / `History` searches can be deterministically capped without OOM or runaway replay storms (rejected: relying on depth alone, which still allows exponential branching within shallow depths).

### Implementation

1. **Progress telemetry & cooperative stopping (`src/lib.rs`, `src/liveness.rs`, `src/history.rs`)**:
   - Export `#[non_exhaustive] pub struct Progress<'a> { pub stats: Stats, pub levels: &'a [usize], pub phase: SearchPhase }` and `#[non_exhaustive] #[derive(Clone, Copy, Debug, PartialEq, Eq)] pub enum SearchPhase { Explore, Replay, Analyze }`.
   - Add `Bound::Stopped` to `#[non_exhaustive] pub enum Bound` (`src/lib.rs`) and update `Exceeded`'s rustdoc to state explicitly that `Bound::Stopped` halts at the poll point (so queued states have not had their quiet rule or outgoing steps checked, unlike `Bound::States` and `Bound::Depth`).
   - Add `pub fn on_progress(mut self, f: impl FnMut(&Progress<'_>) -> ControlFlow<()> + 'a) -> Self` on `Checker<'a, M, Full, C>` and `Histories<'a, H, D>` (asserting in `Checker::threads` / `Histories::threads` that no single-threaded `on_progress` hook is registered, matching `.cover*()` ordering rules).
   - Poll `on_progress` in `Run::explore` at every level transition (`expanded == level_end`) and every `4096` expanded states (`expanded & 4095 == 0`), once with `SearchPhase::Replay` before pass-2 trace reconstruction, and once with `SearchPhase::Analyze` before `liveness::broken` graph analysis.
   - When `ControlFlow::Break(())` fires in `Run::explore`: if `deeper` already holds a violation, let the current level finish so quiet checks run and the existing level-end code returns `Search::Hit` (preserving shortest traces and pass-2 `Search::same` parity); otherwise return `Search::Exceeded(Bound::Stopped, stats, levels, current_end)` and replay pass 2 deterministically with `ReplayLimit::Stopped(end.index)` (skipping `on_progress` in pass 2). In `Checker::live`, `Checker::properties`, and `Checker::find*`, return `Exceeded` directly from pass 1 since parent links are already recorded.
   - Poll `on_progress` in `history::search` at each depth level and every `256` evaluated histories; if `Break(())` fires while `pending` holds a broken rule, let the current level finish its shorter quiet checks and return `Outcome::Hit`, otherwise return `Outcome::Exceeded` with `Bound::Stopped`.
2. **`Histories::max_histories` bound (`src/history.rs`)**:
   - Add `Bound::Histories(usize)` and `pub fn max_histories(self, n: usize) -> Self` on `Histories<'a, H, D>` (compatible with both `max_depth` and `up_to`), stopping cleanly with `Error::Exceeded` once an accepted history would exceed `n` distinct histories (with `stats`, `levels`, and the shortest path past the bound).
3. **`Violation` kind and retained `Stats` (`src/lib.rs`, `src/liveness.rs`, `src/history.rs`, `src/walk.rs`)**:
   - Export `#[non_exhaustive] #[derive(Clone, Copy, Debug, PartialEq, Eq)] pub enum ViolationKind { Invariant, StepRule, Transition, Quiet, Liveness, Recoverability, Deadline, Past }`.
   - Add `pub kind: ViolationKind` and `pub stats: Option<Stats>` to `Violation<P>`, threading exact `ViolationKind` from `Mode::Hit` / `Taken::check` (distinguishing `Step::rule`/`Step::require` vs `Machine::transition`), `Machine::invariant`, `Machine::quiet`, `liveness::Query` (`Lasso` → `Liveness`, `Wedged` → `Recoverability`, `Missed` → `Deadline`, `Past` → `Past`), `History` (`ReplayCx::require` → `StepRule`, `invariant` → `Invariant`, `quiet` → `Quiet`), and `Walk` (`stats: None`).
   - Retain `Search::Hit`'s `stats` in `Run::verdict` (`src/lib.rs`) and pass complete search `stats` into `liveness::broken` (`src/liveness.rs`) and `history::search` (`src/history.rs`).
   - Update `tests/site_graph.rs` where it previously worked around missing violation counts via `max_states`.

### Verification

- Differential tests verifying `check`, `find*`, `live`, `properties`, and `history().check()` produce identical verdicts, `Stats`, traces, and witnesses with a `Continue`-returning `on_progress` vs without it.
- Tests exercising `ControlFlow::Break(())` at multiple expansion indices (including mid-level break after a pending `deeper`/`pending` violation, confirming `Error::Violation` wins over `Bound::Stopped`, plus one-shot break triggers confirming deterministic pass-2 replay and valid `Exceeded { bound: Bound::Stopped, .. }` traces).
- Tests verifying every `ViolationKind` variant and `Violation::stats` across `Checker`, `live`, `properties`, `Histories`, and `Walk`, plus `Histories::max_histories` under both `max_depth` and `up_to`.
- Run `bench/state-matching/run.py` before/after to confirm no throughput regression when `on_progress` is unset.
- Run `just ci` (`lint`, `deny`, `clippy`, `test`, `doc`, `doctest`, `bench-check`, `site`, `quest-check`).

Public API: additive (adds `Progress`, `SearchPhase`, `ViolationKind`, `Bound::Stopped`, `Bound::Histories`, `Violation::{kind, stats}`, `Checker::on_progress`, `Histories::{on_progress, max_histories}`; all extended types are `#[non_exhaustive]`). Wire: none.

## Related

- [Gate wasm32-unknown-unknown target in CI and docs.rs](/quest/m2/wasm32-target-support.md) - runs in parallel; combines with this quest to unblock live WASM execution
- [Canonical klaw.trace.v1 JSON exporter and shared trace viewer](/quest/m2/canonical-trace-json-and-viewer.md) - exports `ViolationKind`, violation `Stats`, and `Bound::Stopped` into `klaw.trace.v1`
- [Build live WASM playground and trace explorer on klaw.kixel.me](/quest/m2/wasm-interactive-demos.md) - streams live `states/sec` and enforces browser tab budgets via `on_progress`
