# [M] Mechanize WF/SF fair-SCC splitting and shortest-stem lasso proofs in Lean 4

## Goal

Extend `proofs/` in Lean 4 to machine-prove soundness and completeness of `klaw`'s core weak/strong fairness liveness algorithms — fair-SCC peeling & recursive strong-fairness splitting (`src/liveness/fair.rs`), shortest-stem fair lasso construction (`src/liveness/lasso.rs`) for `eventually`, `settles`, `leads_to`, and `steps_settle`, and quotient preservation under overlapping WF/SF classes — cross-checked against `klaw` on exported random graphs.

## Hosts

- linux - Lean/Lake CI builds run on Linux
- nix - isolated Lean/Lake toolchain via `nix shell` (never run Lean on fedora)

## Plan

- Decided 2026-12-29 (maintainer, `/quest-plan`): ✅ **Formally prove `klaw`'s WF/SF fair-SCC splitting, shortest-stem lasso construction, and quotient preservation in `proofs/` with executable parity against `klaw`** — closes the soundness gap between testing 160 small graphs against TLC and mathematically proving the liveness decision procedure for all finite graphs and overlapping WF/SF classes (rejected: leave liveness verified solely by random-graph tests).
- Formalize infinite paths, overlapping WF/SF fairness, and fair lassos (`proofs/Klaw/Fairness.lean`):
  - Define finite-graph infinite runs, stutter-free enabledness of weak and strong fairness classes (allowing arbitrary overlap between WF and SF classes on a single step), and temporal satisfaction for `eventually`, `settles`, `leads_to`, and `steps_settle`.
- Prove fair-SCC peeling & recursive SF-splitting (`proofs/Klaw/FairScc.lean`):
  - Formalize the DAG peeling (`alone` / in-degree zero removal) and Tarjan-SCC + starved-SF-state removal loop matching `src/liveness/fair.rs`.
  - Prove **completeness**: every fair infinite run eventually stays inside a fair SCC (no fair behavior is lost by peeling or splitting).
  - Prove **soundness**: every surviving fair SCC admits a concrete finite cycle that visits every state in the SCC and discharges every WF and SF obligation enabled on it.
- Prove shortest-stem lasso construction & quotient preservation (`proofs/Klaw/Lasso.lean`):
  - Prove that BFS shortest reachability to violating fair SCCs produces a sound fair lasso with minimal stem length for each of `eventually`, `settles`, `leads_to`, and `steps_settle` (matching `src/liveness/lasso.rs`).
  - Prove that quotient bisimulation preserving fairness class sets preserves all four liveness verdicts.
  - Verify zero `sorry` and clean axiom footprint in `just proofs`.
- Executable Rust-to-Lean parity:
  - Run Lean's verified executable fair-liveness decision procedure over exported random graphs with overlapping WF/SF classes (reusing `tests/common/tlc.rs` seeds) and assert 100% agreement with `klaw` in `just proofs` / nightly CI.
- Verify with `just proofs` and `nix develop --command quest gate just ci`.

## Required

- [/quest/m6/lean-core-proofs-scaffold-and-graph-properties.md](/quest/m6/lean-core-proofs-scaffold-and-graph-properties.md) - establishes the `proofs/` Lean 4 / Lake workspace, graph definitions, and CI job
