# [S] Recover post-#67 dev-build check and live search latency

## Goal

Profile and recover the avoidable non-hashing dev-build search latency regressions introduced between [PR #67](https://github.com/kixel-ai/klaw/pull/67) and [PR #104](https://github.com/kixel-ai/klaw/pull/104) when downstream crates check models under `[profile.dev.package.klaw] opt-level = 3` (such as `moq-dev/moq`), while preserving exact checker semantics, release-build throughput, and `klaw`'s public API.

Non-goals: reverting the `#68` quotient-filter memory reduction or the `#104` overlapping-fairness `Fair::fairness` API; changing hash algorithms (already addressed by [PR #121](https://github.com/kixel-ai/klaw/pull/121)); trading away release-build speed to win dev-build microbenchmarks.

## Plan

Settled design choices:

- **Profile-guided hillclimb on `bench/visited/dev.py` keeping only wins past noise**: ✅ Profile the compiled `[profile.dev.package.klaw] opt-level = 3` binary across the three post-`#67` regression intervals (`#78` +10 ms on `check` and `live`, `#68` +7 ms on `check`, `#104` +22 ms on `live` on 64,000 states), separate `opt-level = 0` monomorphized/inlined overhead from intentional `#68`/`#104` tradeoffs, keep only changes whose 5-trial alternating `bench/visited/dev.py` medians improve past noise with zero release regression, and record the measured explanation for any remaining inherent cost (rejected: unprofiled source-guess tweaks; reverting `#68` quotient filters or `#104` overlapping fairness).
- **Keep non-generic hot-path work compiled inside `libklaw`**: ✅ Follow `matching::wide` (`src/matching.rs:256`) and `hash::buffer!` by preventing non-generic recording/storage helpers from inlining into generic `opt-level = 0` callers in dev builds (using `#[cfg_attr(not(debug_assertions), inline)]` or `#[inline(never)]` boundaries where measured to help dev without regressing release) and short-circuiting empty coverage observation before constructing `Offer::step` (rejected: unconditional `#[inline(never)]` that hurts release builds).

### Implementation

1. **Profile the post-`#67` dev-build hotspots (`bench/visited/dev.py`)**:
   - Capture the baseline with `quest gate python3 bench/visited/dev.py --base origin/main --trials 5` (`check`, `threads`, and `live`), and profile the compiled dev binary to identify the exact symbols spending the extra ~20 ms in `check` and ~32 ms in `live`.
2. **Short-circuit empty coverage observation (`src/coverage.rs`, `src/lib.rs`)**:
   - `Checker::check` (`src/coverage.rs:394-398`) currently passes `|offer, depth| self.goals.observe(&depths, offer, depth)` into `Run::search` even when `self.goals.is_empty()`, so `Run::search` (`src/lib.rs:1899,1924,1963,1972`) constructs `Offer::step` and iterates empty slices at `opt-level = 0` on every step. Skip step and state coverage offers when no corresponding goals are registered (and check whether the same empty-goal path helps `Checker::live` and parallel `check`).
3. **Keep non-generic liveness recording compiled in `libklaw` (`src/liveness.rs`, `src/liveness/graph.rs`, `src/liveness/store.rs`)**:
   - `StateGraph::edge` (`src/liveness/graph.rs:132`), `Sets::label` (`src/liveness/graph.rs:45`), and the `Paged`/`Packed`/`Offsets` `push` methods (`src/liveness/store.rs:58,143,307`) are marked `#[inline]`, pulling non-generic bit-packing and chunk writes into generic `Recorder::step<M, F, Q, K>` at `opt-level = 0`. Gate those `#[inline]` hints to release (`#[cfg_attr(not(debug_assertions), inline)]`) or place a non-generic `#[inline(never)]` boundary on `StateGraph::edge`/`state`, and simplify `Recorder::step` (`src/liveness.rs:1164-1180`) to avoid unnecessary `mem::take`/iterator-adapter work and skip the `self.properties.iter().zip(&mut self.graph.steps)` loop when no property has a step predicate.
4. **Verify `#68` matching overhead (`src/matching.rs`, `src/matching/quotient.rs`)**:
   - `Fingerprints::insert` already runs behind `#[inline(never)] wide::note` inside `libklaw`. Check in the profile whether any `#68` delta in `check` comes from `opt-level = 0` caller glue (fix if so) or inherent quotient-filter probing traded for lower memory (document and leave intact if inherent).

### Verification

- Run `quest gate python3 bench/visited/dev.py --base origin/main --trials 5` and report before/after medians and ranges for `check`, `threads`, `live`, build time, and binary size; keep only commits whose wins exceed noise.
- Run release A/B checks (`quest gate python3 bench/state-matching/run.py --case grid` and `--case abp`) confirming zero release-build regression.
- Run `just ci` (`cargo nextest`, doctests, clippy, `bench-check`, `quest-check`).

Public API: none. Wire: none.

## Closes

- [#127](https://github.com/kixel-ai/klaw/issues/127)

## Related

- [Compile the state hasher inside klaw](https://github.com/kixel-ai/klaw/pull/121) - recovers dev-build AES hashing latency on the same `bench/visited/dev.py` harness
