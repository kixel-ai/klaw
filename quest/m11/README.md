# m11 — Rattle 128-bit tables, parallel engine, 100M–1B+ scaling, and prover composition

## Goal

Move `klaw`'s remaining hot-path storage and concurrency (`src/hash*`, `src/matching*`, parallel BFS, parallel liveness) onto `m10`'s proven Rattle core once upstream `rattle` and `snek` prerequisites land, then close the long-term `VISION.md` scale and prover-composition gaps once in Rattle (and crates.io via `mir2rs`): 100M+ in-RAM states at ≤ 24 B/state, opt-in out-of-core BFS toward 1B+ states, scalable 8-thread parallel liveness without RSS bloat, and multi-initial-state inductive-invariant workflows.
