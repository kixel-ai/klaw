# [S] Support on_progress on parallel Checker and Histories searches

## Goal

Eliminate the runtime panic when `.on_progress(...)` is combined with `.parallel()` or `.threads(n)` on both `Checker` and `Histories` by supporting `.on_progress(...)` for any thread count in any builder order, polling on the coordinator thread both between levels and mid-level so cooperative deadlines stop promptly without overshooting a wide level.

Non-goals: requiring `Send` or `Sync` on the `on_progress` closure, guaranteeing identical per-callback invocation counts or identical `Bound::Stopped` traces between 1 thread and N threads, or adding new builder type-state parameters.

## Plan

Decided 2026-12-27 (maintainer): ✅ eliminate the `.on_progress()` + `.parallel()`/`.threads()` panic trap before `0.8.0` (rejected: leaving the panic in place, or removing `on_progress` entirely — `site/wasm` uses `on_progress` for its 5-second browser search budget).

### Concrete design

Invoke `Hook` strictly on the caller's coordinator thread so the callback stays `FnMut(&Progress<'_>) -> ControlFlow<()> + 'a` (no `Send`/`Sync` bound), `.on_progress(...)` and `.parallel()`/`.threads(n)` compose in any order with zero new type-state markers, and mid-level polling prevents a wide or slow level from overshooting a cooperative deadline.

1. **`Histories` (`src/history.rs`, `src/history/threads.rs`)**
   - Move `Histories::on_progress` onto `impl<'a, H: History + 'a, D, S> Histories<'a, H, D, S>`.
   - Delete the `assert!(!self.progress.is_set(), ...)` panic in `Histories::threads`.
   - Do not evaluate an entire wide parallel level before polling `progress`: split parallel level evaluation in `spread` into coordinator-driven waves (bounded by `POLL`, e.g., chunks of parents/replays) or poll `progress` on the coordinator thread between claimed chunks and set `stop: AtomicBool` on `Break` so workers halt within one chunk.
   - Drain any completed contiguous prefix in parent order so an earlier broken rule in that prefix is still reported before `Bound::Stopped`, and return `Error::Exceeded` with `Bound::Stopped` promptly when `progress` breaks mid-level.
2. **`Checker` (`src/lib.rs`, `src/parallel.rs`, `src/parallel/record.rs`, `src/liveness.rs`, `src/liveness/threads.rs`)**
   - Move `Checker::on_progress` onto `impl<'a, M: Machine, S, C> Checker<'a, M, S, C>`.
   - Delete the `assert!(!self.progress.is_set(), ...)` panic in `Checker::threads`.
   - Thread `&mut Hook<'_>` through parallel `check`, `find*`, `live`, and `properties`:
     - During exploration (`parallel::pass` and `parallel::record`), poll `progress.explore(stats, &levels)` on the coordinator thread before each level AND between coordinator-claimed chunks within a wide level (reporting live counts accumulated from completed chunks/levels). When the callback returns `ControlFlow::Break(())`, signal `crew.stop()` so workers halt promptly without finishing the rest of the level, and return `Error::Exceeded` with `Bound::Stopped`, the `levels` reached so far, and a shortest trace into the stopped level (still preferring any rule already broken on an earlier level or earlier in the stopped level when known).
     - Before parallel trace replay and graph analysis, call `progress.tell(stats, SearchPhase::Replay)` and `progress.tell(stats, SearchPhase::Analyze)`.
3. **Tests and docs**
   - Add tests covering `.on_progress(...).parallel()` and `.parallel().on_progress(...)` for `Checker` (`check`, `find`, `live`, `properties`) and `Histories` (`check`, `find`), including a wide-level mid-level `Break` test proving that stopping halts before expanding the full level, and remove the old should-panic tests for combining them.
   - Update rustdoc in `src/lib.rs` and `src/history.rs` to state clearly that parallel searches call `on_progress` on the calling thread at level boundaries and between worker chunks (so callback cadence and where `Bound::Stopped` halts can vary with thread count), and update `llms.txt`, `skills/klaw/SKILL.md`, and `CHANGELOG.md` `[Unreleased]`.
4. **Verify**
   - Run `just ci` (all unit, integration, and doc tests).
