# klaw questline

## Goal

Keep `klaw` a fast, sound, zero-config exhaustive model checker for pure Rust state machines, checking safety invariants, transition rules, deadlocks, witnesses, and liveness under weak and strong fairness on production Rust code.

## Plan

- **m0** holds urgent fixes, soundness bugs, and release blockers.
- **m1** trims speculative surfaces (`rattle/`, `klaw-trace`/`klaw-cli`, obsolete `bench/` harnesses), decouples `site/` from the core gate, and fixes the parallel `on_progress` panic trap.
- **m2** cuts `0.8.0` and holds post-release work grounded in real-world Rust validation.
