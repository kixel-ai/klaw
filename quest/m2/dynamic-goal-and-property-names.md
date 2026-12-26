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

1. **Goal names (`src/coverage.rs:16-45, 343-402`, `src/history.rs:422-436`, `src/audit.rs:442`)**
   - Change `Checker::{cover, cover_quiet, cover_step}` (both `Full` and `Parallel`) and `Histories::{cover, cover_quiet}` (and parallel `Histories` once multi-threaded history cover lands) to accept `name: impl Into<Cow<'static, str>>`.
   - Store `Cow<'static, str>` in `Witness.name`, `Reached.name`, `Uncovered.missing: Vec<Cow<'static, str>>`, and internal `Goals` storage.
   - Existing static calls like `.cover("Reached", ...)` keep zero heap allocation (`Cow::Borrowed`), and `assert_eq!(w.name, "Reached")` continues to compile unchanged (`Cow<'static, str>: PartialEq<&str>`).

2. **Property names & `Violation.rule` (`src/liveness.rs:271-595`, `src/error.rs:76-245`)**
   - Change all `Property::*` constructors (`eventually`, `settles`, `leads_to`, `steps_settle`, `recoverable`, `can_reach`, `recoverable_within`, `can_reach_within`, `eventually_within`, `leads_to_within`, `once`, `historically`, `since`) to accept `name: impl Into<Cow<'static, str>>`, storing `name: Cow<'static, str>` on `Property`.
   - Change `Violation.rule` from `&'static str` to `Cow<'static, str>` and `Error::rule(&self) -> Option<&str>`. Keep `WalkError::rule(&self) -> Option<&'static str>` (`src/walk.rs:348`) by matching `Cow::Borrowed(rule) => Some(rule)` and treating `Cow::Owned(_)` as `unreachable!("walk checks only Machine rules")` so callers like `examples/job_cancel.rs:113` keep compiling unchanged.
   - `Machine` and `History` rule methods stay `&'static str` and wrap into `Cow::Borrowed(rule)` only on the cold violation-construction path — zero allocation on passing runs and zero changes required in any `impl Machine` / `impl History`.
   - Update `crates/klaw-trace/src/source.rs:78-88` so `Document<'a, P>` borrows without extra allocation (`rule: Option<(&'a str, ViolationKind)>`, `missing: &'a [Cow<'static, str>]`, `witnesses: Vec<(&'a str, &'a P)>`), matching `Violation.rule.as_ref()`, `Uncovered.missing`, and `Witness.name.as_ref()`.
   - Verify `tests/trace.rs::errors_stay_small` stays intact (`Error<P>` remains a single boxed pointer size because `Violation` and `Uncovered` are already boxed).

3. **Expected breaking changes & panic-attribution plumbing (`src/search.rs:461-492`, `src/audit.rs:246`)**
   - This is a breaking pre-1.0 public API change (document in `CHANGELOG.md` and mark the implementation PR title with `!`):
     - `Reached` (`src/coverage.rs:26`) loses `Copy` (remains `Clone`).
     - Callers matching directly on `violation.rule` with string patterns (`tests/tlc_oracle.rs:264, 288`) or storing/passing `violation.rule` as `&'static str` (`tests/common/history.rs:34`, `tests/history.rs:487`, and `bench/history-baseline/src/lib.rs:264, 286, 305`, which `just ci`'s `bench-check` does not compile) borrow via `violation.rule.as_ref()` / `err.rule()` or store `Cow<'static, str>` / `String`.
     - Callers copying `Uncovered::missing` entries (`tests/history.rs:625`, `e.missing.iter().copied()`) borrow via `iter().map(Cow::as_ref)` or iterate `&Cow`.
   - Keep `At` (`src/search.rs:461-492`) lifetime-free and `Copy` (avoiding `Cell` lifetime invariance across `search.rs`, `liveness/threads.rs`, `parallel/record.rs`, and `Record`) by storing goal/property indices in `What` (`What::Property(usize)` and `What::Goal(Option<usize>)`), resolved to `&str` only inside the cold panic-formatting path. Update `Temporal::names(&self)` (`src/audit.rs:246`) and `Names::properties` (`src/audit.rs:133`) to borrow `&str`.

### Verification

- Add tests in `tests/coverage.rs`, `tests/liveness.rs`, `tests/history.rs`, `tests/trace.rs`, and `crates/klaw-trace/src/test.rs`:
  - Register dynamically named `format!("peer-{i}")` goals via `cover`, `cover_quiet`, and `cover_step` on exact, parallel, quotient, and history checkers; verify `Report::witnesses`, `Uncovered::missing`, `Uncovered::reached`, and `klaw_trace::to_json` + `validate` preserve exact names.
  - Register dynamically named `Property` instances in a loop; verify failing violations report the exact formatted name via `violation.rule`, `err.rule()`, `Display`, and `klaw_trace::to_json`.
  - Update existing callers affected by the breaking type change (`tests/tlc_oracle.rs`, `tests/common/history.rs`, `tests/history.rs:487, 625`, and `bench/history-baseline/src/lib.rs:264, 286, 305`, verifying `bench/history-baseline` builds), update `CHANGELOG.md`, and verify `tests/trace.rs::errors_stay_small` passes.

### Settled decisions

- Decided 2026-12-26 (maintainer, adversarial cleanup): ✅ Apply `impl Into<Cow<'static, str>>` to both `.cover*()` goals and `Property` / `Violation.rule` (with `Error::rule(&self) -> Option<&str>`) — solves both parameterized witness loops and parameterized per-entity temporal/liveness properties cleanly before 1.0 with zero hot-path overhead and zero changes to `impl Machine` / `impl History` (rejected: applying `Cow<'static, str>` only to `.cover*()` goals and leaving parameterized `Property` loops with duplicate static names).

## Related

- [Support cover and find on multi-threaded Histories](/quest/m2/parallel-history-cover-and-find.md) - parallel `Histories` coverage goals should accept the same `impl Into<Cow<'static, str>>` name type
