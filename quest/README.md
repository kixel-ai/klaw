# klaw questline

## Goal

Keep `klaw` a fast, sound, zero-config exhaustive model checker for shipped Rust — pure state machines (`Machine`, `Fair`), bounded non-`Clone` histories (`History`), std-only async futures (`Tasks`), safety/deadlock/witnesses, graph properties, refinement checking, and weak/strong fairness liveness — backed by mechanical gates, differential/concurrency oracles, Miri/TSan, and property fuzzing.

## Plan

Active constraint: pause breaking public API releases on `0.10.x` until `moq-dev/moq` merges its upgrade to `0.10.x` ([moq-dev/moq#14949](https://github.com/moq-dev/moq/issues/14949)). Completed milestones `m1`–`m7` (`0.8.0`–`0.10.1`) live in `CHANGELOG.md` and git history.

- **m0** holds urgent fixes, soundness bugs, concurrency/CI bottlenecks, and release blockers.
- **m8** closes verification, mechanical-guard, CI/release, site WASM/browser, consumer skill/doc, and cold-start eval-grader gaps.
- **m9** holds post-`0.10.x` breaking anti-misuse typestate tightening (`0.11.0`) once the `moq-dev/moq` upgrade merges.
