# [M] Walk a Machine through a fixed schedule

## Goal

Provide a sound, public way for tests to walk a `Machine` through a fixed sequence of events in `klaw 0.7` — checking rules (`Step::require`, `Step::rule`, `Machine::transition`, `Machine::invariant`), reporting refusals without panicking, exposing intermediate state and emitted outputs, and supporting mid-schedule branching — so `moq-dev/moq` and other downstream consumers can migrate their fixed-schedule tests to `0.7.0`.

Non-goals: migrating downstream repositories inside this PR (tracked in `moq-dev/moq#13922`); exposing `Step`'s constructor or weakening `Trace`'s valid-by-construction invariant; changing `Checker` graph-search semantics or adding a general-purpose scheduler.

## Plan

### Context from `klaw 0.7` and downstream call sites

PR #76 (`e66d478`) unified `Machine` + `Explore` around `fn step(&self, event: Self::Event, cx: &mut Step<'_, Self>) -> Result<(), Disabled>` with a klaw-private `Step` constructor and removed `Machine::Output` in favor of lazy `Step::emit<T: fmt::Debug>`. Existing `Trace::replay()` / `Replay` is unsound for user-supplied schedules: it skips `Step::require`/`Step::rule`, `Machine::transition`, and `Machine::invariant`, skips `Machine::events()`, and panics on refusal with `"a recorded step replays: \`step\` is not deterministic"`.

Audit of the four `moq-dev/moq` call sites (plus downstream consumers):

1. `moq-relay/src/shutdown/model.rs`: walks 3 fixed slices from `Drain::default()`, asserts every step succeeds, checks `drain.drained`. (`events()` offers all events; `step()` returns `Err(Disabled)`.)
2. `moq-relay/src/cluster/model/handoff.rs`: walks 3 fixed slices from `Handoff::default()`, asserts every step succeeds, checks `handoff.retired && handoff.drained`. (`events()` offers all events; `step()` returns `Err(Disabled)`.)
3. `test-env/src/schedule.rs`: walks `witness` and `others` slices from `initial.clone()`. **`Schedule::step` never returns `Err(Disabled)`** — enabledness is enforced solely by `Schedule::events()`, so the test asserts `state.enabled.contains(&step)` before each step.
4. `moq-tokio/src/connection/handover.rs`: **`Connection::step` never returns `Err(Disabled)`** (enabledness is enforced solely by `Connection::events()`). Also checks `invariant()` after every step, clones mid-schedule states to branch continuations from shared prefixes, inspects intermediate fields, and asserts on typed `Write` outputs across multi-step batches (including wildcard matches like `matches!(..., [Write::Migrating(0, _)])`).
5. Other downstream tests also walk prefixes, assert that a specific event is refused (`Disabled`) while leaving state unchanged, and probe single-step successors.

### Settled design choices

Settled via maintainer grill (https://github.com/kixel-ai/klaw/pull/93#issuecomment-8072499872):

1. ✅ Stateful `klaw::walk(init) -> Walk<M>` cursor (rejected: stateless free functions `klaw::step` + `klaw::walk(init, events)`; `Trace::new(init, events)` + `Trace::check()`). Mirrors `klaw::checker(init)` and `klaw::history(model)`, supports mid-schedule branching via `Clone`, refusal assertions without mutating state, `spare` reuse, and valid-by-construction `.into_trace()` without weakening `Trace`.
2. ✅ Check `Machine::events()` membership by default, requiring `M::Event: PartialEq` on walk methods (rejected: calling `Machine::step()` only). Matches `Checker`'s exact transition relation (`e ∈ events() && step(e).is_ok()`), removes manual `enabled.contains(&event)` boilerplate in `events()`-filtered machines (`schedule.rs`, `handover.rs`), distinguishes not-offered vs refused in diagnostics, and leaves `Machine::Event`'s `Clone + Debug` bound unchanged.
3. ✅ Expose formatted `Debug` strings (`outputs() -> &[String]`), matching `Replay::outputs`, keeping inherent methods for typed output assertions (rejected: tightening `Step::emit` to `T: fmt::Debug + 'static` + `Any`-downcast typed outputs). Preserves PR #76's `Step::emit` signature (including non-`'static` borrows), avoids `Box<dyn Any>` downcasting, and stays consistent with `Replay::outputs()`.

### Implementation

1. **Public cursor & error types (`src/walk.rs`, re-exported from `src/lib.rs`)**:
   - `pub fn walk<M: Machine>(init: M) -> Walk<M>`: mirrors `klaw::checker(init)` and `klaw::history(model)`.
   - `pub struct Walk<M: Machine>`: holds `init: M`, `state: M`, `events: Vec<M::Event>`, `spare: Option<M>`, `outputs: Vec<String>`, `offered: Vec<M::Event>`, and whether `init.invariant()` has been verified. Implements `Clone` (cloning `init`, `state`, `events`, and `outputs`; fresh `spare: None` / `offered: Vec::new()`) so tests can branch mid-schedule (`handover.rs`).
   - `Walk::step(&mut self, event: M::Event) -> Result<&M, WalkError<M>>` (where `M::Event: PartialEq`):
     - On first use, checks `self.init.invariant()` (returning `WalkError::Violation` with a 0-step `Trace` if broken, matching `Checker::check`).
     - Checks `self.state.events(&mut self.offered)` contains `&event`; if absent, leaves `self.state` unchanged and returns `WalkError::Disabled` (reporting `NotOffered` with step index, event, and offered list in `Display`).
     - Calls `step::Taken::new(&self.state, &event, &mut self.spare, Some(&mut self.outputs))` (preserving the panic on impure refusal after `mutate`/`replace`/`rule`/`require`/`emit`, and capturing `Step::emit` outputs).
     - On `Err(Disabled)`, leaves `self.state` unchanged and returns `WalkError::Disabled` (reporting `Refused` with step index and event).
     - On `Ok(taken)`, checks `taken.check(&self.state, &event)` (`Step::rule`/`Step::require` first, then `Machine::transition`), then `next.invariant()` — exact `Checker::check` precedence.
     - On broken rule, leaves `self.state` unchanged (transactional rollback) and returns `WalkError::Violation(Box<Violation<Trace<M>>>)` whose `Trace` holds `init` + `events_so_far + [event]` (so `Display` and `replay()` reproduce the exact failing step, state, and outputs).
     - On pass, commits `next` into `self.state` (swapping with `spare`), pushes `event` into `self.events`, and returns `Ok(&self.state)`.
   - `Walk::run<I>(&mut self, events: I) -> Result<&M, WalkError<M>>` where `I: IntoIterator<Item = M::Event>, M::Event: PartialEq`: checks `init.invariant()` even on an empty schedule, clears `self.outputs` once up front, steps through every event appending outputs across the batch, and stops on the first `WalkError`. (If a later step in `run` fails, `self.state` stays at the last passing step before the failure, and the error carries the failing step index / full `Trace`.)
   - Accessors: `state(&self) -> &M`, `into_state(self) -> M`, `outputs(&self) -> &[String]` (outputs of the last `step` or `run` call, in emission order), `taken(&self) -> usize`, `trace(&self) -> Trace<M>`, `into_trace(self) -> Trace<M>` (always valid-by-construction, so `Trace::replay()` never panics on user schedules).
   - `Walk::check_quiet(&mut self) -> Result<(), WalkError<M>>`: verifies `init.invariant()` if unchecked, checks that every event offered by `self.state.events(...)` is refused by `step()` (otherwise returns a clear non-quiet error), and checks `self.state.quiet()` (returning `WalkError::Violation` on failure).
   - `#[non_exhaustive] pub enum WalkError<M: Machine>` with boxed payloads (matching PR #75's `Error<P>` size discipline): `Disabled(Box<...>)` (or `Refused`/`NotOffered` detail + accessors for step index, event, and reason) and `Violation(Box<Violation<Trace<M>>>)` (plus `NotQuiet` if `check_quiet` fails on an enabled state), implementing `Display`, `Debug` (delegating to `Display`), and `std::error::Error`.
   - Keep `Trace` constructed only by `klaw` (no unchecked `Trace::new`).
2. **Docs & crate surface (`src/lib.rs`, `src/step.rs`)**:
   - Give every new export a single plain doc line and doctests covering fixed-schedule walking, refusal assertions, rule failure reporting, branching, and `into_trace`.
   - Update `src/step.rs` and `Machine::step` docs to point tests at `klaw::walk` (keeping the inherent-method guidance for sharing logic with production code or typed output assertions).
3. **Verification**:
   - **Differential oracle tests**: against random state machines (covering `events()` filtering, `step()` refusals, stuttering no-op steps, `Step::require`/`Step::rule`, `transition`, `invariant`, `quiet`, and `Step::emit`), assert that:
     - Every valid trace from `Checker::find` / `Checker::check` succeeds in `Walk` with identical final state and outputs to `Replay`.
     - Every `Violation` from `Checker::check` fails in `Walk` at the exact same step index, rule name, and `Display` output.
     - Every event outside the oracle's enabled edge set at any reachable state (whether omitted by `events()` or refused by `step()`) returns `Disabled` and leaves `walk.state()` unchanged.
   - **Regression tests** covering all four `moq` call-site patterns plus downstream refusal testing: ordered multi-step schedule; filter-in-`events()` refusal; filter-in-`step()` refusal leaving state unchanged for subsequent steps; impure refusal panicking; broken `init.invariant()`, `Step::require`, `Step::rule`, `transition`, and `invariant` precedence and offending step index/event reporting; mid-schedule `.clone()` branching; batch output accumulation across `run`; `check_quiet`; and `into_trace().replay().finish() == walk.state()`.
   - Run `just ci` (`cargo test --doc`, clippy, examples, tests).

Public API: additive (`klaw::walk`, `klaw::Walk`, `klaw::WalkError`); `Step::emit` and `Machine::Event` bounds are unchanged. Wire: none.

## Closes

- [#81](https://github.com/kixel-ai/klaw/issues/81)
