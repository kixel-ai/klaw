# [S] Measure and eliminate wasteful Settles stem BFS and parallel Wide recall retention

## Goal

Measure and eliminate unnecessary full-graph `Stems::search` work in `src/liveness/lasso.rs` and `N`-entry `visited` table retention / `O(N log |lasso|)` scans in parallel `Wide` liveness recall (`src/liveness/threads.rs`, `src/liveness/recall.rs`), keeping only changes backed by measured throughput or peak RSS improvements.

## Plan

- Decided 2026-12-31 (orchestrator, `/quest-plan`): ✅ **Gate this quest on `/quest/m0/fix-liveness-threads-poison-and-determinism.md` and require baseline measurements first, dropping any sub-change that shows no measurable gain** — avoids merge conflicts in `lasso.rs`/`threads.rs` and grounds every optimization in paired `bench/compare` throughput and peak RSS measurements per `AGENTS.md` (rejected: run in parallel with the `m0` liveness fix; apply speculative refactors without measurement).
- **Measure baseline first:** Record paired `bench/compare` throughput and peak RSS on `klaw-exact-live`, `klaw-fp-live`, and a failing `Settles`/`StepsSettle` liveness workload (both serial and multi-threaded).
- **Eliminate wasteful `Stems::search` (`src/liveness/lasso.rs:285-326`):**
  - For `Form::Settles` and `Form::StepsSettle` (`self.form.everywhere()`), `starts()` is `[0]` and `stays` is unconditionally `true`, so `graph.states().find(breaking)` finds a minimum-depth breaking entry with zero allocations and `start = entry, stem = Vec::new()` (matching `Stem::Direct`) replays directly via parent links instead of running a full-graph BFS (`8 * N` bytes + `VecDeque`) and re-searching every intermediate stem hop.
  - For `Eventually` and `LeadsTo`, add early-exit termination to `Stems::search` once `dist > best_dist` (stopping at the nearest breaking component).
- **Eliminate parallel `Wide` recall retention (`src/liveness/threads.rs:58-68`, `src/liveness/recall.rs:226-267`):**
  - Parallel numbering varies across runs, so dropping the `N`-entry `visited` table *before* graph analysis cannot reuse serial `Wide`'s visiting-order digest replay (`src/liveness/recall.rs:91-147`). Instead, measure whether dropping `visited` before graph analysis and rebuilding the needed lasso states' fingerprints by replaying their parent links in `nodes` (which is order-independent and also eliminates `recall_shared`'s `O(N log |lasso|)` scan) materially reduces peak RSS; drop this sub-change if measurements show no meaningful gain.
- **Opportunistic cleanups (keep only if clean and non-regressing):**
  - Skip hashing/probing `self.index` on a miss in `Classes::known` (`src/liveness.rs:1330-1339`) when `self.few.len() < FEW`, and pass `(!goals.is_empty()).then_some(...)` in `threads.rs:45-49` serial fallback.
- **Verification:** Run paired `bench/compare` throughput + peak RSS before and after (dropping any piece that shows no gain), verify all liveness/TLC/differential tests and `tests/memory_budget.rs`, and run `nix develop --command quest gate just ci`, `just tlc-oracle`, `just miri`, and `just tsan`.

## Hosts

- linux - `just tsan` and Linux `VmHWM` peak RSS checks require Linux
- x86_64 - `just tsan` requires x86_64

## Required

- [/quest/m0/fix-liveness-threads-poison-and-determinism.md](/quest/m0/fix-liveness-threads-poison-and-determinism.md) - settles mutex-poison and class-ordering edits in `lasso.rs` and `threads.rs` first
