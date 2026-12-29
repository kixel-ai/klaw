# m3 — 0.9.0 API, anti-misuse, and History/Tasks rewrite

## Goal

Batch clean, breaking `0.9.0` public API and anti-misuse improvements—consuming `Machine::step` / `History::step` returning `Transition`, `Machine: Debug` / `Event: Eq`, non-vacuous conditional `Property` checks, compile-time audit gating for reductions/fingerprints, incremental `History` stepping with `walk_history`, heterogeneous stale-wake-detecting `Tasks`, unified `Report<P>`, and compile-time builder safety—then cut `klaw 0.9.0` cleanly.
