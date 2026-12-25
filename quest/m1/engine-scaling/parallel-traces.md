# [M] Single-pass deterministic trace and witness capture for .cover(), .find(), and .parallel()

## Goal

Eliminate the single-threaded replay Amdahl cliff in `.parallel().cover()`, `.parallel().find()`, and failing/bounded `.parallel().check()`, and make 1-thread `.cover().check()` single-pass, while keeping bit-for-bit identical shortest traces and offer-order tie-breaking to single-threaded search.

## Plan

Settled design choices:

- **Trace & witness semantics**: ✅ Single-pass deterministic parent capture for `.cover()` and `.find()` (both 1-thread and `.parallel()`) using lexicographical `min (parent_rank, event_pos)` ordering per level, plus parallel Pass 2 reconstruction when a parentless `.parallel().check()` stops on a violation or bound (rejected: keeping `.cover()` two-pass parentless on Pass 1; relaxing `.parallel()` to "any shortest trace").

Measured baseline (`--release`, Neoverse-V3):
- `Abp<2,4>` on 16 threads: plain `.check()` takes `0.441 s`, while stopping near the end (`max_states(809_999)`) triggers serial replay and takes `2.005 s` (`4.54x` slower than the 16t pass, and slower than 1-thread plain `.check()`).
- `Grid 100^3` on 16 threads: `.cover("corner", ...)` takes `0.319 s` vs `0.157 s` plain (`2.04x`).
- Downstream consumer evidence: `moq-dev/moq`'s `rs/moq-net/src/model/resume/test/stale_model.rs:823` explicitly bypasses `klaw`'s `.cover()` via a `RefCell` side-effect inside `.canonical()` because *"klaw's `cover` replays most histories a second time for traces nothing here reads."*

### Implementation

1. **Deterministic parallel parent-rank theorem**:
   - In level-synchronous BFS, if level `d` is ordered by its exact 1-thread visiting rank `r in 0..|level_d|`, then the exact 1-thread parent of every newly discovered state `s` in level `d+1` is uniquely the incoming edge minimizing `(parent_rank, event_pos)`.
   - `src/parallel.rs` has no subphases within a level: the thread that reached a bin of successors looks them up itself, locking their part of the visited set once, and keeps the new states. A later bin can carry a smaller parent, so settle each new state's winner at the level's end, before its thread keeps it for the next level.
   - Where a bin is looked up, tag candidate entries with `(parent_rank: u32, event_pos: u32)` when recording parents:
     - When two incoming edges in level `d` target the same newly discovered state `s`, keep the one with smaller `(parent_rank, event_pos)` (already-visited states from levels `< d` are ignored as usual).
     - At level end, assign exact 1-thread indices to level `d+1` via a parallel counting/radix sort of admitted `(parent_rank, event_pos)` entries (putting level `d+1` in exact 1-thread order for level `d+2` and appending `Node { parent, event }` in index order).
   - For `bounds.states` crossings in parallel parent-recording mode, truncate level `d+1` at exact `max_states` in `(parent_rank, event_pos)` order so `Exceeded`, `Stats`, and `levels` match 1-thread identically.
2. **Single-pass `.cover()` and `.find()` with exact panic/verdict precedence**:
   - In `Checker::coverage` (`src/coverage.rs:180`), capture 8-byte `Node`s directly during Pass 1 (both 1-thread and `.parallel()`) and record the minimum-rank hitting state per goal on its first hit level, building all witness traces directly from `nodes` with **zero second search**.
   - In `find_parallel` (`src/lib.rs:1099`), capture `Node`s in Pass 1 and stop at the end of the first hitting level, picking the minimum-rank hit in that level and replaying directly from `nodes` (no serial replay pass).
   - **Exact 1-thread shortest-trace & panic precedence** (mirroring `explore()` at `src/lib.rs:1474-1476, 1527, 1541, 1597`):
     - Track **level-terminal outcomes** (trace length `d`: a `find` goal hit, a `quiet` violation, or a panic reachable under 1-thread execution) with an atomic `earliest_stop_rank = min(earliest_stop_rank, r)`. Workers skip states with `rank >= earliest_stop_rank` while **finishing every state with `rank < earliest_stop_rank`**, so an earlier-ranked `find` goal or `quiet` violation always beats a later-ranked panic (matching `Stop::panic` at `src/parallel.rs:28-30` and `threads_report_a_verdict_one_thread_reaches_before_a_panic` at `src/lib.rs:2664`).
     - Record **deferred step/child rule breaks** (`transition` or `invariant` breaks, trace length `d + 1`) separately as the minimum `(parent_rank, event_pos)` `deeper` candidate **without** tightening `earliest_stop_rank`: workers still finish the remaining states of level `d` for `quiet`, `goal`, and panics (stopping each state at `rank > deeper.parent_rank` after its first enabled step to test quietness, matching `src/lib.rs:1527` and `reports_a_quiet_state_before_a_longer_step_trace` at `src/lib.rs:2007-2018`). Only if no level-terminal `quiet` violation, `find` goal, or reachable panic fires in level `d` is `deeper` returned.
3. **Parallel Pass 2 for failing/bounded `.parallel().check()`**:
   - Keep passing `.parallel().check()` completely parentless (`0 B` `Node` RAM).
   - When `parallel::pass` stops at `stop.level` (rule violation, bound exceeded, or panic), run Pass 2 in **parallel** across all workers **through `stop.level + 1`** (matching `ReplayLimit::Verdict(stop.level + 1)` at `src/lib.rs:1125-1138`: once a bound is crossed at `stop.level`, expand all already-admitted states at `stop.level + 1` for `quiet` and `goal` without admitting new states, so a deadlock at `stop.level + 1` takes precedence over `Exceeded` with exact `generated`, `refused`, and `quiet` counts) using the same deterministic `(parent_rank, event_pos)` ordering and two-tracker (`earliest_stop_rank` + `deeper`) precedence instead of calling single-threaded `replay()` (`src/lib.rs:1128`).

### Verification

- Exhaustive differential oracle (`src/oracle.rs` + coverage/find/panic/bounds/canonical tests) asserting bit-for-bit identical traces, witnesses, `Stats`, `Exceeded.levels`, and panic event paths between 1-thread and multi-thread (`threads(1..=8)`, `spread = 1`, `Wide` and `Exact`).
- Controlled A/B benchmarks via `quest gate` comparing `.parallel().cover().check()`, `.parallel().find()`, failing `.parallel().check()`, and 1-thread `.cover().check()` before vs after.
- `just ci`.
- After `klaw` ships this, file a follow-up in `moq-dev/moq` to replace the `RefCell` workaround in `rs/moq-net/src/model/resume/test/stale_model.rs:823` with `.cover()`.

Public API: none (behavior matches existing documented contracts). Wire: none.
