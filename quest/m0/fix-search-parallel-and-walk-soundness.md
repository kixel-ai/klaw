# [M] Fix serial-vs-parallel break, Restart::Trace, Walk::take unwind leak, and panic-replay bugs

## Goal

Fix the deterministic serial-vs-parallel divergence after violations in `src/search.rs`, the `Restart::Trace` progress/replay bugs in `src/parallel.rs`, the `Walk::take` panic output leak in `src/walk.rs`, the unbounded serial panic replay and `2^32` blame misattribution in `src/search.rs`, and the 32-bit `Hook::due` overflow in `src/progress.rs`.

## Plan

- Decided 2026-12-31 (orchestrator, `/quest-plan`): ✅ **Scope `m0` to real correctness/contract bugs (`break`, `Restart::Trace`, panic-replay cap, `2^32` blame, parallel `goal.edge` past `Stop::Past`, `Walk::take` leak, `Hook::due` 32-bit overflow) and drop/defer unreachable `u32` guards and cosmetic `Seen::observe` cleanup** — keeps the `m0` fix tight, testable, and focused on real failures (rejected: bundle unreachable `2^32`-events-per-state `source_refs` guards into `m0`).
- **Fix serial `continue` vs `break` (`src/search.rs:675-679, 742-750`):**
  - Change both `continue;` statements after `deeper = Some(...)` (on step/transition rule and invariant violations) to `break;`, matching `src/parallel.rs:1050` and `src/progress/test.rs:106-109`. Deliberately update any unit/integration tests whose `Stats.generated`/`Stats.refused` assertions depended on stepping trailing events after a violation.
- **Fix `Walk::take` unwind and refusal leak (`src/walk.rs:226-254`):**
  - Guard `self.outputs.truncate(emitted)` with a drop guard (defused only on `Ok`) so panics inside `step`, `transition`, or `invariant` (when caught via `catch_unwind`) and `Err(Disabled)` never leave emitted outputs behind.
- **Fix `Restart::Trace` `Progress` / `SearchPhase::Replay` contract (`src/parallel.rs:221-242, 345-356`):**
  - Ensure `SearchPhase::Replay` is not emitted with stale pre-turn `Stats` from an interrupted `Bare` turn and is not emitted prematurely before Pass 2 confirms the verdict was not raced by an earlier panic (and pass `(!goal.empty()).then(...)` on serial fallback at `src/parallel.rs:253`).
- **Fix parallel `goal.edge` past `Stop::Past` (`src/parallel.rs:601, 1042`):**
  - Avoid invoking `Fair::fairness` / `Property::steps_settle` on already-visited edges after `max_depth` has been exceeded on the same level, matching `src/search.rs:676-680`.
- **Fix serial panic replay & blame bugs (`src/search.rs:166-180, 703-741`):**
  - Cap serial `Run::check` panic replay with `ReplayLimit` (matching `src/parallel.rs:146-152`) so a non-deterministic panic cannot search indefinitely until OOM.
  - Ensure internal `panic!("more than 2^32 states")` / `panic!("more than 2^32 events")` panics are not misattributed to `` `Hash` or `Eq` `` or user key closures by `Run::blame`.
- **Fix `Hook::due` 32-bit / `wasm32` overflow (`src/progress.rs:77`):**
  - Check `self.is_set()` before computing the next multiple and use `.saturating_add(1)` so `count` near `usize::MAX` on 32-bit / `wasm32` targets cannot panic or wrap to `0`.
- **Verification:** Add targeted regression tests for (a) transition/invariant violation on event 0 + panicking `step` on event 1 comparing serial vs parallel, (b) `Walk::take` panic leaving `outputs()` unchanged after `catch_unwind`, (c) `parallel().on_progress(...)` `Restart::Trace` stats consistency and panic-vs-violation ordering, (d) non-deterministic panic replay stopping at the panic depth in serial `check()`, and (e) `Hook::due` near `usize::MAX`. Run paired `bench/compare` throughput + peak RSS checks per `AGENTS.md`, `nix develop --command quest gate just ci`, `just miri`, and `just tsan`.

## Hosts

- linux - `just tsan` and Linux `VmHWM` peak RSS checks require Linux
- x86_64 - `just tsan` requires x86_64

## Required

- [/quest/m0/fail-closed-miri-tsan-filters.md](/quest/m0/fail-closed-miri-tsan-filters.md) - ensures Miri and TSan filters fail closed before relying on them

## Related

- [/quest/m8/release-0-10-1.md](/quest/m8/release-0-10-1.md) - ships these fixes in `0.10.1`
