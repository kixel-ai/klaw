# [S] Release klaw 0.9.0

## Goal

Cut, verify, and publish `klaw 0.9.0` once all `m3` breaking API and `History`/`Tasks` rewrite quests have landed, refresh docs and playground assets, and file a downstream upgrade issue in `moq-dev/moq`.

## Plan

- Verify all `m3` quests are merged into `main`, `nix develop --command quest gate just ci` passes, `just eval-check` passes, and `just site-check` passes.
- Bump `version` to `0.9.0` in `Cargo.toml`, `site/wasm/Cargo.lock`, and `eval/cold-start/tasks/*/starter/Cargo.toml`.
- Write a crisp `## [0.9.0]` migration guide in `CHANGELOG.md` covering:
  - `History::init` + `History::step` replacing `History::replay`
  - Heterogeneous `Tasks<'a>` with `TaskHandle<T>`, `stale_waker()`, and composable offer helpers
  - Unified `klaw::Report<P>` (removing `klaw::history::Report` and `'a`)
  - `Machine::step(&self, event: &Self::Event, cx)`, `.threads(usize)`, and compile-time builder checks
  - Parallel cross-thread tie-breaking relaxation and `.canonical().properties()` support from `m2`
- Re-run `bench/compare` on Linux if numbers changed materially from `m2` parallel liveness / visited-table work, and refresh `bench/compare/results.csv`, `scaling.csv`, and `assets/charts/*.svg` via `bench/charts.py`.
- Verify `llms.txt`, `skills/klaw/SKILL.md`, and `README.md` doctests and links, inspect `cargo package --list`, let `.github/workflows/release.yml` publish `0.9.0` on merge, redeploy `klaw.kixel.me` (`just deploy-site`), and open a follow-up upgrade issue on `moq-dev/moq` referencing [moq-dev/moq#14641](https://github.com/moq-dev/moq/issues/14641).

## Required

- [/quest/m3/incremental-history.md](/quest/m3/incremental-history.md) - ships in `0.9.0`
- [/quest/m3/tasks-heterogeneous-and-stale-wakes.md](/quest/m3/tasks-heterogeneous-and-stale-wakes.md) - ships in `0.9.0`
- [/quest/m3/unified-report.md](/quest/m3/unified-report.md) - ships in `0.9.0`
- [/quest/m3/checker-api-ergonomics.md](/quest/m3/checker-api-ergonomics.md) - ships in `0.9.0`

## Related

- [/quest/m2/parallel-liveness-single-pass.md](/quest/m2/parallel-liveness-single-pass.md) - benchmark updates to include if landed before `0.9.0`
- [/quest/m2/consolidate-visited-tables.md](/quest/m2/consolidate-visited-tables.md) - benchmark updates to include if landed before `0.9.0`
