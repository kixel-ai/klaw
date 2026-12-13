# [S] Add refusal counts and per-depth frontier breakdown to Stats and Exceeded

## Goal

Expose lightweight search diagnostics in `Stats` (`refused: usize`, keeping `Stats: Copy`) and `Exceeded` (`levels: Vec<usize>`, rendered concisely in `Display`) so users and coding agents can immediately see where a search exploded or whether offered events are mostly refused.

Non-goals: per-event-variant string histograms or adding `serde`/JSON serialization.

## Plan

Decided 2026-12-12 (maintainer, `/quest-plan`):
- ✅ Add `Stats::refused` and `Exceeded::levels` diagnostics (rejected: leaving `Stats`/`Exceeded` unchanged).

Implementation:
- Add `pub refused: usize` to `Stats` (`#[non_exhaustive]`, still `Copy`) counting every offered step/replay attempt that returned `Err(Disabled)` across both `Checker` (serial, parallel, canonical, exact, `live`) and `Histories`.
- Add `pub levels: Vec<usize>` to `Exceeded` (`#[non_exhaustive]`) recording the number of distinct states admitted at each depth `0..=stats.depth`, and include a concise per-depth summary (plus `refused` when relevant) in `Exceeded`'s `Debug`/`Display` output alongside the trace into the excess.
- Keep zero per-state allocation overhead in the BFS hot loop (accumulate counts per level/worker and combine deterministically for parallel runs).
- Prove exact `refused` and `levels` counts against the independent oracle in `src/oracle.rs` and `src/history/test.rs` across serial, parallel, canonical, exact, bounded, and history searches.
