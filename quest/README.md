# klaw questline

## Goal

Keep `klaw` a fast, sound, zero-config exhaustive model checker for shipped Rust — pure state machines (`Machine`, `Fair`), bounded non-`Clone` histories (`History`), std-only async futures (`Tasks`), safety/deadlock/witnesses, graph properties, refinement checking, and weak/strong fairness liveness — backed by mechanical gates, differential/concurrency oracles, Miri/TSan, and property fuzzing.

## Plan

- **m0** holds urgent fixes, soundness bugs, concurrency/CI bottlenecks, and release blockers.
- **m1** trimmed speculative surfaces (`klaw-trace`/`klaw-cli`, obsolete `bench/` harnesses), decoupled `site/` from the core gate, and fixed the parallel `on_progress` panic trap (remaining manual playground check retired into `m5`'s automated site deploy & browser suite).
- **m2** holds non-breaking `0.8.x` engine, visited-table, audit, and additive symmetry-property improvements.
- **m3** batched breaking `0.9.0` API and anti-misuse cleanups (consuming `Step -> Transition` + `Machine: Debug`/`Event: Eq`, non-vacuous conditional `Property` checks, compile-time reduction/fingerprint audit gating, incremental `History` + `walk_history`, heterogeneous `Tasks`, unified `Report`, compile-time builder safety) and shipped `0.9.0`.
- **m4** hardens the `History` engine, `walk_history`/`HistoryStep` contracts, and differential test suite from [PR #208](https://github.com/kixel-ai/klaw/pull/208), polishes the `Checker` builder (`with_properties`, `klaw::builder`, immediate duplicate-name panics, version-archaeology cleanup, `.quotient(key).live()` global-fairness docs) and `Tasks` cancel-offer signatures from [PR #213](https://github.com/kixel-ai/klaw/pull/213) / [PR #204](https://github.com/kixel-ai/klaw/pull/204), and cuts `0.10.0` so downstream `moq-dev/moq` migrates straight from `0.7.0` to `0.10.0`. Pause further breaking public API releases after `0.10.0` until `moq-dev/moq` merges its upgrade to `0.10.0`.
- **m5** recovers parallel liveness throughput/memory after [PR #209](https://github.com/kixel-ai/klaw/pull/209), refreshes x86-64 benchmark baselines, hardens mechanical CI gates (`unsafe_code`, `hashbrown`-only deps, version/lockfile sync, path-scoped `eval-check`/`tlc-oracle`, Miri/TSan verification, fixed TLC quotient & `History`/`Tasks` oracles + fuzzing, allocation/RSS regression gates), and automates `klaw.kixel.me` release deployment with headless Chromium verification.
- **m6** builds the highest-pull verification & scale capabilities: first-class composable refinement checking, audited `History` state-key deduplication, and live multi-crate cold-start agent evaluations.
- **m7** hardens `0.10.x` without breaking the public API (preserving the breaking-API freeze until `moq-dev/moq#14949` merges): prunes the unrun scheduled `agent-eval` workflow and proxy, rewrites `Histories::key` internals to eliminate double-replay and `O(N²)` auditing, recovers the `0.10.0` exact 8-thread liveness RSS and `async-sem` `History` throughput regressions, trims `Refinement` hot-path/state overhead, and re-pins the nightly benchmark baseline once recovered.
