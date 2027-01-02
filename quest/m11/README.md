# m11 — Rattle 128-bit tables, parallel engine, out-of-core 1B+ scaling, and prover composition

## Goal

Move `klaw`'s remaining hot-path storage and concurrency (`src/hash*`, `m8`'s 128-bit visited tables, parallel BFS, parallel liveness) onto `m10`'s `#![never_panics]`-proved Rattle core once upstream `rattle` and `snek` prerequisites land, and ship opt-in out-of-core BFS toward 1B+ states and multi-initial-state inductive-invariant workflows.
