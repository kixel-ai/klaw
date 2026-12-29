# klaw questline

## Goal

Keep `klaw` a fast, sound, zero-config exhaustive model checker for pure Rust state machines, checking safety invariants, transition rules, deadlocks, witnesses, and liveness under weak and strong fairness on production Rust code.

## Plan

- **m0** holds urgent fixes, soundness bugs, concurrency/CI bottlenecks, and release blockers.
- **m1** trims speculative surfaces (`klaw-trace`/`klaw-cli`, obsolete `bench/` harnesses), decouples `site/` from the core gate, and fixes the parallel `on_progress` panic trap.
- **m2** holds non-breaking `0.8.x` engine, visited-table, audit, and additive symmetry-property improvements.
- **m3** batched breaking `0.9.0` API and anti-misuse cleanups (consuming `Step -> Transition` + `Machine: Debug`/`Event: Eq`, non-vacuous conditional `Property` checks, compile-time reduction/fingerprint audit gating, incremental `History` + `walk_history`, heterogeneous `Tasks`, unified `Report`, compile-time builder safety) and shipped `0.9.0`.
- **m4** hardens the `History` engine and differential test suite from [PR #208](https://github.com/kixel-ai/klaw/pull/208), polishes the `Checker` builder (`with_properties`, `klaw::builder`, immediate duplicate-name panics, docs) and `Tasks` cancel-offer signatures from [PR #213](https://github.com/kixel-ai/klaw/pull/213) / [PR #204](https://github.com/kixel-ai/klaw/pull/204), and cuts `0.10.0` before downstream `moq-dev/moq` migrates off `0.7.0`.
- **m5** holds non-breaking post-`0.10.0` parallel liveness performance/memory recovery after [PR #209](https://github.com/kixel-ai/klaw/pull/209) and the Linux x86-64 benchmark baseline refresh.
