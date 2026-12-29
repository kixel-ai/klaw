# [M] Flatten Machine::step(&Event), threads(usize), and compile-time builder safety

## Goal

Eliminate hot-loop `event.clone()` in `Machine::step`, remove `NonZeroUsize` ceremony from `.threads()`, and make compile-then-panic builder combinations (`.cover*().find*()` and empty `.live(&[])`/`.properties(&[])`) unrepresentable at compile time while keeping `Machine::transition`.

## Plan

- ✅ **Machine & Checker 0.9.0 cleanups** (maintainer, 2026-12-28): Take `&Self::Event` in `Machine::step`, accept `usize` in `.threads()`, and make `.cover*()+.find*()` and empty `.live()`/`.properties()` unrepresentable at compile time—keeping `Machine::transition` (rejected: remove `Machine::transition`; minimal break only).
- Change `Machine::step(&self, event: &Self::Event, cx: &mut Step<'_, Self>) -> Result<(), Disabled>` so `Taken::new` (`src/step.rs`) passes `&event` directly without cloning `Event` on every offered or refused step (only cloning events when recording traces/ends).
- Change `Checker::threads(self, n: usize)` and `Histories::threads(self, n: usize)` to take `usize` and panic loud with a clear message if `n == 0` (removing the `NonZeroUsize::new(n).unwrap()` cold-start `E0308` friction while preserving fail-loud semantics).
- Make `.cover*()` + `.find*()` unrepresentable at compile time:
  - Track goal presence with a type-state marker (e.g., `G = Uncovered` / `NoGoals` vs `Covered` / `WithGoals`, or expose `find*` only on the no-goals marker) so calling `.cover*().find*()` fails to compile (`E0599`) instead of panicking at runtime (`goalless()`). Apply the same pattern to `Histories`.
- Make empty `.live(&[])` and `.properties(&[])` unrepresentable at compile time and eliminate `Graph`→`Liveness` `.into()` friction:
  - Support registering properties cleanly on the builder (or taking a non-empty first property / builder `.property(...)` + `.live()` / `.properties()` gated on a `HasProperties` marker) so an empty property set cannot compile and mixed `Graph` + `Liveness` properties compose without manual `.into()`. Keep the public type signatures concise and readable in rustdoc and `llms.txt`.
- Deduplicate `Full` vs `Parallel` method boilerplate on `Checker` and `Histories` where trait bounds permit.
- Update all examples, `bench/compare/models/`, `site/wasm`, `eval/cold-start`, `README.md`, `llms.txt`, `skills/klaw/SKILL.md` (shrinking the builder rules matrix and pitfalls section), and unit/integration/compile-fail doctests.
- Verify with `nix develop --command quest gate just ci`, `just eval-check`, and `just site-check`.

## Related

- [/quest/m3/unified-report.md](/quest/m3/unified-report.md) - companion `0.9.0` public API cleanup
- [/quest/m3/release-0-9-0.md](/quest/m3/release-0-9-0.md) - ships this breaking change in `0.9.0`
