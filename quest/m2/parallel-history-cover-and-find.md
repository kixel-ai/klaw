# [S] Support cover and find on multi-threaded Histories

## Goal

Enable `.cover()`, `.cover_quiet()`, `.find()`, and `.find_quiet()` on `history::Threaded` (created by `Histories::threads` / `Histories::parallel`) so slow replay-backed `History` models can run single-pass witness coverage and goal search across multiple threads with byte-for-byte identical deterministic results to single-threaded `Histories`.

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

1. **Extend `history::Threaded` with `Sync` goals (`src/history/threads.rs:22-160`, `src/history.rs:298-545`)**
   - Parameterize `Threaded` with registered `Sync` goals per `## Waiting` (recommended: `pub struct Threaded<'a, H>` holding `goals: Goals<SyncGoal<'a, H>>`, mirroring `Histories<'a, H>` and `Checker<'a, M, Parallel, C>` in `src/search.rs:355-380`).
   - Add builder methods on `Threaded`:
     - `pub fn cover(mut self, name: ..., pred: impl Fn(&H, &H::Observation) -> bool + Sync + 'a) -> Self`
     - `pub fn cover_quiet(mut self, name: ..., pred: impl Fn(&H, &H::Observation) -> bool + Sync + 'a) -> Self`
   - Add terminal search methods on `Threaded` (where `H: History + Sync, H::Event: Send + Sync`):
     - `pub fn find(self, goal: impl Fn(&H, &H::Observation) -> bool + Sync) -> Found<H::Event>`
     - `pub fn find_quiet(self, goal: impl Fn(&H, &H::Observation) -> bool + Sync) -> Found<H::Event>`
   - Keep the panic in `Histories::threads()` if non-`Sync` goals were already registered before `.threads()` (explaining clearly to register `.cover*()` *after* `.threads()` / `.parallel()`, matching `Checker::threads()`), and update the `compile_fail` doctests in `src/history/threads.rs:94-121`, `llms.txt`, and `skills/klaw/SKILL.md`.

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

## Waiting

- Maintainer: How should `history::Threaded` carry registered `.cover*()` closures?
  - Add lifetime `'a` to `history::Threaded<'a, H>` (matching `Histories<'a, H>` and `Checker<'a, M, Parallel, C>`, Recommended) - lets `.cover()` / `.cover_quiet()` borrow local test state ergonomically just like single-threaded `Histories`; breaks only callers that explicitly spell `klaw::history::Threaded<H>` without an elided lifetime (documented in `CHANGELOG.md`, PR title marked `!`).
  - Keep `Threaded<H>` without a lifetime and require `Fn(&H, &H::Observation) -> bool + Sync + 'static` on `Threaded::cover*()` - avoids a signature change on `Threaded<H>`, at the cost of forcing `move` / owned clones for every closure borrowing test parameters.
  - Keep `Threaded<H>` unchanged and return a separate `ThreadedGoals<'a, H>` type from `Threaded::cover*()` - preserves `Threaded<H>`, at the cost of a second public parallel-history builder type.

## Related

- [Accept owned and borrowed names on coverage goals and Property](/quest/m2/dynamic-goal-and-property-names.md) - shared goal-name type between `Checker` and `Histories`/`Threaded`
