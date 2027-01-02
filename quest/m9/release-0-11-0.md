# [S] Release klaw 0.11.0

## Hosts

- linux - `just site-browser-check` and Linux `bench/compare` verification require Linux

## Goal

Cut `klaw 0.11.0` once `moq-dev/moq#14949` merges and the `m9` breaking changes (always-128-bit matching from PR `#282`, typestate tightening, and deeper auditing) are on `main`: bump crate/starter/site versions, date `CHANGELOG.md`, verify the post-`#282` benchmark baseline and published charts are fresh, verify site/browser/eval/manifest gates, and trigger crates.io + `klaw.kixel.me` release.

## Plan

- Decided 2027-01-01 (maintainer, `/quest-plan`): ✅ **Track the `0.11.0` release as its own gated quest waiting on `moq-dev/moq#14949`, while keeping `bench/compare/run.py`'s `BASE` re-pin ungated immediately after PR `#282`** — keeps breaking `0.11.0` engine and typestate work unblocked on `main` and prevents `bench-regress` from comparing a 128-bit head against an exact-matching baseline while waiting on `moq` (rejected: blocking all `m9` landings on `moq-dev/moq#14949`; holding the `BASE` re-pin until `0.11.0` releases; publishing `0.11.0` immediately without waiting for `moq-dev/moq`).
- **Pre-release checklist:**
  - Verify `moq-dev/moq#14949` is merged (`Cargo.toml` on `moq-dev/moq` `main` depends on `klaw = "0.10"` or `#14949` closed as `COMPLETED` with a merged PR).
  - Verify PR `#282` (`always-128-bit`) and all required pre-`0.11.0` quests have landed on `main`, and verify `bench/compare/run.py`'s `BASE` (already re-pinned past PR `#282` in PR `#312`) reflects recovered post-`Prefix`-fix throughput before cutting `0.11.0`.
  - Refresh `bench/compare/results.csv`, `bench/compare/scaling.csv`, and `assets/charts/*.svg` if benchmark measurements changed materially, updating `COMMIT`/`KLAW` metadata cleanly.
  - Land any benchmark or chart updates before the version bump. Get a complete green Nightly on `main` covering those changes and all Rust changes before landing the release PR.
- **Version bump and release hygiene (per `CONTRIBUTING.md`):**
  - Bump `Cargo.toml` and `Cargo.lock` to `0.11.0`, date `## [0.11.0]` in `CHANGELOG.md` with a 1–2 sentence summary, and update `llms.txt` (`klaw@0.11`), `eval/cold-start/tasks/*/starter/Cargo.toml`, and `site/wasm/Cargo.lock` (`cargo update --manifest-path site/wasm/Cargo.toml --workspace`).
  - Run `just fix`, `nix develop --command quest gate just ci`, `just site-check`, and `just site-browser-check`.
  - After release lands on `main`, confirm `.github/workflows/release.yml` publishes `0.11.0` to crates.io, signs provenance, tags `v0.11.0`, and deploys `klaw.kixel.me`.
  - File a follow-up issue in `moq-dev/moq` for upgrading to `klaw 0.11.0` (removing `.fingerprint()` calls and adopting any tightened typestates).

## Waiting

- moq-dev/moq: merge `moq-dev/moq`'s upgrade to `klaw 0.10.x` ([moq-dev/moq#14949](https://github.com/moq-dev/moq/issues/14949)) before publishing `0.11.0` to crates.io; verify `Cargo.toml` on `moq-dev/moq` `main` depends on `klaw = "0.10"` or `#14949` has `stateReason == COMPLETED` with a merged PR

## Required

- [fix-history-capped-soundness-and-concurrency.md](/quest/m0/fix-history-capped-soundness-and-concurrency.md) - fixes the critical keyed-`History` `max_histories` soundness bug before publishing `0.11.0`
- [simplify-prefix-guard-and-fix-parallel-limits.md](/quest/m0/simplify-prefix-guard-and-fix-parallel-limits.md) - recovers PR `#308`'s `Prefix` throughput regression and fixes its deep-replay panic-blame/latency cliff while preserving `SPLIT` coverage before `0.11.0`
- [clean-up-refinement-step-and-typestate-surface.md](/quest/m9/clean-up-refinement-step-and-typestate-surface.md) - locks `0.11.0`'s breaking `Refinement` `ViolationKind::Transition` and `CanMapEvent` public surface before release

## Related

- [fix-bench-regress-rss-measurement-noise.md](/quest/m8/fix-bench-regress-rss-measurement-noise.md) - fixes `#303` and bench harness defects
