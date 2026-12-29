# [M] Unify klaw::Report and history::Report into one generic Report

## Goal

Unify `klaw::Report<'a, M>` (currently `!Send`, `!Clone`, lifetime-bearing, and backed by a lazy second search) and `klaw::history::Report<E>` into a single `Clone + Send + Eq + 'static` `klaw::Report<P>` matching `Error<P>`, `Violation<P>`, and `Exceeded<P>`.

## Plan

- ✅ **Report unification** (maintainer, 2026-12-28): Unify into one `Clone + Send + Eq + 'static` `Report<P>` (where `P` is `Trace<M>` for `Checker` and `Vec<E>` for `Histories`), keeping 8 B/state parent `Node` links during `Checker::check` *only* when `.cover*()` goals are registered and 0 B overhead when no goals are registered (rejected: keep lazy `Report<'a, M>` and separate `history::Report<E>`).
- Replace `coverage::Report<'a, M>` and `history::Report<E>` with one `pub struct Report<P>` in `src/coverage.rs` (re-exported at crate root; remove `klaw::history::Report`):
  - `pub stats: Stats`
  - `witness(&self, name: &str) -> Option<&P>`
  - `witnesses(&self) -> &[Witness<P>]`
  - Derives `Clone, Debug, PartialEq, Eq` (where `P` supports them); no lifetime parameter `'a`, no `LazyCell`, no hidden re-search on read.
- In `Checker::check` (1-thread and parallel):
  - When `self.goals.is_empty()`, keep zero parent links (exact same memory footprint as `0.8.0`).
  - When `.cover*()` goals are registered, record compact `Node { parent: u32, event: u32 }` parent links during the search and materialize each goal's shortest `Trace<M>` before returning `Ok(Report<Trace<M>>)`, removing the second-pass witness re-search machinery (`Checker::witnesses`).
  - In `Checker::live` and `Checker::properties`, materialize witnesses from the already-recorded `nodes` before returning.
- Update examples, tests, `site/wasm`, `eval/cold-start`, `README.md`, `llms.txt`, and `skills/klaw/SKILL.md` (removing the "Two `Report`s" pitfall).
- Verify with `nix develop --command quest gate just ci`, `just eval-check`, `just site-check`, and confirm zero memory regression on goal-less `bench/compare` workloads.

## Required

- [/quest/m2/unified-parallel-bfs.md](/quest/m2/unified-parallel-bfs.md) - provides the unified parallel BFS engine where optional parent links live

## Related

- [/quest/m3/incremental-history.md](/quest/m3/incremental-history.md) - returns `Report<Vec<H::Event>>` from `Histories::check`
- [/quest/m3/release-0-9-0.md](/quest/m3/release-0-9-0.md) - ships this breaking change in `0.9.0`
