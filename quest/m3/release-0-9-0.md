# [S] Release klaw 0.9.0

## Goal

Cut, verify, and publish `klaw 0.9.0` once all `m3` breaking API and `History`/`Tasks` rewrite quests have landed, refresh docs and playground assets, and file a downstream upgrade issue in `moq-dev/moq`.

## Plan

- Verify all `m3` quests are merged into `main`, `nix develop --command quest gate just ci` passes, `just eval-check` passes, and `just site-check` passes.
- Bump `version` to `0.9.0` in `Cargo.toml`, `site/wasm/Cargo.lock`, and `eval/cold-start/tasks/*/starter/Cargo.toml`.
- Write a crisp `## [0.9.0]` migration guide in `CHANGELOG.md` covering:
  - `Machine::step(&self, event: &Self::Event, cx: Step<'_, Self>) -> Transition` and `Machine: Debug` / `Machine::Event: Eq`
  - `History::init` + consuming `History::step` replacing `History::replay`, `Rules` replacing `ReplayCx`, and `klaw::walk_history` for counterexample regression tests
  - Non-vacuous conditional `Property` checks (`Error::Vacuous`, `.allow_vacuous()`) and unique property names
  - Compile-time audit gate on `.canonical()`, `.quotient()`, and `.fingerprint()` (`.audit*()` or `.assume_sound()`)
  - Heterogeneous `Tasks<'a>` with `TaskHandle<T>`, `stale_waker()`, and composable offer helpers
  - Unified `klaw::Report<P>` (removing `klaw::history::Report` and `'a`)
  - `.threads(usize)` and compile-time builder checks (`.cover*()+.find*()`, non-empty `.live()`/`.properties()`)
  - Parallel cross-thread tie-breaking relaxation and `.canonical().properties()` support from `m2`
- Re-run `bench/compare` on Linux if numbers changed materially from `m2` parallel liveness / visited-table work, and refresh `bench/compare/results.csv`, `scaling.csv`, and `assets/charts/*.svg` via `bench/charts.py`.
- Verify `llms.txt`, `skills/klaw/SKILL.md`, and `README.md` doctests and links, inspect `cargo package --list`, let `.github/workflows/release.yml` publish `0.9.0` on merge, redeploy `klaw.kixel.me` (`just deploy-site`), and open a follow-up upgrade issue on `moq-dev/moq` referencing [moq-dev/moq#14641](https://github.com/moq-dev/moq/issues/14641).

## Required

- [/quest/m3/typed-machine-step.md](/quest/m3/typed-machine-step.md) - ships in `0.9.0`
- [/quest/m3/non-vacuous-properties.md](/quest/m3/non-vacuous-properties.md) - ships in `0.9.0`
- [/quest/m3/compile-time-reduction-audit-gate.md](/quest/m3/compile-time-reduction-audit-gate.md) - ships in `0.9.0`
- [/quest/m3/incremental-history.md](/quest/m3/incremental-history.md) - ships in `0.9.0`
- [/quest/m3/tasks-heterogeneous-and-stale-wakes.md](/quest/m3/tasks-heterogeneous-and-stale-wakes.md) - ships in `0.9.0`
- [/quest/m3/unified-report.md](/quest/m3/unified-report.md) - ships in `0.9.0`
- [/quest/m3/checker-api-ergonomics.md](/quest/m3/checker-api-ergonomics.md) - ships in `0.9.0`

## Related

- [/quest/m2/parallel-liveness-single-pass.md](/quest/m2/parallel-liveness-single-pass.md) - benchmark updates to include if landed before `0.9.0`
- [/quest/m2/consolidate-visited-tables.md](/quest/m2/consolidate-visited-tables.md) - benchmark updates to include if landed before `0.9.0`
