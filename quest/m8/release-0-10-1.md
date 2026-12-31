# [S] Release klaw 0.10.1

## Goal

Cut, verify, and publish `klaw 0.10.1` once the `m0` soundness, concurrency, and correctness bug fixes land so downstream `moq-dev/moq` ([moq-dev/moq#14949](https://github.com/moq-dev/moq/issues/14949)) adopts the fixed `0.10.x` patch release without waiting for `0.11.0`.

## Plan

- Decided 2026-12-31 (orchestrator, `/quest-plan`): ✅ **Cut a `0.10.1` patch release after `m0` lands, gated on explicit maintainer approval before publishing** — gets the `Histories::key`, `Refinement`, `search`/`parallel`/`Walk`, liveness, and `audit()` soundness fixes to `moq-dev/moq` under the `0.10.x` non-breaking freeze while respecting the irreversible-op rule for crates.io publishes (rejected: hold `m0` fixes unpublished until `0.11.0`).
- Verify all `m0` fix quests are merged into `main` and `nix develop --command quest gate just ci`, `just site-check`, `just tlc-oracle`, and `just miri` pass.
- Bump `version` to `0.10.1` in `Cargo.toml`, `Cargo.lock`, and `site/wasm/Cargo.lock` (keep `eval/cold-start/tasks/*/starter/Cargo.toml` on `"0.10"`).
- Write a crisp `## [0.10.1]` section in `CHANGELOG.md` covering every `m0` bug fix, explicitly noting that (a) depth-≥1 abstract invariant failures in `Refinement` now report `ViolationKind::Invariant` (matching depth 0), (b) when a step simultaneously breaks `concrete_next.invariant()` and has no matching abstract step, `RefinementStep` (`StepRule`) is now reported before `ConcreteInvariant` (`Invariant`), and (c) contradictory `.audit().key(...).assume_sound()` / `.audit_merges()` chains panic instead of silently dropping `.audit()`.
- Let `.github/workflows/release.yml` publish `0.10.1` and deploy `klaw.kixel.me` on merge, confirm live Chromium readback passes, and comment on [moq-dev/moq#14949](https://github.com/moq-dev/moq/issues/14949) noting `0.10.1` is available.

## Waiting

- Maintainer: Approve cutting and publishing `klaw 0.10.1` to crates.io once all `m0` fixes are merged
  - Publish `0.10.1` after `m0` lands (Recommended) - ships all `0.10.x` soundness fixes to `moq-dev/moq` and users immediately
  - Wait for `m8` verification/perf quests before cutting `0.10.1` - bundles liveness recall/stem optimizations into the same patch release

## Required

- [/quest/m0/fail-closed-miri-tsan-filters.md](/quest/m0/fail-closed-miri-tsan-filters.md) - ensures `just miri` and `just tsan` fail closed before release verification
- [/quest/m0/fix-history-key-bounds-and-audit.md](/quest/m0/fix-history-key-bounds-and-audit.md) - ships in `0.10.1`
- [/quest/m0/fix-refinement-soundness-and-stay.md](/quest/m0/fix-refinement-soundness-and-stay.md) - ships in `0.10.1`
- [/quest/m0/fix-search-parallel-and-walk-soundness.md](/quest/m0/fix-search-parallel-and-walk-soundness.md) - ships in `0.10.1`
- [/quest/m0/fix-liveness-threads-poison-and-determinism.md](/quest/m0/fix-liveness-threads-poison-and-determinism.md) - ships in `0.10.1`
- [/quest/m0/fix-audit-agreement-gaps.md](/quest/m0/fix-audit-agreement-gaps.md) - ships in `0.10.1`
