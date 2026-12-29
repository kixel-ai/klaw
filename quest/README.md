# klaw questline

## Goal

Keep `klaw` a fast, sound, zero-config exhaustive model checker for pure Rust state machines, checking safety invariants, transition rules, deadlocks, witnesses, and liveness under weak and strong fairness on production Rust code.

## Plan

- **m0** holds urgent fixes, soundness bugs, concurrency/CI bottlenecks, and release blockers.
- **m1** trims speculative surfaces (`klaw-trace`/`klaw-cli`, obsolete `bench/` harnesses), decouples `site/` from the core gate, and fixes the parallel `on_progress` panic trap.
- **m2** holds non-breaking `0.8.x` engine, visited-table, audit, and additive symmetry-property improvements.
- **m3** batches breaking `0.9.0` API and anti-misuse cleanups (consuming `Step -> Transition` + `Machine: Debug`/`Event: Eq`, non-vacuous conditional `Property` checks, compile-time reduction/fingerprint audit gating, incremental `History` + `walk_history`, heterogeneous `Tasks`, unified `Report`, compile-time builder safety) and cuts `0.9.0`.
