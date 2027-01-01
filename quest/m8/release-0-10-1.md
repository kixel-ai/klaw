# [S] Release klaw 0.10.1

## Goal

Cut, verify, and publish `klaw 0.10.1` once the `m0` soundness, concurrency, and correctness bug fixes land so downstream `moq-dev/moq` ([moq-dev/moq#14949](https://github.com/moq-dev/moq/issues/14949)) adopts the fixed `0.10.x` patch release without waiting for `0.11.0`.

## Plan

- Decided 2026-12-31 (orchestrator, `/quest-plan`): ✅ **Cut a `0.10.1` patch release after `m0` lands, gated on explicit maintainer approval before publishing** — gets the `Histories::key`, `Refinement`, `search`/`parallel`/`Walk`, liveness, and `audit()` soundness fixes to `moq-dev/moq` under the `0.10.x` non-breaking freeze while respecting the irreversible-op rule for crates.io publishes (rejected: hold `m0` fixes unpublished until `0.11.0`).
- Decided 2026-12-31 (maintainer, `/quest-run`): ✅ **Publish `0.10.1` to crates.io once every `m0` fix is merged and CI, `site-check`, the TLC oracle, and Miri pass** — users and `moq-dev/moq` get the soundness fixes soonest; the approval covers merging the version bump, the resulting publish and `klaw.kixel.me` deploy, and the availability comment on `moq-dev/moq#14949` (rejected: wait for the `m8` quests; prepare the release but hold the publish).
- Verify all `m0` fix quests are merged into `main` and `nix develop --command quest gate just ci`, `just site-check`, `just site-browser-check`, `just tlc-oracle`, `just miri`, `just fuzz-smoke`, and `just tsan` (Linux `x86_64`) pass on that merged tree, then `just site-check` and `just site-browser-check` on the version-bump PR's head, before the bump merges: the publish cannot be undone, and `release.yml` runs the browser check only after it.
- Bump `version` to `0.10.1` in `Cargo.toml`, `Cargo.lock`, and `site/wasm/Cargo.lock` (keep `eval/cold-start/tasks/*/starter/Cargo.toml` on `"0.10"`).
- Write a crisp `## [0.10.1]` section in `CHANGELOG.md` covering every `m0` bug fix, explicitly noting that (a) depth-≥1 abstract invariant failures in `Refinement` now report `ViolationKind::Invariant` (matching depth 0), (b) when a step simultaneously breaks `concrete_next.invariant()` and has no matching abstract step, `RefinementStep` (`StepRule`) is now reported before `ConcreteInvariant` (`Invariant`), and (c) contradictory `.audit().key(...).assume_sound()` / `.audit_merges()` chains panic instead of silently dropping `.audit()`.
- Let `.github/workflows/release.yml` publish `0.10.1` and deploy `klaw.kixel.me` on merge, confirm live Chromium readback passes, and comment on [moq-dev/moq#14949](https://github.com/moq-dev/moq/issues/14949) noting `0.10.1` is available.

## Hosts

- linux - `just tsan` requires Linux
- x86_64 - `just tsan` requires x86_64
