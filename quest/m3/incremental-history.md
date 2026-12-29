# [M] Replace History::replay with incremental init() + consuming step()

## Goal

Replace `History::replay(&self, history, cx)` with an incremental session API (`init(&self, cx)` and consuming `step(&self, state: Self::State, event: &Self::Event, cx: HistoryStep<'_, Self::State>) -> Transition`) plus a rule-checking `walk_history` cursor, so `klaw::history` advances live state in `O(1)` along single-offer chains and last branches without ever reusing a half-mutated `State` after refusal, checks `quiet()` without a second replay when no event is offered, eliminates `O(n²)` offer deduplication, and reuses `Crew` threads across levels.

## Plan

- ✅ **History API** (maintainer, 2026-12-28): Replace `History::replay` with `init() + step(&mut state, &event, cx)` as the single `History` trait (rejected: keep `replay` and add a second incremental trait; keep `replay` only).
- Decided 2026-12-29 (afk, /quest-afk): ✅ **Take `state: Self::State` by value with consuming `HistoryStep -> Transition` and replace raw `replay` helper with rule-checking `walk_history`** — Because `History::State` is neither `Clone` nor `Eq`, passing `&mut Self::State` to a fallible `step` re-introduces klaw 0.6's silent refusal-corruption bug if `step` mutates `state` before returning `Err(Disabled)` and the engine reuses `state` for another sibling or `quiet()`, while passing `&mut ReplayCx` keeps the runtime panic on refusing after breaking a rule (`src/history.rs:702`). Moving `state: Self::State` into `step` by value drops it on refusal so the engine can never reuse a half-mutated state, and consuming `HistoryStep<'_, Self::State> -> Transition` makes refusing after breaking a rule unrepresentable at compile time. Replacing the proposed raw `klaw::history::replay(model, events) -> Result<(H::State, ReplayCx), Disabled>` (which silently ignores `cx.broken()`, `invariant()`, `events()`, and `quiet()` if a test calls `.unwrap()`) with a rule-checking `klaw::walk_history(model)` cursor (`HistoryWalk`, mirroring `klaw::walk`) prevents vacuous history regression tests (rejected: keep `&mut Self::State` + `&mut ReplayCx -> Result<(), Disabled>` and rely on prose rules; ship a raw `replay()` helper that leaves rule checking to the caller).
- Design the new `History` trait in `src/history.rs`:
  - `type Event: Clone + Eq + fmt::Debug;`
  - `type State;` (replaces `Observation`; needs no `Clone`, `Eq`, or `Hash`).
  - `fn init(&self, cx: &mut Rules) -> Self::State;` — replace public `ReplayCx` (removed from crate root in `0.9.0`, since manual counterexample replay moves to `klaw::walk_history`) with `pub struct Rules` exposing only `require(&mut self, holds: bool, rule: &'static str)` and `rule(&mut self, result: Result<(), &'static str>)` (no public constructor); `init` checks initial rules on the empty history and never returns a refusal—making the "empty history disabled" panic unrepresentable at compile time.
  - `fn events(&self, history: &[Self::Event], state: &Self::State, out: &mut Vec<Self::Event>);`
  - `fn step(&self, state: Self::State, event: &Self::Event, cx: HistoryStep<'_, Self::State>) -> Transition;`
    - `HistoryStep<'a, S>` consumes `self`: `cx.refuse() -> Transition` (drops `state`), `cx.accept(state: S) -> Transition` (fast path when no step rules apply), and `cx.commit(state: S) -> (&'a S, HistoryCommit<'a>)` (stores `state` in the output slot and returns a shared borrow `&S` alongside `HistoryCommit` with `require`, `rule`, `done(self) -> Transition`, so step rules can inspect the committed state without move errors).
    - Reuses `pub struct Transition` with `/quest/m3/typed-machine-step.md` (whichever quest lands first defines `pub struct Transition(());`).
  - `fn invariant(&self, _state: &Self::State) -> Result<(), &'static str> { Ok(()) }`
  - `fn quiet(&self, _state: &Self::State) -> Result<(), &'static str> { Err("Deadlock") }`
  - Provide a rule-checking `klaw::walk_history(model)` (`HistoryWalk<H>`, mirroring `klaw::walk(init)`) with `.step(event)`, `.run(events)`, `.check_quiet()`, `.state()`, `.into_state()`, `.events()`, checking `init` rules + `invariant`, verifying each event is offered by `events()` and accepted by `step()`, and checking step rules and `invariant()` after every step. Because `H::State` is not `Clone` and `step` consumes it, `HistoryWalk` replays its accepted event prefix from `init` after any refusal, broken rule, or `.check_quiet()` probe so `.state()` and `.into_state()` remain valid at the last accepted prefix. `.check_quiet()` probes every offered event first (returning `NotQuiet` if any offered event is accepted) before running `History::quiet` on a clean state. Add compile-fail doctests proving refusing after `cx.commit(state)` fails to compile.
- Optimize `src/history.rs` and `src/history/threads.rs` to exploit incremental stepping safely:
  - Keep a live `State` when a parent offers 0 events (check `quiet(&state)` directly with zero second replay!) and move it into the final offered event in `O(1)` along single-offer chains or final branches where BFS ordering allows. Because `step` consumes `state`, if the final offer is refused and every prior offer was also refused, replay cleanly from `init` for `quiet()` rather than ever reading a mutated `State`.
  - Keep live `State` values strictly thread-local on the worker that created them—never transfer `State` across threads and add no `H::State: Send` bound (so non-`Send` states like `Tasks` continue working under `.threads(n)` / `.parallel()`); add a parallel regression test over a non-`Send` `State`.
  - Preserve full `.audit()` determinism checking (re-running `init` + `step` + `events` + rules/goals and comparing).
  - Replace `distinct()`'s `O(n²)` linear scan (`src/history.rs`) with hash/set dedup when `offers.len()` exceeds a small threshold (or linear for tiny lists).
  - Reuse `crate::parallel::crew::Crew` in `src/history/threads.rs` instead of spawning a fresh `thread::scope` pool on every BFS level / `POLL` batch.
- Update all examples (`examples/history.rs`, `examples/async_tasks.rs`), `bench/compare/models/async_sem.rs`, `site/wasm`, `eval/cold-start` tasks `04` and `05`, `README.md`, `llms.txt`, `skills/klaw/SKILL.md`, and unit/integration tests (`src/history/test.rs`, `tests/integration/history.rs`, `tests/integration/tasks.rs`).
- Verify with `nix develop --command quest gate just ci`, `just eval-check`, `just site-check`, and measure replay-count reduction and wall-time speedup on `async_sem` and `05-async-tasks`.

## Related

- [/quest/m3/typed-machine-step.md](/quest/m3/typed-machine-step.md) - shares the `Transition` proof token vocabulary with `Machine::step`
- [/quest/m3/tasks-heterogeneous-and-stale-wakes.md](/quest/m3/tasks-heterogeneous-and-stale-wakes.md) - pairs cleanly with incremental `History` for async future checking
- [/quest/m3/unified-report.md](/quest/m3/unified-report.md) - unifies `history::Report` with `klaw::Report`
- [/quest/m3/release-0-9-0.md](/quest/m3/release-0-9-0.md) - ships this breaking change in `0.9.0`
