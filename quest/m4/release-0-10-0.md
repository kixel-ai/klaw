# [S] Release klaw 0.10.0

## Goal

Cut, verify, and publish `klaw 0.10.0` once all `m4` History engine, builder API, and `Tasks` polish quests have landed, redeploy `klaw.kixel.me`, and file/update the downstream upgrade issue in `moq-dev/moq` so it migrates directly from `0.7.0` to `0.10.0`.

## Plan

- Decided 2026-12-29 (maintainer, `/quest-plan`): ✅ **Batch the approved `History`, builder, and `Tasks` fixes into `m4` for a quick `0.10.0` release after `0.9.0` merged in [PR #214](https://github.com/kixel-ai/klaw/pull/214)** — `moq-dev/moq#14641` is still on `0.7.0`, so cutting `0.10.0` immediately lets downstream migrate once directly to the polished API (rejected: split into `0.9.1` + `0.10.0`; drop the breaking builder/`Tasks` cleanups).
- Verify all `m4` quests are merged into `main`, `nix develop --command quest gate just ci` passes, `just eval-check` passes, `just site-check` passes, and `just tlc-oracle` passes.
- Bump `version` to `0.10.0` in `Cargo.toml`, `Cargo.lock`, `site/wasm/Cargo.lock`, and `eval/cold-start/tasks/*/starter/Cargo.toml` (`"0.10"`).
- Write a crisp `## [0.10.0]` section and migration note in `CHANGELOG.md` covering:
  - Builder type-state markers and traits moved from crate root to `klaw::builder` (`Full`, `Parallel`, `Identity`, `Symmetry`, `Quotient`, `Exact`/`Unaudited`/`Audited`/`Assumed`, `NoGoals`/`WithGoals`, `NoProperties`/`GraphProperties`/`LivenessProperties`/`MixedProperties`, and sealed traits)
  - `Checker::with_properties(props)` accepting `IntoIterator<Item: IntoProperty>` (`&[Property]`, `[p1, p2]`, `Vec<Property>`) and `Checker::property` accepting `Property` or `&Property`, panicking immediately on empty `with_properties` or duplicate property names
  - Simplified `Tasks::offer_with_cancels(max_cancels, out)`, `offer_into(map, out)`, and `offer_cancels_into(max_cancels, map, out)` counting cancelled tasks directly on `Tasks` with `out` consistently last
  - Unified compact `History` BFS engine, fixed `History` panic messages, unwind-safe `HistoryPool`, `HistoryWalkError: Clone + PartialEq + Eq`, `#[must_use]` on `HistoryCommit`, `HistoryWalk::taken`, and removal of false parallel `SearchPhase::Replay` progress ticks
- Verify `llms.txt`, `skills/klaw/SKILL.md`, and `README.md` doctests and links, inspect `cargo package --list`, let `.github/workflows/release.yml` publish `0.10.0` on merge, redeploy `klaw.kixel.me` (`just deploy-site`), and open or update the `moq-dev/moq` upgrade issue referencing [moq-dev/moq#14641](https://github.com/moq-dev/moq/issues/14641).

## Required

- [/quest/m4/fix-history-engine-and-tests.md](/quest/m4/fix-history-engine-and-tests.md) - unifies the History engine, fixes panic context and HistoryWalkError derives, and restores strict differential tests
- [/quest/m4/polish-builder-api-and-docs.md](/quest/m4/polish-builder-api-and-docs.md) - finalizes Checker property registration, klaw::builder markers, and docs
- [/quest/m4/simplify-tasks-cancel-offers.md](/quest/m4/simplify-tasks-cancel-offers.md) - finalizes Tasks offer helper signatures

## Related

- [/quest/m5/refresh-x86-benchmarks.md](/quest/m5/refresh-x86-benchmarks.md) - x86-64 benchmark refresh tracked after release
