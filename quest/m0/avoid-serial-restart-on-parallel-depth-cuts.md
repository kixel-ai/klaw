# [S] Avoid serial restart on parallel depth cuts

## Hosts

- linux - paired `bench/compare` Linux `VmHWM` measurements and `just tsan` require Linux
- x86_64 - `just tsan` requires Linux x86-64

## Goal

Eliminate serial reconstruction on non-panicking parallel depth cuts (and level-aligned state cuts) by continuing to observe other sources' already-admitted edges on `turn.last` while letting `Restart::Panic` arbitrate any panicking callback in serial order, recovering the 2.6–2.9× wall-time regression from PR #263 on parallel depth-cut `live()`/`properties()`/`cover_step` runs — verified with differential tests, Miri/TSan, and paired `bench/compare` measurements on cut, passing, and unbounded runs.

## Plan

- Decided 2027-01-01 (orchestrator, `/quest-plan`): ✅ **Delete `shared.missed`, remove `self.invalid.store(true, Ordering::Relaxed)` from `Shared::past`, and drop the `Stop::Past` `Restart::Boundary` branch instead of reconstructing serial BFS order from `StateGraph`** — on `turn.last.is_some()`, `visited` is 100% read-only (every state in `visited` was admitted in completed levels `0..=D` with passing invariants, no new state is admitted on level `D`, and `Shared::past` is the only caller that sets `shared.invalid` on `turn.last`), so other sources can safely keep observing already-admitted edges while `Worker::level` catches any panicking callback and replays serially via `Restart::Panic` (rejected: reconstructing level-`D` serial BFS order from `StateGraph`, which is absent for `cover_step`, differs from serial parent ties, varies in quotient representatives across levels, and adds high complexity; keeping PR #263's full serial restart, which causes a 2.6–2.9× wall-time regression; lock-free `&Visited` sharing, which requires `C::Key: Sync` and would break `0.10.x`).
- **Remove the depth-cut serial restart (`src/parallel.rs`):**
  - Remove `self.invalid.store(true, Ordering::Relaxed);` from `Shared::past` (`src/parallel.rs:739-752`).
  - Delete `Shared::missed` (`src/parallel.rs:309, 631`), simplify `observe` in `Worker::step` (`src/parallel.rs:1038-1046`) to check `!shared.invalid.load(Ordering::Relaxed)`, and delete the `Some(Stop::Past(_, Some(_))) if shared.missed.load(Ordering::Relaxed) => Err(Restart::Boundary)` branch (`src/parallel.rs:429-432`).
  - Keep `shared.invalid` intact for mid-level invariant violations (`Shared::keeps`, `src/parallel.rs:770-779`) and mid-level `max_states` cuts / unwinds (`Unchecked`, `src/parallel.rs:582-584, 605-607`, read in `Worker::keep` at `src/parallel.rs:1278`).
  - Keep per-source `past = true` (`src/parallel.rs:1037, 1082, 1106`) so a source state never evaluates edge callbacks on its own later events after stepping past the bound (preserving `no_edge_predicate_after_a_step_past_the_depth_limit`, `src/progress/test.rs:396-425`).
- **Soundness proof to preserve and record in PR `## Validation`:**
  - *No unadmitted state is ever observed:* on `turn.last.is_some()`, `visited.find` (`src/parallel.rs:1094-1108`) matches only states already admitted in levels `0..=D` whose invariants passed, preserving `Exceeded`'s contract (`src/error.rs:456-465`), `asks_nothing_of_a_state_left_out` (`src/liveness/test/threads.rs:1203-1340`), and `random_step_goals_see_only_admitted_states` (`src/coverage/test.rs:788-852`).
  - *Panics before the serial cut replay in exact serial order:* any panicking callback on level `D` (including `every_end_by_a_quotient_key_is_one_threads::shard_2` seeded mask `1597022495`, depth `5`, `src/liveness/test/threads.rs:365`) is caught by `Worker::level` (`src/parallel.rs:890-910`), halts the crew, returns `Restart::Panic`, and replays from the root in serial order (`src/parallel.rs:145-182, 242-265`; `src/liveness/threads.rs:39-50`).
  - *Speculative panics after the serial cut are discarded cleanly:* `Restart::Panic` replays serially and returns `Search::Exceeded` or `Search::Hit` without calling `restart.completed()` (`src/parallel.rs:261-263`).
  - *Violations and mid-level state cuts are unaffected:* `Stop::Hit` still overrides `Stop::Past` (`src/parallel.rs:754-768`), and mid-level `max_states` (`turn.last.is_none()`) still triggers `Restart::Boundary`.
- **Docs updates:**
  - Update descriptions of depth-cut serial restarts in `src/lib.rs:408-409` (`Stats::queue`), `src/lib.rs:1122-1125` (`Checker::threads`), `llms.txt:196`, and `src/progress.rs:27` (`SearchPhase::Explore`).
- **Benchmarks & conditional follow-on optimizations:**
  - Run paired alternating Linux `bench/compare` throughput + `VmHWM` measurements against `8001d1a` on `SendCreditStreams` (depth 13 cut, passing, and exact `max_depth(full)`) and `Alternating bit` (depth 34 cut, passing, and exact `max_depth(full)`), asserting exact depth, trace length, and distinct state counts.
  - Only add batched read-only lookup resolution on `turn.last` (without requiring `C::Key: Sync`, which would break `0.10.x`) or skip pushing to `local.batch` after a cut in `Recording::reserve` / `Recording::edge` (`src/liveness/threads.rs:245-270`) if per-edge locking (`src/parallel.rs:1098-1101`) or scratch batch memory still shows a measurable regression against `8001d1a`.
- **Tests & verification:**
  - Add targeted tests covering: panicking `fairness`/`same_strength`/`steps_settle`/`cover_step` placed both before and after a depth cut on another source; zero serial restart (`roots == 1` in `on_progress`) on non-panicking multi-source depth cuts (beside `src/progress/test.rs:396-458`); pending safety violations + `on_progress` cancellation on cut levels; and passing `max_depth` searches (`src/liveness/test/threads.rs:220-320, 1203-1375`; `src/coverage/test.rs:788-852`).
  - Confirm new tests fail without the fix and execute multi-worker paths (`spread(..., threads)` in unit tests, or level width ≥ `256` and > `4096` states in integration tests).
  - Run `just fix`, `nix develop --command quest gate just ci`, `just miri`, `just tsan`, and the paired `bench/compare` measurements above.

## Closes

- [#266](https://github.com/kixel-ai/klaw/issues/266)
