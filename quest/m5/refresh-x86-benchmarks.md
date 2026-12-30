# [S] Measure the post-0.10.0 parallel liveness optimizations on x86-64

## Goal

Replace the 0.9.0 baseline with Linux x86-64 measurements of the optimized parallel liveness engine after 0.10.0. The current measurements cover the plain fingerprint table and single-pass graph recording, but predate the follow-up optimizations.

## Hosts

- linux - `bench/compare/run.py` reads Linux `VmHWM` peak RSS
- x86_64 - matches the host documented in `bench/compare/README.md`

## Plan

- Follow the reproduction steps in `bench/compare/README.md` for five runs with TLC and Stateright and five scaling runs. Update the measured version in `bench/charts.py`, regenerate all six SVGs, and sync the tables and ratios in `README.md`, `src/lib.rs`, `bench/compare/README.md`, and `site/index.html`.
- Verify with `nix develop --command quest gate just ci` and `just site-check`.

## Required

- [/quest/m4/release-0-10-0.md](/quest/m4/release-0-10-0.md) - measure the released engine
- [/quest/m5/optimize-parallel-liveness-recording.md](/quest/m5/optimize-parallel-liveness-recording.md) - include the parallel recording optimizations
