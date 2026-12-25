# [S] Stop parallel cover_step from evaluating out-of-bound or unverified states

## Goal

Make `.parallel().cover_step()` (and `.threads(n).cover_step()`) match single-threaded `.cover_step()` exactly: never evaluate `after.invariant()` or the step goal predicate on steps into un-admitted states past `max_states`/`max_depth`, and never re-run `after.invariant()` redundantly on every step or during witness replay.

Non-goals: changing single-threaded `.cover_step()` semantics or reworking `parallel::record`'s deterministic ordering (already landed in PR #94).

## Plan

### Context

Today `Checker<Parallel>::cover_step` (`src/coverage.rs:362-367`) wraps every step goal in `after.invariant().is_ok() && pred(before, event, after)` because `src/parallel.rs:484-489` and `src/parallel/record.rs:814-818` ask `shared.goal` for `Offer::step` **before** checking `turn.last`/`plan.last` (`max_depth`), `visited`, or `admit` (`max_states`). On one thread (`src/lib.rs:1854-1910`), `cover_step` is only asked for stutters, steps into already-visited states, or newly admitted states after `next.invariant()` passes. As a result, `.parallel().cover_step()`:

1. Evaluates `after.invariant()` and `pred` on un-admitted states past `max_depth`/`max_states` (triggering worker-thread panics on out-of-bound states where one thread cleanly returns `Exceeded`).
2. Re-runs `after.invariant()` on every transition (including revisits and stutters) until the goal holds, and again during witness replay.

### Implementation

1. **Remove the `after.invariant()` wrapper in `Checker<Parallel>::cover_step` (`src/coverage.rs`)**:
   - Store `Box::new(step(pred))` directly on `self.shared`, matching single-threaded `Checker<Full>::cover_step`.
2. **Guarantee no unverified or out-of-bound state ever reaches `pred` in `src/parallel.rs` and `src/parallel/record.rs`**:
   - Note that today both `src/parallel.rs` (`Bin::look_up`) and `src/parallel/record.rs` (Expand phase) insert a newly discovered level-`d` target `X` into `visited` **before** checking `max_states` and `X.invariant()`. Consequently, a second level-`d` transition into `X` (on another thread in `parallel.rs`, or even on one thread in `record.rs` before the `Place` turn) sees `X` as "already visited" before `X` has been verified, so treating every visited hit as safe would still leak invariant-breaking or out-of-bound states to `pred`.
   - **`src/parallel.rs` (Pass 1)**:
     - Keep plain `.parallel().check()` and state-only `.cover()` on the existing zero-overhead fast path. Decide once at the **start of each level** whether to run the step-goal path (whenever any step goal is unreached at level entry, matching `Seen`'s whole-level observation `reached == depth` at `src/coverage.rs:548` so the gate never flips mid-level and never drops a same-level goal panic or exposes unverified states).
     - On a level running the step-goal path, uphold the invariant that **no unverified or out-of-bound state enters `visited`**:
       - Stutters (`taken.next.is_none()`): observe `Offer::step(state, &event, state)` immediately (already visited and invariant-checked).
       - For non-stuttering steps (both single-part `turn.visited` and binned `Bin`): carry `(before, event)` metadata (`BIN = 64`), and inside `look_up` check `visited.contains(&key, probe)` first. On a miss: if `last` (`max_depth`), return `Err(Stopped)` without inserting or observing; otherwise check `admit(1)` (`max_states`) and `next.invariant()` **before** calling `visited.insert(&key, probe)`.
       - Because every entry in `visited` (prior-level or same-level) has now already passed `max_depth`, `max_states`, and `invariant()`, `keep()` safely observes `Offer::step(before, event, after)` after releasing the shard lock with zero redundant `invariant()` calls on revisits/stutters and zero extra `invariant()` call in `enqueue()`.
       - Keep `observing` tracking accurate so panics in step goals still route through `Stop::observing`.
   - **`src/parallel/record.rs` (witness replay & Pass 2)**:
     - In `Find` mode (`find_step()` and `witnesses()` replay after `check()` passed): `Find` checks no rules, and for `witnesses()` every state up to `deepest` already passed bounds and `invariant()` in Pass 1, so `Offer::step` needs no `after.invariant()` wrapper.
     - In `Check` mode (`check_parallel` passes the observing closure to `record` on every Pass 1 stop so an earlier goal panic is never masked by a later verdict; see `src/lib.rs:1472-1476`): unconditionally defer `Check`-mode `Offer::step` observations for non-stuttering steps until after the `Place` turn has checked `max_states` and `invariant()` on all newly admitted level-`d` states (filtering out steps into states rejected by `max_states` or `invariant()`, or falling back to 1-thread `explore()` on a panicking level as `record.rs` already does for panic blame).

### Verification

- Add regression tests comparing 1-thread vs `.threads(1..=4)` (with `spread = 1`) for:
  - `.max_depth(0)` and `.max_states(1)` with `.cover_step()` where out-of-bound `after.invariant()` and `pred` panic if called — assert both return `Err(Error::Exceeded(_))` cleanly with zero panics.
  - Diamond/converging level-`d` steps into a new state `X` breaking `invariant()` (two siblings in the same level both stepping to `X`, exercising the concurrent same-level `visited`-hit race in both `parallel.rs` and `record.rs`) and into a new state `X` past `max_states` — assert `pred` never sees `X` and `check()` returns `Err(Error::Violation(_))` / `Err(Error::Exceeded(_))`.
  - Call-count test asserting `invariant()` runs once per admitted state (not once per transition) under `.parallel().cover_step()`.
- Run `just ci`.

Public API: none. Wire: none.

## Related

- [Harden TCB, Eq/Hash & canonical audits, and in-process differential oracles](/quest/m0/tcb-audit-hardening.md) - sibling soundness hardening
- [Unlock .parallel().live() with parallel deterministic CSR construction](/quest/m1/engine-scaling/parallel-live.md) - shares `src/parallel/record.rs` post-invariant step annotation pattern
