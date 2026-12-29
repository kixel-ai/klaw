# klaw questline

## Goal

Keep `klaw` a fast, sound, zero-config exhaustive model checker for shipped Rust — pure state machines (`Machine`, `Fair`), bounded non-`Clone` histories (`History`), std-only async futures (`Tasks`), safety/deadlock/witnesses, graph properties, refinement checking, and weak/strong fairness liveness — backed by mechanical gates, differential/concurrency oracles, and formally verified core algorithms.

## Plan

- **m0** holds urgent fixes, soundness bugs, concurrency/CI bottlenecks, and release blockers.
- **m1** trimmed speculative surfaces (`klaw-trace`/`klaw-cli`, obsolete `bench/` harnesses), decoupled `site/` from the core gate, and fixed the parallel `on_progress` panic trap (remaining manual playground check retired into `m5`'s automated site deploy & browser suite).
- **m2** holds non-breaking `0.8.x` engine, visited-table, audit, and additive symmetry-property improvements.
- **m3** batched breaking `0.9.0` API and anti-misuse cleanups (consuming `Step -> Transition` + `Machine: Debug`/`Event: Eq`, non-vacuous conditional `Property` checks, compile-time reduction/fingerprint audit gating, incremental `History` + `walk_history`, heterogeneous `Tasks`, unified `Report`, compile-time builder safety) and shipped `0.9.0`.
- **m4** hardens the `History` engine and differential test suite from [PR #208](https://github.com/kixel-ai/klaw/pull/208), polishes the `Checker` builder (`with_properties`, `klaw::builder`, immediate duplicate-name panics, docs) and `Tasks` cancel-offer signatures from [PR #213](https://github.com/kixel-ai/klaw/pull/213) / [PR #204](https://github.com/kixel-ai/klaw/pull/204), and cuts `0.10.0` before downstream `moq-dev/moq` migrates off `0.7.0`.
- **m5** recovers parallel liveness throughput/memory after [PR #209](https://github.com/kixel-ai/klaw/pull/209), refreshes x86-64 benchmark baselines, hardens mechanical CI gates (`unsafe_code`, `hashbrown`-only deps, path-scoped `eval-check`/`tlc-oracle`, Miri/TSan/Crew verification, fixed TLC quotient & fuzz oracles, allocation/RSS regression gates), prunes doc version archaeology, and automates `klaw.kixel.me` deploy and cross-browser verification.
- **m6** builds the next verification & scale frontier: first-class refinement checking, audited `History` state-key deduplication and sleep-set POR, permutation-annotated symmetric liveness, Lean 4 formal proofs of `klaw`'s core algorithms (`proofs/`), and live multi-crate cold-start agent evaluations.
