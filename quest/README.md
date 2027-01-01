# klaw questline

## Goal

Keep `klaw` a fast, sound, zero-config exhaustive model checker for shipped Rust — pure state machines (`Machine`, `Fair`), bounded non-`Clone` histories (`History`), std-only async futures (`Tasks`), safety/deadlock/witnesses, graph properties, refinement checking, and weak/strong fairness liveness — backed by mechanical gates, differential/concurrency oracles, Miri/TSan, and property fuzzing.

## Plan

Active release constraint: pause publishing breaking `0.11.0` releases to crates.io (`Cargo.toml` version bump) until `moq-dev/moq` merges its upgrade to `0.10.x` ([moq-dev/moq#14949](https://github.com/moq-dev/moq/issues/14949)). Breaking `0.11.0` engine and typestate work may land on `main` immediately; only `/quest/m9/release-0-11-0.md` waits on `moq-dev/moq#14949`. Once the first breaking `0.11.0` change lands on `main`, `0.10.x` patch releases from `main` stop (since `release.yml` runs `cargo-semver-checks` on `main`); if `moq-dev/moq#14949` ever hits a blocking `0.10.1` bug before merging, either lift the `0.11.0` gate and move `moq` directly to `0.11.0`, or publish a targeted `0.10.2` hotfix from a `v0.10.1`-based release branch (extending `release.yml` only if needed). Completed milestones `m1`–`m7` (`0.8.0`–`0.10.1`) live in `CHANGELOG.md` and git history.

- **m0** holds urgent fixes, soundness bugs, concurrency/CI bottlenecks, and release blockers.
- **m8** closes verification, benchmark-regression, mechanical-guard, CI/release, site WASM/browser, consumer skill/doc, and cold-start eval-grader gaps.
- **m9** holds `0.11.0` breaking architecture and anti-misuse work — always-128-bit matching, typestate tightening, deeper reduction and `Hash`-coverage auditing — and the gated `0.11.0` release.
- **m10** scales `klaw` toward hardware limits (100M–1B+ states in-RAM and out-of-core, parallel liveness throughput/RSS) and adds multi-initial-state inductive-invariant workflows for composing with unbounded provers (Lean, Verus, Kani).
