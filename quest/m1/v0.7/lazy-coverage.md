# [L] Make coverage 1-pass with lazy witnesses, add cover_step, and drop Checker G

## Goal

Make `Checker` coverage 1-pass by returning a lazy `Report<'a, M>` whose `report.stats` is immediate and `report.witness(name)` replays traces only on demand, add transition coverage (`cover_step` / `find_step`) so models stop storing ghost witness booleans in state, split 1-arg `cover`/`cover_quiet` and `find`/`find_quiet`, remove `Checker`'s 4th generic `G` plus public `Goals`/`StateGoals`/`HistoryGoals`, and drop the spurious `+ Sync` bound on single-threaded coverage goals.

Non-goals: changing witness shortest-length or offer-order tie-breaking semantics.

## Plan

Settled design choices:

- **Lazy coverage return shape**: ✅ `check()` and `live()` always return `Result<Report<'a, M>, Error<...>>` (with `pub stats: Stats` immediately available and `report.witness(name)` / `report.witnesses()` reconstructing traces lazily and caching them on first call; zero 2nd BFS pass when witnesses are never read, directly resolving `moq#13553`'s `RefCell`-in-`canonical` workarounds in `stale_model.rs`, `copies.rs`, and `relay_model.rs`) (rejected: returning `Stats` from `check()` plus a separate `.witnesses()` opt-in mode).
- **Single-threaded `.cover()` `Sync` bound**: ✅ Drop `+ Sync` on single-threaded `.cover()`/`.cover_quiet()`/`.cover_step()` and require `.parallel()`/`.threads()` to be called *before* registering coverage goals (where `Checker<'a, M, Safety, C>` bounds predicates `+ Sync`) (rejected: keeping `+ Sync` on single-threaded coverage for order-independent chaining).
- **Quiet & step predicate splitting**: ✅ Replace 2-arg `|s, quiet|` (and 3-arg `|m, obs, quiet|` on `History`) with explicit `.cover(name, |s| ...)`, `.cover_quiet(name, |s| ...)`, and `.cover_step(name, |before, event, after| ...)` (and matching `find` / `find_quiet` / `find_step`), deleting `History`'s 120-line two-phase `Witnesses::settling`/`waiting`/`confirm` state machine.

Implementation:

1. **Remove `G`, `Goals`, `StateGoals`, `HistoryGoals` (`src/lib.rs`, `src/coverage.rs`, `src/history.rs`)**:
   - Remove the `G` type parameter from `Checker<'a, M, S = Full, C = Identity>` and `Histories<'a, H>` so helper signatures collapse to `Checker<'_, Counter>` and `Histories<'_, Stack>` with zero goal-alias imports.
   - Store registered goals inside `Checker` (non-`Sync` closures for `Full`; `Sync` closures for `Safety`, registered after `.parallel()`/`.threads()`).
   - Delete duplicate `impl Checker<..., StateGoals>` blocks in `src/coverage.rs`.
   - Enforce ordering and exclusivity loudly at runtime (since removing `G` means `Checker<'a, M, Full, C>` has the same type with or without registered goals):
     - `threads()` / `parallel()` panic loudly if `!self.goals.is_empty()` (`"call `.parallel()` or `.threads()` before registering `.cover*()` goals"`), preventing non-`Sync` goals from entering a threaded search.
     - `find()` / `find_quiet()` / `find_step()` panic loudly if `!self.goals.is_empty()`, preventing registered coverage goals from being silently ignored.
2. **1-pass `Report<'a, M>` with lazy cached witness replay (`src/coverage.rs`, `src/lib.rs`, `src/liveness.rs`)**:
   - During `check()`: pass 1 evaluates each goal once per visited state (and each `cover_step` once per enabled step, including steps into already-visited states!) and records only `hit_depth: Option<usize>` (for `cover_step`, depth of the `before` state + 1).
   - If any goal has `hit_depth == None`, return `Err(Error::Uncovered(...))` listing `missing` names (if `Uncovered` retains reached witnesses, compute them lazily or store reached names/depths; keep `Uncovered` concise and fast).
   - If all goals were hit, return `Ok(Report { stats, ... })` immediately with **zero** second pass!
   - `Report` stores the moved search configuration (`init`, `bounds`, `fingerprint`, `canonical`, `goals`, `depths`) — or, for `live()`, the already-computed `nodes` + hit indices — behind a `OnceCell`/interior cache so calling `report.witness(name)` or `report.witnesses()` runs at most one serial replay pass (through `max(depths)`) on `check()`, and O(trace length) replay with zero graph search on `live()`.
   - Calling `check()` with zero `.cover*()` goals stores an empty goal list and costs zero extra work.
   - For `Histories`: witnesses (`Vec<H::Event>`) are already captured cheaply in pass 1 with zero second pass, so `HistoryReport` / `Report` returns them in O(1).
3. **Add `cover_step` / `find_step` and split `cover` / `cover_quiet` (`src/coverage.rs`, `src/lib.rs`, `src/history.rs`, `src/audit.rs`)**:
   - `Checker`: `.cover(name, |s| ...)`, `.cover_quiet(name, |s| ...)`, `.cover_step(name, |before, event, after| ...)`; and `.find(|s| ...)`, `.find_quiet(|s| ...)`, `.find_step(|before, event, after| ...)`.
   - `cover_step` / `find_step` evaluates on every enabled transition `(state, event, next)` (including transitions into already-visited states, just like `transition()`), returning the shortest trace ending with that exact `event` (`End { index, state, last: Some(event) }`).
   - `audit()` checks determinism and canonical/quotient congruence of all `cover`, `cover_quiet`, and `cover_step` goals.
   - `Histories`: `.cover(name, |model, obs| ...)`, `.cover_quiet(name, |model, obs| ...)`; and `.find(|model, obs| ...)`, `.find_quiet(|model, obs| ...)`. Delete `Witnesses::settling`, `waiting`, `cursor`, and `confirm` from `src/history.rs`: regular goals settle immediately on first replay; quiet goals evaluate once on confirmed terminal histories!
4. **Verify**:
   - Test with an invocation counter proving `.cover(...).check()` runs `events`/`step` ONLY ONCE when `report.witness(...)` is never called, and runs the replay pass at most once even if `report.witness(...)` is called for multiple goals.
   - Differential tests (serial vs parallel, exact vs fingerprint, canonical/quotient, and brute-force oracle) for `cover`, `cover_quiet`, `cover_step`, `find`, `find_quiet`, `find_step` (including steps into already-visited states and steps from initial state).
   - `History` differential tests (against brute-force prefix enumerator in `src/history/test.rs`) confirming `cover`, `cover_quiet`, `find`, `find_quiet` match exact shortest offer-order witnesses without double-calling closures on terminal histories.
   - Test proving single-threaded `.cover()` accepts `!Sync` closures (`Rc`/`Cell`), and `#[should_panic]` tests proving `.cover(...).parallel()`, `.cover(...).threads(...)`, and `.cover(...).find(...)` panic loudly with actionable messages guiding callers to `.parallel().cover(...)`.

Public API: breaking (removes `G`, `Goals`, `StateGoals`, `HistoryGoals`; `check`/`live` return `Report`; splits `cover`/`cover_quiet`/`cover_step` and `find`/`find_quiet`/`find_step`; `.parallel()` precedes `.cover()`). Wire: none.

## Related

- [Unify Machine + Explore and replace &mut self + Output with lazy Step context](/quest/m1/v0.7/unified-machine-step.md) - coordinates `Machine` step signatures and `Step`
- [Require History depth policy and pass &mut ReplayCx for mid-replay rules](/quest/m1/v0.7/history-depth-and-replay.md) - touches `src/history.rs`
- [Graph properties without fairness](/quest/m2/graph-properties/README.md) - `Checker::properties` returns `Report` cleanly without `StateGoals`
