# [S] Support History::quiet terminal states in bounded history checks

## Goal

Add a default `History::quiet(&self, _observation: &Self::Observation) -> Result<(), &'static str>` method (defaulting to `Err("Deadlock")`, mirroring `Explore::quiet`) so bounded history models can accept legitimate terminal states shorter than `depth` or name custom quiet-state violations without working around unconditional `"Deadlock"` failures.

## Plan

Decided 2026-12-12 (maintainer, `/quest-plan`):
- ✅ Add `History::quiet(&self, obs)` mirroring `Explore::quiet` (rejected: keeping unconditional `"Deadlock"` on every non-extensible history shorter than `depth`).

Implementation:
- Add `fn quiet(&self, _observation: &Self::Observation) -> Result<(), &'static str> { Err("Deadlock") }` to `History` in [src/history.rs](/src/history.rs).
- In `search`, when `goal.is_none()` and a parent shorter than `depth` has no enabled extending event (`!enabled`), replay `path` once to obtain its `Observation` and check `model.quiet(&observation)`. Only terminal histories pay that single replay, so non-terminal histories keep zero extra replays and zero extra stored observations (preserving `bench/history-baseline` replay counts and memory).
- Preserve exact shortest-failure precedence matching `Explore`: a failure at length `k` beats any failure at `k + 1`, and at the same length a broken `invariant` precedes a broken `quiet` rule, then offer order. Note that checking `quiet` on a level-`k` parent still beats a child's `invariant` failure at level `k + 1`; if `quiet` returns `Ok(())`, the search continues without returning a deadlock.
- Update docs and prove exact semantics (passing quiet terminal histories, custom quiet error names, shortest-trace precedence between `invariant` and `quiet`, root-level quiet histories at `depth > 0`, and `depth == 0`) with differential tests against the independent DFS oracle in `src/history/test.rs`.
