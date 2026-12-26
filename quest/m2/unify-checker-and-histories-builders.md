# [S] Unify Checker and Histories single-thread and parallel builders with Sync goals

## Goal

Collapse duplicated single-thread vs. multi-thread builder state and eliminate the `Checker` `.cover*().parallel()` panic and `Histories` configuration-ordering traps:
- Store one unified `+ Sync` goal list on `Checker` (matching `Property`), removing the mutually exclusive `goals` / `shared` fields, collapsing duplicated `Full` / `Parallel` `cover*` impl blocks into one, and allowing `.cover*()` before or after `.parallel()` / `.threads(n)` without panicking.
- Fold `history::Threaded<H>` into `Histories<'a, H, D = DepthPolicy, S = Full>` (reusing `klaw::Full` and `klaw::Parallel`), deleting the redundant builder struct so `.max_depth()` / `.up_to()`, `.audit()`, `.max_histories()`, and `.parallel()` / `.threads(n)` compose in any order.

Guards intentionally kept here: `.on_progress()` before `.parallel()` / `.threads(n)` continues to panic on both builders (preserving `Checker<'_, M, Full>` helper signatures), and `Histories::threads()` continues to reject already-registered `.cover*()` goals until [Support cover and find on multi-threaded Histories](/quest/m2/parallel-history-cover-and-find.md) wires worker goal evaluation.

Non-goals: implementing parallel worker evaluation of `Histories` coverage goals and `find*` (tracked in [Support cover and find on multi-threaded Histories](/quest/m2/parallel-history-cover-and-find.md)), adding `.on_progress()` support to multi-threaded searches, or adding `+ Sync` bounds to single-thread terminal `.find*()` closures.

## Plan

### Verified structural duplication and user-facing ordering traps

1. **Dual goal storage and `.cover*().parallel()` runtime panic on `Checker` (`src/lib.rs:408-423, 842-871`, `src/coverage.rs:229-400`, `llms.txt:218`)**
   - `Checker<'a, M, S, C>` carries two mutually exclusive goal lists (`goals: Goals<Local<'a, M>>` and `shared: Goals<Shared<'a, M>>`), duplicates `cover`, `cover_quiet`, and `cover_step` across `impl Checker<Full>` and `impl Checker<Parallel>` (`src/coverage.rs:343-400`), records step goals (`add_step`) only on `Parallel::cover_step` (`src/coverage.rs:397`), and compiles `.cover*().parallel()` only to panic at runtime (`src/lib.rs:845-849`).
   - `Property` (`src/liveness.rs:213`) already requires `+ Sync` unconditionally without requiring `M: Sync` (a closure's `Sync` bound depends only on its captures, so `!Sync` machines using `Rc` remain supported). No real model in `examples/`, `site/wasm/`, or `eval/` captures `!Sync` state inside `.cover*()`, and only five test/doctest sites in the repository capture `Cell`/`RefCell` in `.cover*()`: `src/coverage.rs:101`, `src/coverage/test.rs:179`, `src/coverage/test.rs:326`, `tests/audit.rs:1538`, and `tests/history.rs:1504` (plus the `compile_fail` doctest at `src/coverage.rs:378`).
   - **Fix**:
     - Replace `Local<'a, M>` and `Shared<'a, M>` with one `Goal<'a, M> = dyn Fn(&Offer<'_, M>) -> bool + Sync + 'a`, stored in a single `goals: Goals<Goal<'a, M>>` field on `Checker` (`Box<dyn Fn(...) + Sync + 'a>` stays covariant in `'a`, preserving `Checker<'static, M>` coercion to borrow locals).
     - Move `cover`, `cover_quiet`, and `cover_step` into one `impl<'a, M: Machine + 'a, S, C> Checker<'a, M, S, C>` calling `self.goals.add_step` uniformly in `cover_step`.
     - Delete the runtime panic in `Checker::threads()` for prior `.cover*()` goals so `.cover*()` and `.parallel()` / `.threads(n)` work in any order. Keep the `.on_progress()` panic guard (preserving `fn(Checker<'_, M, Full>)` signatures like `src/progress/test.rs:177`) and keep single-thread terminal `.find*()` closures unbound by `Sync`.
     - Update the five `!Sync` goal sites (`src/coverage.rs:101`, `src/coverage/test.rs:179, 326`, `tests/audit.rs:1538`, and `tests/history.rs:1504`, updating `goals_are_asked_once`'s doc comment and keeping the `find_step` `Cell` check in `src/coverage/test.rs:201` intact), keep the `compile_fail,E0277` doctest (`src/coverage.rs:378`) on the unified `cover`, and replace `threads_refuse_goals_registered_before` (`src/coverage/test.rs:282`) with order-independence parity tests.

2. **Redundant `history::Threaded<H>` struct with opposite ordering traps (`src/history.rs:298-457`, `src/history/threads.rs:22-178`)**
   - `Checker` uses one builder parameterized by `S = Full | Parallel`, while `history` splits into `Histories<'a, H, D>` and a separate `history::Threaded<H>` struct that duplicates `model`, `audit`, `limit`, and `histories`, drops `.audit()`, `.max_histories()`, `.max_depth()`, and `.up_to()` after `.parallel()` / `.threads(n)`, and forces opposite ordering from `Checker`.
   - **Fix**:
     - Parameterize `Histories<'a, H, D = DepthPolicy, S = Full>` using `crate::Full` and `crate::Parallel` (initializing `Parallel { threads: n, spread: history::threads::SPREAD }`), and delete `history::Threaded`. Existing `Histories<'_, H>` type annotations continue to resolve to `Histories<'_, H, DepthPolicy, Full>`.
     - Move `audit`, `max_histories`, `parallel`, and `threads` onto `impl<'a, H: History + 'a, D, S> Histories<'a, H, D, S>`, and `max_depth` / `up_to` onto `impl<'a, H: History, S> Histories<'a, H, Unset, S>`, keeping `on_progress` on `S = Full` and `check` / `find*` on `D = DepthPolicy`.
     - Require `+ Sync` on `Histories::cover` and `Histories::cover_quiet` (matching `Checker` and `Property`). Keep `Histories::cover` / `cover_quiet` gated to `S = Full` and keep `Histories::threads()` rejecting already-registered goals until [Support cover and find on multi-threaded Histories](/quest/m2/parallel-history-cover-and-find.md) wires worker goal evaluation, moves `cover` / `cover_quiet` onto `impl<D, S>`, and drops that guard.
     - Update `llms.txt`, `skills/klaw/SKILL.md`, and `CHANGELOG.md` (marking the implementation PR title `!` for the pre-1.0 `+ Sync` bound and `history::Threaded` removal).

### Settled decisions

- ✅ Require `Fn(...) -> bool + Sync + 'a` on all `.cover*()` methods for `Checker` and `Histories` (matching `Property`): deletes `Checker`'s dual `goals`/`shared` fields, collapses duplicated `Full`/`Parallel` `cover*` impl blocks, and eliminates the `.cover*().parallel()` runtime panic without restricting `!Sync` machines (rejected: keeping `!Sync` `Local` goals on `Full` with dual goal fields and runtime ordering panics).
- ✅ Fold `history::Threaded<H>` into `Histories<'a, H, D = DepthPolicy, S = Full>` reusing `klaw::Full` and `klaw::Parallel`: mirrors `Checker`'s exact marker design, deletes a redundant public builder struct, fixes `.parallel().audit()` / `.parallel().max_histories()` / `.parallel().up_to()` ordering failures, and eliminates the `Threaded<'a, H>` lifetime split in [Support cover and find on multi-threaded Histories](/quest/m2/parallel-history-cover-and-find.md) (rejected: keeping `history::Threaded` as a separate struct and duplicating config methods onto it).
- ✅ Keep `Checker::on_progress()` returning `Checker<'a, M, Full, C>` and keep single-thread terminal `.find*()` closures unbound by `Sync`: preserves `fn(Checker<'_, M, Full>)` helpers (`src/progress/test.rs:177`) and avoids unnecessary bounds on unstored terminal closures.

### Verification

- Verify `.cover*()` before and after `.parallel()` / `.threads(n)` produce identical `Report`, `Witness`, `Uncovered`, and panic diagnostics on `Checker` (including `!Sync` `Rc`-backed machines on `Full`, and `Checker<'static, M>` coercing to borrow locals in `.cover()`).
- Verify `.parallel()` / `.threads(n)` compose in any order with `.max_depth()` / `.up_to()`, `.audit()`, and `.max_histories()` on `Histories`.
- Run `just ci` (`doctest`, `test`, `clippy`, `doc`, `wasm-check`, `site`).

## Related

- [Support cover and find on multi-threaded Histories](/quest/m2/parallel-history-cover-and-find.md) - builds parallel `cover*` and `find*` directly on `Histories<'a, H, DepthPolicy, Parallel>` and removes the remaining `Histories::threads()` goal guard
- [Accept owned and borrowed names on coverage goals and Property](/quest/m2/dynamic-goal-and-property-names.md) - touches `Goals` name storage in `src/coverage.rs` and `src/history.rs`
