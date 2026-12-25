# [M] Refresh 0.7.0 head-to-head benchmarks and embed charts

## Goal

Replace the pre-rename `klaw 0.4.0` (`kla`) comparison numbers with reproducible, offline-capable `klaw 0.7.0` head-to-head benchmarks against `TLC` and `stateright` (covering Exact default, 128-bit `.fingerprint()`, single- and multi-threaded safety and liveness, plus an async `Tasks` cancel-safety case), eliminate the JVM-startup ambiguity in TLC timings, standardize binary memory units, and surface the regenerated charts in `README.md` and `klaw.kixel.me`.

Non-goals: optimizing `klaw`'s search engine further; building a continuous benchmark CI service.

## Plan

Settled design choices:

- **Wait for parallel `.live()` and `0.7.0` `Fair::fairness`**: ✅ Require `/quest/m1/engine-scaling/parallel-live.md` and `/quest/m1/v0.7/overlapping-fairness.md` so the comparison harness ports to the final `0.7.0` `Machine` + `Fair` APIs once and includes 8-thread `.live()` results (rejected: benchmarking `0.7` twice before and after parallel liveness).
- **Native `0.7` `Step::mutate()` & self-contained workloads**: ✅ Port `bench/compare/` off `bench/legacy.rs`'s clone-on-refusal wrapper to native `Machine` + `Step::mutate()` (verifying identical distinct state counts against `SendCredit.tla` and `abp.rs`) and vendor the pinned workload sources inside `bench/compare/` so anyone can reproduce offline without runtime `raw.githubusercontent.com` fetches (rejected: keeping `Legacy` clone-on-refusal, which misrepresents `0.7`'s refusal cost, and keeping network fetches inside the benchmark runner).
- **Transparent TLC timing & exact-by-default presentation**: ✅ Report both TLC wall-clock time (including JVM startup) and TLC's own internal search duration parsed from stdout, lead the `README.md` and `site/index.html` tables with `klaw` Exact default alongside `.fingerprint()` and `WF` liveness (where TLC's 63s run dwarfs JVM startup), and include collision-guarantee labels (`Exact Eq`, `128-bit`, `64-bit`) beside `stateright` (rejected: showing only opt-in `.fingerprint()` against JVM-startup-inclusive wall clock).

### Implementation

1. **Self-contained native `0.7.0` `bench/compare/` workloads (`bench/compare/`)**:
   - Port `SendCredit` and `abp` in `bench/compare/` directly to native `klaw 0.7` `Machine` (`Step::mutate()`) and sink `Fair::fairness`, removing the `Legacy` clone-on-refusal adapter from `bench/compare/main.rs` while asserting exact state-count parity (`41,622`, `296,373`, `10,969,374`, `810,000`).
   - Vendor the pinned `SendCredit.tla`, `.cfg` files, and Rust `send_credit` model locally under `bench/compare/models/` (preserving provenance commit hashes in `bench/compare/README.md`) so `bench/compare/run.py` runs offline with zero `urlopen` calls.
   - Add `klaw-live-8` (8-thread parallel `.live()`) and an async cancel-safety timing case (`async-sem`, using `klaw::history` + `klaw::Tasks` on the 3-task semaphore model) to `bench/compare/main.rs` and `run.py`.
2. **Dual TLC timing & consistent binary units (`bench/compare/run.py`, `bench/compare/README.md`, `bench/charts.py`)**:
   - Parse TLC's internal elapsed search duration from stdout alongside `perf_counter()` total wall clock and record both columns in `bench/compare/results.csv` (using `klaw-*` tool IDs rather than legacy `kla-*`).
   - Standardize memory units to `MiB` / `GiB` (`bytes / 1024^2`, `bytes / 1024^3`) across `bench/compare/README.md`, `bench/charts.py`, `README.md`, and `site/index.html`.
3. **Run benchmarks, regenerate charts, and surface in docs (`assets/charts/`, `bench/state-matching/`, `README.md`, `site/index.html`)**:
   - Run `nix develop --command nix shell nixpkgs#tlaplus --command quest gate python3 bench/compare/run.py --runs 3` on Linux and commit refreshed `bench/compare/results.csv` and `bench/compare/README.md` tables.
   - Re-measure `credit-four` multi-core scaling (`threads-1`, `threads-2`, `threads-4`, `threads-8` in both Exact and 128-bit modes) on the same Linux host via `bench/state-matching/run.py --case credit-four --checker threads-1 --checker threads-2 --checker threads-4 --checker threads-8 --runs 3`, writing refreshed `0.7.0` data for `bench/charts.py` (rather than reusing the superseded pre-batching Windows `parallel.csv`) and updating the chart subtitle from the old 1,024-shard locked-table wording to the current batched-lookup engine.
   - Update `bench/charts.py` to label `klaw 0.7`, show Exact default alongside 128-bit `.fingerprint()`, refresh the `vs-stateright` 8-thread caption from measured data, and regenerate all 6 SVGs (`vs-tlc`, `vs-stateright`, `scaling` in dark and light themes).
   - Update the benchmark sections of `README.md` and `site/index.html` with the refreshed `0.7.0` safety (Exact + 128-bit) and liveness (`WF`) comparisons plus `stateright` summary, and embed the dark/light `<picture>` SVG charts (including the previously orphaned `assets/charts/scaling-{dark,light}.svg`) in `README.md` and `bench/state-matching/README.md`.

### Verification

- Run `bench/compare/run.py --runs 3` end-to-end on Linux with no network access needed for workloads, verifying every tool matches exact expected state counts.
- Run `python3 bench/charts.py` and confirm clean SVG generation with consistent `MiB`/`GiB` labels and no `kla` or `klaw 0.4` remnants.
- Run `just ci` (`ruff`, `rustfmt`, `just site`, `quest-check`, tests).

Public API: none. Wire: none.

## Hosts

- linux - `bench/compare/run.py` measures Linux `VmHWM` and `wait4` `ru_maxrss`

## Required

- [Unlock .parallel().live() with parallel deterministic CSR construction](/quest/m1/engine-scaling/parallel-live.md) - includes 8-thread `.live()` in the refreshed comparison
- [Support overlapping and next-state fairness in Fair::fairness](/quest/m1/v0.7/overlapping-fairness.md) - ports `bench/compare/` to the final `0.7.0` `Fair::fairness` signature once

## Related

- [Document, polish, and release klaw 0.7.0](/quest/m1/v0.7/README.md) - benchmark numbers reflect the `0.7.0` release
- [Overhaul README first screen, positioning matrix, and structured rustdoc](/quest/m1/readme-positioning-and-rustdoc.md) - shares `README.md` positioning and proof sections
