# [S] Accept owned and borrowed names on coverage goals and Property

## Goal

Remove the `&'static str` restriction on dynamic `.cover*()` witness goals and `Property` names by accepting `impl Into<Cow<'static, str>>`, so parameterized protocol tests stop hardcoding fixed `const NAMES: [&str; N]` tables, running `N` duplicate `.find*()` passes, or emitting duplicate unnamed property failures in loops.

Non-goals: changing `Machine::{invariant, transition, quiet}`, `Step::{rule, require}`, `History::{invariant, quiet}`, or `ReplayCx::{rule, require}` (those remain `&'static str` with zero hot-path allocation and zero breaking changes to existing `impl Machine` / `impl History` definitions).

## Plan

### Friction observed in real downstream models

Every real multi-peer / multi-outcome protocol suite generates parameterized witnesses and per-entity properties in loops (`for outcome in outcomes`, `for peer in 0..peers`):
- `kixel-ai/rattle2` `generated/moq_session/tests/model/mod.rs:1256-1270` (already on `klaw 0.7`) hardcodes `const NAMES: [&str; 5] = ["1", "2", "3", "4", "5"]; assert!(goals.len() <= NAMES.len());` solely because `cover`/`cover_quiet` reject owned `String` names.
- `kixel-ai/rattle2` `generated/moq_ietf_session/tests/model.rs:429-439` (already on `klaw 0.7`) runs a separate `.find_quiet()` search per runtime `outcome` in a loop instead of registering one `.cover_quiet(format!("{outcome:?}"), ...)` pass.
- `moq-dev/moq` `rs/moq-tokio/src/connection/handover.rs:479-496` registers properties in a `for id in 0..2` loop, forcing identical static names (`"HandoverCompletes"`, `"RestartCompletes"`) that hide which `id` broke on failure.
- Across `moq-dev/moq` (`rs/moq-uring/src/park/invariants.rs:144`, `rs/moq-relay/src/auth/refresh/model.rs:248`, `rs/kixel-net/src/route/node/outbox/tests/model.rs:348`, `rs/kixel-net/src/route/node/tests/turnover.rs:281`, `rs/kixel-net/src/route/tests/limits.rs:141`) and multiple downstream production suites, parameterized witness loops repeatedly fall back to `N` redundant `.find()` passes because `.cover()` cannot accept formatted names.

### Concrete design

1. **Goal names (`src/coverage.rs:16-45`, `src/search.rs:318-378`, `src/history.rs:422-436`, `src/audit.rs:240`)**
   - Change `Checker::{cover, cover_quiet, cover_step}` (both `Exact` and `Parallel`) and `Histories::{cover, cover_quiet}` (and `Threaded` once parallel history cover lands) to accept `name: impl Into<Cow<'static, str>>`.
   - Store `Cow<'static, str>` in `Witness.name`, `Reached.name`, `Uncovered.missing: Vec<Cow<'static, str>>`, and internal `Goals` storage.
   - Existing static calls like `.cover("Reached", ...)` keep zero heap allocation (`Cow::Borrowed`), and `assert_eq!(w.name, "Reached")` continues to compile unchanged (`Cow<'static, str>: PartialEq<&str>`).

2. **Property names & `Violation.rule` (`src/liveness.rs:271-595`, `src/error.rs:76-205`)** (scoped per `## Waiting`)
   - Change all `Property::*` constructors (`eventually`, `settles`, `leads_to`, `steps_settle`, `recoverable`, `can_reach`, `recoverable_within`, `can_reach_within`, `eventually_within`, `leads_to_within`, `once`, `historically`, `since`, plus any new constructors) to accept `name: impl Into<Cow<'static, str>>`, storing `name: Cow<'static, str>` on `Property`.
   - Change `Violation.rule` from `&'static str` to `Cow<'static, str>` and `Error::rule(&self) -> Option<&str>` (keeping `WalkError::rule` returning `&'static str` since `walk` checks only `Machine` rules).
   - `Machine` and `History` rule methods stay `&'static str` and wrap into `Cow::Borrowed(rule)` only on the cold violation-construction path — zero allocation on passing runs and zero changes required in any `impl Machine` / `impl History`.
   - Update `crates/klaw-trace/src/source.rs` (`Document` fields borrow `&'a str` / `Vec<(&'a str, &'a P)>`, matching `Violation.rule.as_ref()` and `Witness.name.as_ref()`).
   - Verify `tests/trace.rs::errors_stay_small` stays intact (`Error<P>` remains a single boxed pointer size because `Violation` and `Uncovered` are already boxed).

3. **Expected breaking changes & coordination with `m1` panic diagnostics**
   - This is a breaking pre-1.0 public API change (document in `CHANGELOG.md` and mark the implementation PR title with `!`):
     - `Reached` (`src/coverage.rs:24`) loses `Copy` (remains `Clone`).
     - Callers matching directly on `violation.rule` with string patterns (e.g., `match violation.rule { "Eventually" => ... }` in `tests/tlc_oracle.rs`) or storing `violation.rule` as `&'static str` (`tests/common/history.rs`) must borrow via `violation.rule.as_ref()` / `err.rule()`.
     - Callers copying `Uncovered::missing` entries (e.g., `e.missing.iter().copied()` in `tests/history.rs:625`) must borrow (`iter().map(Cow::as_ref)` or iterate `&Cow`).
   - **Coordination with [Sharpen audit, Uncovered, Walk, and un-audited panic diagnostics](/quest/m1/audit-and-panic-diagnostics.md)**: that quest adds `Temporal::property_name(&self, index: usize)` and a stack `Cell` inside `At` to track the active goal/property name on panic. Because `Cell` requires `Copy` and cannot store `Cow<'static, str>`, whichever quest lands second adapts cleanly by returning `&str` from `Temporal::property_name(&self, index: usize) -> &str` and storing `Cell<Option<usize>>` (the goal or property index, resolved from the slice only inside the panic hook) in `At`.

### Verification

- Add tests in `tests/coverage.rs`, `tests/liveness.rs`, `tests/history.rs`, `tests/trace.rs`, and `crates/klaw-trace/src/test.rs`:
  - Register dynamically named `format!("peer-{i}")` goals via `cover`, `cover_quiet`, and `cover_step` on exact, parallel, quotient, and history checkers; verify `Report::witnesses`, `Uncovered::missing`, `Uncovered::reached`, and `klaw_trace::to_json` + `validate` preserve exact names.
  - Register dynamically named `Property` instances in a loop; verify failing violations report the exact formatted name via `violation.rule`, `err.rule()`, `Display`, and `klaw_trace::to_json`.
  - Update existing tests affected by the breaking type change (`tests/tlc_oracle.rs`, `tests/common/history.rs`, `tests/history.rs:625`), update `CHANGELOG.md`, and verify `tests/trace.rs::errors_stay_small` passes.

## Waiting

- Maintainer: Should `Cow<'static, str>` apply to both `.cover*()` goal names AND `Property` / `Violation.rule`, or only `.cover*()` goal names?
  - Apply `impl Into<Cow<'static, str>>` to both `.cover*()` goals and `Property` / `Violation.rule` (with `Error::rule(&self) -> Option<&str>`) (Recommended) - solves both parameterized coverage goals and parameterized per-peer/per-entity liveness/temporal properties cleanly before 1.0, with zero hot-path overhead; breaking changes are `Reached` losing `Copy`, `e.missing.iter().copied()`, and direct `&'static str` matches on `violation.rule` (all straightforward mechanical updates documented in `CHANGELOG.md`).
  - Apply `impl Into<Cow<'static, str>>` only to `.cover*()` goals (`Witness`, `Reached`, `Uncovered`) and leave `Property.name` / `Violation.rule` / `Error::rule()` as `&'static str` - avoids changing `Violation.rule` and `Error::rule()` (`Reached` still loses `Copy` and `Uncovered::missing` changes), at the cost of leaving parameterized `Property` loops stuck with duplicate static names.

## Related

- [Sharpen audit, Uncovered, Walk, and un-audited panic diagnostics](/quest/m1/audit-and-panic-diagnostics.md) - coordinates `Temporal::property_name` (`&str`) and `At`'s `Cell` (index instead of `&'static str`) with `Cow<'static, str>` names
- [Support cover and find on multi-threaded Histories](/quest/m2/parallel-history-cover-and-find.md) - parallel `Histories` coverage goals should accept the same `impl Into<Cow<'static, str>>` name type
- [Complete Trace, TraceStep, Error, WalkError, Walk, and Progress traits and accessors](/quest/m2/result-and-trace-ergonomics.md) - coordinates accessor signatures on `Error` and `WalkError`
