# [M] Flatten threads(usize) and compile-time builder safety

## Goal

Remove `NonZeroUsize` ceremony from `.threads()`, make compile-then-panic builder combinations (`.cover*().find*()` and empty `.live(&[])`/`.properties(&[])`) unrepresentable at compile time, eliminate `Graph`→`Liveness` `.into()` friction, and deduplicate `Full` vs `Parallel` builder methods while keeping `Machine::transition`.

## Plan

- ✅ **Machine & Checker 0.9.0 cleanups** (maintainer, 2026-12-28): Take `&Self::Event` in `Machine::step`, accept `usize` in `.threads()`, and make `.cover*()+.find*()` and empty `.live()`/`.properties()` unrepresentable at compile time—keeping `Machine::transition` (rejected: remove `Machine::transition`; minimal break only).
- Decided 2026-12-29 (afk, /quest-afk): ✅ **Split `Machine::step` migration into `/quest/m3/typed-machine-step.md`** — Move the `Machine::step(&self, &Self::Event, ...)` change into `/quest/m3/typed-machine-step.md` so `&Self::Event`, consuming `Step -> Transition`, and `Machine: Debug` / `Event: Eq` migrate every `impl Machine` once instead of twice, keeping this quest focused on `Checker`/`Histories` builder ergonomics and compile-time safety (rejected: land `&Self::Event` here first and churn every `impl Machine` a second time for consuming `Step`; combine all `Machine` + builder + audit-gate changes into one `[L]` quest).
- Change `Checker::threads(self, n: usize)` and `Histories::threads(self, n: usize)` to take `usize` and panic loud with a clear message if `n == 0` (removing the `NonZeroUsize::new(n).unwrap()` cold-start `E0308` friction while preserving fail-loud semantics).
- Make `.cover*()` + `.find*()` unrepresentable at compile time:
  - Track goal presence with a type-state marker (e.g., `G = Uncovered` / `NoGoals` vs `Covered` / `WithGoals`, or expose `find*` only on the no-goals marker) so calling `.cover*().find*()` fails to compile (`E0599`) instead of panicking at runtime (`goalless()`). Apply the same pattern to `Histories`.
- Make empty `.live(&[])` and `.properties(&[])` unrepresentable at compile time and eliminate `Graph`→`Liveness` `.into()` friction:
  - Support registering properties cleanly on the builder (or taking a non-empty first property / builder `.property(...)` + `.live()` / `.properties()` gated on a `HasProperties` marker) so an empty property set cannot compile and mixed `Graph` + `Liveness` properties compose without manual `.into()`. Keep the public type signatures concise and readable in rustdoc and `llms.txt`.
- Deduplicate `Full` vs `Parallel` method boilerplate on `Checker` and `Histories` where trait bounds permit.
- Update all examples, `bench/compare/models/`, `site/wasm`, `eval/cold-start`, `README.md`, `llms.txt`, `skills/klaw/SKILL.md` (shrinking the builder rules matrix and pitfalls section), and unit/integration/compile-fail doctests.
- Verify with `nix develop --command quest gate just ci`, `just eval-check`, and `just site-check`.

## Related

- [/quest/m3/typed-machine-step.md](/quest/m3/typed-machine-step.md) - owns `Machine::step(&Event, Step) -> Transition` and `Machine: Debug` / `Event: Eq`
- [/quest/m3/compile-time-reduction-audit-gate.md](/quest/m3/compile-time-reduction-audit-gate.md) - shares `Checker` marker parameter layout for reduction/fingerprint audit gating
- [/quest/m3/non-vacuous-properties.md](/quest/m3/non-vacuous-properties.md) - companion `0.9.0` property non-vacuity and duplicate-name hardening
- [/quest/m3/unified-report.md](/quest/m3/unified-report.md) - companion `0.9.0` public API cleanup
- [/quest/m3/release-0-9-0.md](/quest/m3/release-0-9-0.md) - ships this breaking change in `0.9.0`
