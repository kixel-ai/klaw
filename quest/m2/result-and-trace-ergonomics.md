# [S] Complete Trace, TraceStep, Error, WalkError, Walk, and Progress traits and accessors

## Goal

Make `klaw`'s result, trace, walk, and progress types consistently cloneable, comparable, debuggable, and ergonomic to inspect without wildcard `match` boilerplate on `#[non_exhaustive]` enums.

Non-goals: breaking existing public signatures, adding `Debug` bounds to `Machine`, or changing `Display` output formats.

## Plan

### Verified API warts

1. **`Trace<M>` omits `Clone`, `PartialEq`, and `Eq` (`src/trace.rs:10-17`)**
   - `Error<P>`, `Violation<P>`, `Exceeded<P>`, `Counterexample<P>`, and `Witness<W>` all derive `Clone, PartialEq, Eq`, yet every one of those impls is unusable for `Checker` results (`P = Trace<M>`) because `Trace<M>` only derives `Debug`.
   - Even `src/parallel/record/test.rs:420` had to write a custom converter because `Trace<M>` is not `PartialEq`.
   - **Fix**: Implement `Clone` unconditionally for `Trace<M>` (`M: Machine` already bounds `M: Clone` and `M::Event: Clone`), `PartialEq` where `M::Event: PartialEq`, and `Eq` where `M::Event: Eq`.

2. **`TraceStep<M>` derives nothing (`src/trace.rs:101-109`)**
   - `trace.replay().steps()` returns `Vec<TraceStep<M>>`, which cannot be printed with `{:?}`, cloned, or compared with `assert_eq!`.
   - **Fix**: Implement `Clone` unconditionally for `TraceStep<M>`, `fmt::Debug` where `M: fmt::Debug`, `PartialEq` where `M::Event: PartialEq`, and `Eq` where `M::Event: Eq`.

3. **`Error<P>` is `#[non_exhaustive]` without accessors for `Exceeded`, `Uncovered`, or `Stats` (`src/error.rs:163-196`)**
   - Callers have `.violation()`, `.into_violation()`, and `.rule()`, so extracting `Exceeded`, `Uncovered`, or `Stats` forces a `match` with an `_ => unreachable!()` arm (as `site/wasm/src/driver.rs:120-130` had to do).
   - **Fix**: Add `exceeded(&self) -> Option<&Exceeded<P>>`, `into_exceeded(self) -> Option<Exceeded<P>>`, `uncovered(&self) -> Option<&Uncovered>`, `into_uncovered(self) -> Option<Uncovered>`, and `stats(&self) -> Option<Stats>` (returning `violation.stats` for `Violation`, `Some(exceeded.stats)` for `Exceeded`, and `Some(uncovered.stats)` for `Uncovered`). Simplify `site/wasm/src/driver.rs:120-130` to use `error.stats()`.

4. **`WalkError<M>` and `Walk<M>` gaps (`src/walk.rs:94-298`)**
   - `WalkError<M>` has `.violation()` and `.rule()` but lacks `.into_violation(self) -> Option<Violation<Trace<M>>>`, `.refusal(&self) -> Option<&Refusal<M::Event>>`, `.not_quiet(&self) -> Option<&NotQuiet<M::Event>>`, and `Clone`/`PartialEq`/`Eq` impls.
   - `Walk<M>` stores `init: M` and `events: Vec<M::Event>` separately, so inspecting the prefix without cloning requires `walk.trace()` (which clones `init` and `events`).
   - **Fix**:
     - Store `trace: Trace<M>` inside `Walk<M>` and add zero-clone `Walk::as_trace(&self) -> &Trace<M>` (which also gives direct access to `.init`, `.events`, and `.replay()`, and lets `klaw-trace` implement `Source` for `Walk<M>` without cloning). Keep `Walk::trace(&self) -> Trace<M>` (`self.trace.clone()`) and `Walk::into_trace(self) -> Trace<M>` (`self.trace`) unchanged.
     - Add `Clone`, `PartialEq` (`where M::Event: PartialEq`), `Eq` (`where M::Event: Eq`), `into_violation`, `refusal`, and `not_quiet` to `WalkError<M>`.

5. **`Progress<'_>` omits `PartialEq` and `Eq` (`src/progress.rs:10-18`)**
   - `Stats`, `SearchPhase`, and `&[usize]` all implement `PartialEq + Eq`; add `PartialEq, Eq` to `Progress`'s derive list.

### Verification

- Add public-API tests in `tests/trace.rs`, `tests/walk.rs`, `tests/safety.rs`, and `tests/progress.rs` verifying:
  - `Clone`, `PartialEq`, and `Eq` on `Trace<M>`, `TraceStep<M>`, `Violation<Trace<M>>`, `Exceeded<Trace<M>>`, `Error<Trace<M>>`, `WalkError<M>`, and `Progress<'_>`, plus `Debug` on `TraceStep<M>`.
  - `Clone` on `Trace<M>` and `TraceStep<M>` still compiles when `M::Event` does not implement `PartialEq` or `M` does not implement `Debug`.
  - `Error` accessors (`exceeded`, `into_exceeded`, `uncovered`, `into_uncovered`, `stats`), `WalkError::{into_violation, refusal, not_quiet}`, and `Walk::as_trace`.
- Verify `site/wasm/src/driver.rs` compiles cleanly after replacing its manual `Error` match with `error.stats()`.

### Settled decisions

- Decided 2026-12-26 (maintainer, `/quest-run`): ✅ Store `trace: Trace<M>` inside `Walk<M>` and expose `Walk::as_trace(&self) -> &Trace<M>` alongside existing `trace()` / `into_trace()` — gives callers borrowed access to `init`, `events`, and `replay()` in one method and lets `klaw-trace` implement `Source` for `Walk<M>` without cloning (rejected: separate `Walk::init`/`Walk::events` accessors; keeping `Walk::trace()` only).
- Decided 2026-12-26 (maintainer, `/quest-run`): ✅ Add all five `Error<P>` accessors (`exceeded`, `into_exceeded`, `uncovered`, `into_uncovered`, and `stats`) alongside `violation`, `into_violation`, and `rule` — gives symmetric access to every variant of `#[non_exhaustive] Error<P>` without wildcard match arms (rejected: adding only `Error::stats`).

## Related

- [Complete klaw-trace Source impls and add quotient graph export](/quest/m2/trace-export-sources-and-quotient-graph.md) - uses `Walk::as_trace` to implement `klaw_trace::Source` for `Walk<M>`
