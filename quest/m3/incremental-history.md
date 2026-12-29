# [M] Replace History::replay with incremental init() + step()

## Goal

Replace `History::replay(&self, history, cx)` with an incremental session API (`init(&self) -> Self::State` and `step(&self, state: &mut Self::State, event: &Self::Event, cx: &mut ReplayCx)`) so `klaw::history` advances live state in `O(1)` along single-offer chains and last branches, checks `quiet()` without a second replay when no event is offered, eliminates `O(n²)` offer deduplication, and reuses `Crew` threads across levels.

## Plan

- ✅ **History API** (maintainer, 2026-12-28): Replace `History::replay` with `init() + step(&mut state, &event, cx)` as the single `History` trait (rejected: keep `replay` and add a second incremental trait; keep `replay` only).
- Design the new `History` trait in `src/history.rs`:
  - `type Event: Clone + Eq + fmt::Debug;`
  - `type State;` (replaces `Observation`; needs no `Clone`, `Eq`, or `Hash`).
  - `fn init(&self, cx: &mut ReplayCx) -> Self::State;` (checks initial rules / invariant on the empty history; never returns `Disabled`—making the "empty history disabled" panic unrepresentable).
  - `fn events(&self, history: &[Self::Event], state: &Self::State, out: &mut Vec<Self::Event>);`
  - `fn step(&self, state: &mut Self::State, event: &Self::Event, cx: &mut ReplayCx) -> Result<(), Disabled>;` (refuse before breaking a rule on `cx`; panic if refused after breaking a rule, preserving anti-slop contract).
  - `fn invariant(&self, _state: &Self::State) -> Result<(), &'static str> { Ok(()) }`
  - `fn quiet(&self, _state: &Self::State) -> Result<(), &'static str> { Err("Deadlock") }`
  - Provide a convenience helper `klaw::history::replay(model, events) -> Result<(H::State, ReplayCx), Disabled>` (or method on `History`) for hand-replaying counterexamples in regression tests.
- Optimize `src/history.rs` and `src/history/threads.rs` to exploit incremental stepping:
  - Keep a live `State` when a parent offers 0 events (check `quiet(&state)` directly with zero second replay!) and advance in-place on single-offer chains or the final branch child where BFS ordering allows (or via bounded-depth/batch-level execution that preserves exact shortest-depth counterexamples and determinism).
  - Preserve full `.audit()` determinism checking (re-running `init` + `step` + `events` + rules/goals and comparing).
  - Replace `distinct()`'s `O(n²)` linear scan (`src/history.rs`) with hash/set dedup when `offers.len()` exceeds a small threshold (or linear for tiny lists).
  - Reuse `crate::parallel::crew::Crew` in `src/history/threads.rs` instead of spawning a fresh `thread::scope` pool on every BFS level / `POLL` batch.
- Update all examples (`examples/history.rs`, `examples/async_tasks.rs`), `bench/compare/models/async_sem.rs`, `site/wasm`, `eval/cold-start` tasks `04` and `05`, `README.md`, `llms.txt`, `skills/klaw/SKILL.md`, and unit/integration tests (`src/history/test.rs`, `tests/integration/history.rs`, `tests/integration/tasks.rs`).
- Verify with `nix develop --command quest gate just ci`, `just eval-check`, `just site-check`, and measure replay-count reduction and wall-time speedup on `async_sem` and `05-async-tasks`.

## Related

- [/quest/m3/tasks-heterogeneous-and-stale-wakes.md](/quest/m3/tasks-heterogeneous-and-stale-wakes.md) - pairs cleanly with incremental `History` for async future checking
- [/quest/m3/unified-report.md](/quest/m3/unified-report.md) - unifies `history::Report` with `klaw::Report`
- [/quest/m3/release-0-9-0.md](/quest/m3/release-0-9-0.md) - ships this breaking change in `0.9.0`
