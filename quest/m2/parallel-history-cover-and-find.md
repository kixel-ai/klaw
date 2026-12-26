# [S] Support cover and find on multi-threaded Histories

## Goal

Enable `.cover()`, `.cover_quiet()`, `.find()`, and `.find_quiet()` on multi-threaded `Histories<'a, H, DepthPolicy, Parallel>` (created by `Histories::threads` / `Histories::parallel`) so slow replay-backed `History` models can run single-pass witness coverage and goal search across multiple threads with byte-for-byte identical deterministic results to single-threaded `Histories`, allowing `.cover*()` before or after `.parallel()` / `.threads(n)` without panicking.

Non-goals: adding multi-threaded `.on_progress()` callbacks (can stay single-threaded or be handled separately) or changing `History` trait bounds.

## Plan

### Friction observed in real downstream models

`llms.txt:216` and `src/history/threads.rs:94-131` explicitly reject `.cover*()` and `.find*()` on `history::Threaded<H>` (with `compile_fail,E0599` tests and a runtime panic if `.cover*()` was registered before `.threads()`).

In practice, replay-backed `History` models (which spin up real Tokio/protocol drivers taking milliseconds per replay — the exact workload `src/history/threads.rs:47-51` notes gets 6x speedup on 8 threads) almost always combine safety checking with reachability witnesses or `.find*()` checks:
- `moq-dev/moq` `rs/moq-net/src/session/tests/idle_model.rs:520-541`
- `moq-dev/moq` `rs/moq-net/src/model/track/test/pool_model.rs:338-374`
- `moq-dev/moq` `rs/moq-net/src/model/resume/test/release_model.rs:349-367`
- `moq-dev/moq` `rs/moq-net/src/model/resume_model/history.rs:168-174`
- `moq-dev/moq` `rs/moq-mux/src/container/consumer/model.rs:357-380`
- Multiple downstream production `History` suites (topology, enrollment, lease replay, federation snapshots) that pair slow multi-millisecond replays with 3–10 reachability witnesses.

Today these suites must either stay single-threaded (giving up 4–8x wall-clock speedup) or run `.parallel().check()` and then re-run a slow single-threaded search for `.cover()` / `.find()`.

### Concrete design

1. **Enable `cover*` and `find*` on `Histories<'a, H, D, Parallel>` (`src/history/threads.rs`, `src/history.rs:298-545`)**
   - Building on [Unify Checker and Histories single-thread and parallel builders with Sync goals](/quest/m2/unify-checker-and-histories-builders.md) (which folds `history::Threaded` into `Histories<'a, H, D = DepthPolicy, S = Full>` and already stores `+ Sync` goals on `Histories`):
     - Move `cover` and `cover_quiet` from `Histories<'a, H, D, Full>` onto `impl<'a, H: History + 'a, D, S> Histories<'a, H, D, S>` and drop the registered-goals panic in `Histories::threads()` (so `.cover*()` and `.parallel()` / `.threads(n)` compose in any order, updating `tests/history.rs:1525`'s `threads_refuse_registered_goals` into an order-independence parity test).
     - Add terminal search methods on `impl<H> Histories<'_, H, DepthPolicy, Parallel>` (where `H: History + Sync, H::Event: Send + Sync`):
       - `pub fn find(self, goal: impl Fn(&H, &H::Observation) -> bool + Sync) -> Found<H::Event>`
       - `pub fn find_quiet(self, goal: impl Fn(&H, &H::Observation) -> bool + Sync) -> Found<H::Event>`
     - Update the `compile_fail` doctests in `src/history/threads.rs:94-121`, `llms.txt`, and `skills/klaw/SKILL.md`.

2. **Exact single-thread parity in `spread`, `extend`, and `search` (`src/history/threads.rs:190-302`, `src/history.rs:580-780`)**
   - **Wire real goal evaluation into workers (`extend`, `src/history/threads.rs:251-278`)**: today `extend` passes an empty `&[]` `hits` slice to `evaluator.evaluate(...)` and `evaluator.settle_quiet(...)`, and stores only `.0` of `settle_quiet`, so workers currently never evaluate goals.
     - Pass a snapshot of the currently unreached goals (`hits: &[bool]` as of the start of the level) into `spread` and `extend`, and pass it to both `evaluator.evaluate(...)` and `evaluator.settle_quiet(...)`.
     - Change `Extended::quiet` from `Option<Result<(), &'static str>>` to carry both the quiet verdict and any reached quiet goals `(Result<(), &'static str>, Vec<usize>)`, so `search` commits quiet goals identically to single-threaded `Histories`.
   - **Exact goal-panic parity without false panics**: on one thread without `audit`, once an earlier history in a level reaches goal `g`, later histories in that level never call `g`'s predicate (`holding` in `src/history.rs`). Because workers evaluate histories in the same level concurrently, a later history's predicate for `g` could panic even though an earlier history in the same level already reached `g`!
     - Catch panics per goal predicate inside workers, tagging each caught panic with its goal index `g` (e.g., `goal_panics: Vec<(usize, Box<dyn Any + Send>)>`) rather than aborting the whole parent unconditionally.
     - When `search` commits the level in deterministic parent + offer order, if goal `g` was already reached earlier in the level (and `!audit`), ignore `g`'s deferred panic; otherwise `resume_unwind` it in deterministic order!
   - **Exact `max_histories` bound parity in `find` / `find_quiet`**:
     - Parameterize `spread` / `extend` over `Mode` (`Check` vs `Find { quiet }`) so workers check `goal(&model, &obs)` without running `invariant` / `quiet` rules, using an `AtomicUsize` earliest-parent cutoff (same early-stop pattern as `stop` for violations) while guaranteeing the deterministically earliest matching history in the level is preserved.
     - **Critical bound check in `search`**: because workers extend children ahead of `search`, a worker may evaluate children past `max_histories`. Just as `search` already drops `Verdict::Broken` past the bound, `search` MUST also ignore any `Verdict::Accepted` goal match on a child past `max_histories` and return `Err(Box<Exceeded<Vec<H::Event>>>)` — NEVER returning `Ok(Some(history))` past the bound!
   - Respect `max_depth`, `up_to`, `max_histories`, and `audit()` identically to single-threaded `Histories::find` / `Histories::check`.

### Verification

- Add differential tests in `tests/history.rs` comparing `threads(1)` vs `threads(2)` vs `threads(4)` vs single-threaded `Histories` across:
  - `cover` and `cover_quiet` (both all-covered `Ok(Report)` with multiple ties at the same depth, quiet goals, and partial `Err(Error::Uncovered)`): assert exact equality of `Report` (`stats` and `witnesses`) and `Uncovered` (`missing`, `reached`, `stats`).
  - `find` and `find_quiet` (found with multiple matches at the same level, unreached `Ok(None)`, `max_histories` `Err(Exceeded)` — specifically including a test where the first matching history lies immediately past `max_histories` on a level large enough to spread across workers — and `audit()` catching non-deterministic `replay` or `events`): assert exact byte-for-byte equality with single-threaded `Histories`.
  - Goal-panic parity test: goal `g` holds on a level's first history while `g`'s predicate panics on a later history in the same level — assert `.threads(4).cover(...).check()` passes just like 1-thread `Histories`, while a panic on an unreached goal still unwinds identically.
  - Both `max_depth` and `up_to` depth policies, `quiet` states, and `Disabled` refusals.

### Settled decisions

- ✅ Build multi-threaded history `cover*` and `find*` directly on `Histories<'a, H, D = DepthPolicy, S = Full>` (with `S = Parallel` and unified `+ Sync` goals from [Unify Checker and Histories single-thread and parallel builders with Sync goals](/quest/m2/unify-checker-and-histories-builders.md)), eliminating the `Threaded<'a, H>` vs. `ThreadedGoals<'a, H>` split and allowing `.cover*()` before or after `.parallel()` / `.threads(n)` without panicking (rejected: adding a lifetime to a separate `Threaded<'a, H>` or introducing a third `ThreadedGoals<'a, H>` builder type).

## Required

- [Unify Checker and Histories single-thread and parallel builders with Sync goals](/quest/m2/unify-checker-and-histories-builders.md) - folds `history::Threaded<H>` into `Histories<'a, H, D, S>` with `+ Sync` goals

## Related

- [Accept owned and borrowed names on coverage goals and Property](/quest/m2/dynamic-goal-and-property-names.md) - shared goal-name type between `Checker` and `Histories`
