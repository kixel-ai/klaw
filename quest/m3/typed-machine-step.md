# [M] Make Machine::step refusal-after-acting, fallthrough no-ops, and missing Debug/Eq bounds unrepresentable

## Goal

Replace `Machine::step(&self, event: Self::Event, cx: &mut Step<'_, Self>) -> Result<(), Disabled>` with a consuming `Step<'_, Self> -> Transition` signature taking `&Self::Event`, and tighten `Machine: Clone + Eq + Hash + fmt::Debug` and `Machine::Event: Clone + Eq + fmt::Debug`, eliminating four misuse classes at compile/audit time while removing hot-loop `event.clone()` and fallible-step `self.clone()`.

## Plan

- Decided 2026-12-29 (afk, /quest-afk): ✅ **Consuming `Step` + zero-sized `Transition` proof token** — Change `Machine::step` to `fn step(&self, event: &Self::Event, cx: Step<'_, Self>) -> Transition` where `Transition` is a non-`Copy`, non-`Clone`, `#[must_use]` zero-sized proof token with a private field constructible only by consuming `cx: Step<'_, Self>` or `Commit<'_>::done(self)`. This makes both compile-then-panic refusal after acting (`src/step.rs:106-119`, `SKILL.md` Pitfall #3) and silent deadlock-hiding fallthrough no-ops (`_ => {}` returning `Ok(())` without touching `cx`) unrepresentable at compile time, with zero explicit lifetime parameters on `impl Machine` (rejected: keep `&mut Step -> Result<(), Disabled>` with only `&Self::Event`, which preserves both runtime panics and accidental fallthrough no-ops; return `Result<Accepted, Disabled>`, which still lets a caller drop `Accepted` and return `Err(Disabled)` after mutating; add `*_with` method pairs on `Step`, violating the no-`_with_x`-shims rule).
- Decided 2026-12-29 (afk, /quest-afk): ✅ **Tighten `Machine: fmt::Debug` and `Machine::Event: Eq`** — Require `Machine: Clone + Eq + Hash + fmt::Debug` and `Machine::Event: Clone + Eq + fmt::Debug`, matching `History::Event`. Eliminates delayed opaque compile errors on `.unwrap()`, `?`, and `klaw::walk()` (`SKILL.md` Pitfall #2), replaces `Debug`-string event comparison (`Items(Vec<String>)` in `src/audit/determinism.rs:19`) with exact `Eq`, and fails loud in `.audit()` when `Machine::events` offers duplicate `==` events (rejected: keep `Debug`/`Eq` optional on `Machine`/`Event`, which preserves both the cold-start pitfall and lossy `Debug`-string determinism checks; deduplicate in the BFS hot loop, which adds per-state cost to million-state searches).
- Design `src/step.rs` around consuming `Step<'a, M>`, `Commit<'a>`, and `Transition`:
  - `pub struct Transition(());` (non-`Copy`, non-`Clone`, `#[must_use]`, private field, no lifetime).
  - `pub struct Commit<'a>` (`#[must_use]`, borrows the internal outcome slot disjointly from `spare`):
    - `pub fn require(&mut self, holds: bool, rule: &'static str)`
    - `pub fn rule(&mut self, result: Result<(), &'static str>)`
    - `pub fn emit<T: fmt::Debug>(&mut self, output: impl FnOnce() -> T)`
    - `pub fn done(self) -> Transition`
  - Methods consuming `Step<'a, M>`:
    - `pub fn refuse(self) -> Transition` — event cannot happen; zero clone.
    - `pub fn update(self, f: impl FnOnce(&mut M)) -> Transition` — clones `self` into `spare` via `clone_from`, runs `f`, accepts.
    - `pub fn try_update(self, f: impl FnOnce(&mut M) -> bool) -> Transition` — clones into `spare` via `clone_from`, accepts if `true`, cleanly discards `spare` and refuses if `false` (no panic, no extra `self.clone()` allocation for fallible production methods).
    - `pub fn mutate(self) -> (&'a mut M, Commit<'a>)` — clones into `spare` and returns disjoint `(&mut M, Commit)` with zero `DerefMut` method shadowing against `M`.
    - `pub fn try_mutate<R>(self, f: impl FnOnce(&mut M) -> Option<R>) -> Result<(&'a mut M, R, Commit<'a>), Transition>` — transactional try on `spare`; on `Some(r)` lets the caller inspect `r` and record rules/outputs via `Commit` before `.done()`, and on `None` returns a clean refusal `Transition`.
    - `pub fn replace(self, next: M) -> Commit<'a>` — sets `spare = Some(next)` and returns `Commit`.
    - `pub fn stay(self) -> Commit<'a>` — explicit opt-in for an enabled zero-clone stutter step (`accepted = true, dirty = false`); prevents accidental no-op acceptance while preserving TLA+ stutter semantics where explicitly requested.
  - Delete the runtime refuse-after-acting panic branch and `emitted: bool` tracking from `Taken::new` (`src/step.rs`), since safe Rust can no longer construct a refused `Transition` after acting. Keep `klaw::Disabled` exported for `Tasks` and `WalkError::Disabled`.
- Tighten `Machine` and `Machine::Event` bounds (`src/lib.rs`, `src/trace.rs`, `src/walk.rs`, `src/error.rs`, `src/audit/`):
  - `pub trait Machine: Clone + Eq + Hash + fmt::Debug { type Event: Clone + Eq + fmt::Debug; ... }`.
  - Simplify conditional `M: fmt::Debug` and `M::Event: PartialEq` / `Eq` bounds on `Trace<M>`, `TraceStep<M>`, `Walk<M>`, `Violation<Trace<M>>`, `Exceeded<Trace<M>>`, and `WalkError<M>`.
  - In `src/audit/determinism.rs`, compare repeated `Machine::events()` slices directly by `Eq` (`events == again`) instead of `Items(Vec<String>)` (keeping `Items` only for formatted `Step::emit` outputs), and assert that `Machine::events()` contains no duplicate equal events so double-offered transitions fail loud during `.audit()` with zero hot-loop cost in unaudited runs.
  - Include state `Debug` output alongside paths in `src/audit/agreement.rs` and `src/audit/determinism.rs` mismatch panics where helpful.
- Add compile-fail doctests proving:
  - Calling `cx.refuse()` after `cx.mutate()` / `cx.replace()` / `cx.stay()` fails to compile (`E0382`, use of moved value `cx`).
  - Falling through a `match` arm without choosing an action fails to compile (`E0308`, expected `Transition`, found `()`).
  - Dropping `Commit` without calling `.done()` cannot produce a `Transition`.
- Migrate all internal callers, examples, `bench/compare/models/`, `site/wasm`, `eval/cold-start`, `README.md`, `llms.txt`, `skills/klaw/SKILL.md` (removing the "Refusing after acting panics" and missing `Debug`/`PartialEq` pitfalls, and rewording the stutter pitfall to warn that `mutate`/`update`/`replace` leaving the state equal—or explicit `stay()`—still marks the state non-quiet in `check()` while `.live()` and `.properties()` drop stutters), and unit/integration tests (replacing `CloneOnlyMachine` in `tests/trace.rs` and updating `tests/integration/step.rs` and `tests/integration/walk.rs`).
- Verify with `nix develop --command quest gate just ci`, `just eval-check`, and `just site-check`.

## Related

- [/quest/m3/checker-api-ergonomics.md](/quest/m3/checker-api-ergonomics.md) - companion `0.9.0` builder safety cleanup (moved `Machine::step` out of that quest into this one)
- [/quest/m3/incremental-history.md](/quest/m3/incremental-history.md) - reuses `Transition` (whichever quest lands first defines `pub struct Transition`) for `History::step`
- [/quest/m3/release-0-9-0.md](/quest/m3/release-0-9-0.md) - ships this breaking change in `0.9.0`
