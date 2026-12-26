# [S] Stop swallowing scribe step panics in parallel liveness

## Goal

Ensure panics inside `Scribe::step` (such as `TOLD_APART` or broken/nondeterministic `Eq`/`Hash`/`quotient` key panics) during parallel `Checker::live` and `Checker::properties` are propagated as diagnostics rather than silently swallowed by the single-threaded fallback.

## Plan

### Root cause & minimal trigger

- In `src/parallel/record.rs:1169-1171`, `Worker::step` wraps `self.scribe.step(state, position, next)` with `self.observing = L::Scribe::SETTLES; ...; self.observing = false;`.
- For parallel liveness/properties (`Writer::step` in `src/liveness/threads.rs:349-351`), `L::Scribe::SETTLES` is `true`, and `Writer::step` calls `stutters(state, next, self.matched)` (`src/liveness/threads.rs:422-425`), which evaluates `next == state` and asserts `!equal || matched(state, next)` (`TOLD_APART`).
- If `Writer::step` panics during `Turn::Expand`, `shared.panic` records `(panic, observing = true)`. When `record_in` replays the level on one thread (`src/parallel/record.rs:259-265`):
  ```rust
  if let Search::Done(_) = search
      && !(observing && self.mode.found().is_none())
  {
      std::panic::resume_unwind(panic);
  }
  ```
  Because `observing` is `true` and `self.mode` is `Check`, `record_in` suppresses `resume_unwind(panic)` and returns `(Search::Done(stats), None)`. `threads::record` returns `Ok(None)`, and `threads::search` (`src/liveness/threads.rs:51-53`) falls back to a full single-threaded `super::search` — losing the nondeterminism panic diagnostic (though the single-threaded rerun still checks the whole graph).
- **Why `self.observing = L::Scribe::SETTLES` is unnecessary**: Every legitimate case where a parallel worker reaches `Writer::step` on a step that single-threaded `explore()` would not reach — a `next` state breaking `invariant()`, a step past `max_states`/`max_depth`, or an earlier state breaking a rule — makes single-threaded `explore()` return `Search::Hit` or `Search::Exceeded`, never `Search::Done(_)`. The `Search::Done(_)` branch is reached after a `Writer::step` panic only when `Eq`, `Hash`, or the `quotient` closure behaved nondeterministically across parallel vs. single-threaded evaluation.
- **Trigger**: A `Send + Sync` machine whose `Hash` or `quotient` closure flips via an `AtomicBool` on one parallel evaluation of a stutter step (triggering `TOLD_APART` in `Writer::step`), or whose `PartialEq` panics once under parallel `Turn::Expand` and succeeds on single-threaded replay. Running `klaw::checker(init).parallel().properties(&[...])` or `.live(&[...])` currently drops the panic diagnostic and runs single-threaded to completion.

### Concrete fix

1. Remove `self.observing = L::Scribe::SETTLES;` and `self.observing = false;` around `self.scribe.step` in `src/parallel/record.rs:1169-1171`, so `self.observing` is set exclusively around `shared.goal` callbacks.
2. Update the doc comment on `Worker::observing` (`src/parallel/record.rs:968-969`) to state that it covers only goal observation.
3. Add regression tests in `src/liveness/test/threads.rs`:
   - A machine whose `PartialEq`/`Hash` or `quotient` closure panics (or triggers `TOLD_APART`) only on its first parallel `Writer::step` call and succeeds thereafter; assert that `parallel().properties(&[...])` and `parallel().live(&[...])` propagate the panic instead of silently falling back.
   - Verify existing parallel liveness tests (`asks_nothing_of_a_state_left_out`, `a_stutter_is_told_by_its_key`, `a_goal_reached_first_hides_its_later_panic`) continue to pass, including a case where `Writer::step` panics on a step into an invariant-breaking state and the violation is still reported cleanly.

## Related

- `/quest/m0/audit-reduced-key-gaps.md` - congruence checks in `src/audit.rs`
