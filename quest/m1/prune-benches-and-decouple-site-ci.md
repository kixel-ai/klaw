# [S] Prune obsolete benchmark suites and decouple site from the core CI gate

## Goal

Delete ~7,000 LOC of completed one-off investigation benchmarks (`bench/history-baseline/`, `bench/visited/`, `bench/state-matching/`, `bench/legacy.rs`) while keeping `bench/compare/` and `bench/charts.py` working intact, and move `[tests.site]` out of `tier = "gate"` so core `src/` PRs do not pay `site/wasm` lockfile and WASM build drag.

Non-goals: re-running TLC/Stateright benchmarks or redesigning `klaw.kixel.me`.

## Plan

Decided 2026-12-27 (maintainer): ✅ decouple `site/` from the core `just ci` gate and delete obsolete `bench/` harnesses while keeping `bench/compare/` (rejected: keeping `site/` in the gate, or keeping all historical `bench/` harnesses).

### Concrete changes

1. **Consolidate `bench/compare/` and delete obsolete harnesses**
   - Move `bench/state-matching/abp.rs` to `bench/compare/models/abp.rs` and `bench/state-matching/scaling.csv` to `bench/compare/scaling.csv`.
   - Extend `bench/compare/run.py` to also measure 2- and 4-thread scaling rows (so `bench/compare/scaling.csv` and `assets/charts/scaling-{dark,light}.svg` remain regenerable via `bench/charts.py` after `bench/state-matching/` is removed).
   - Update path references in `bench/compare/run.py`, `bench/compare/README.md`, `bench/charts.py`, and the stale `bench/state-matching/run.py` comment in `flake.nix`.
   - Remove the dead GitHub link to `bench/history-baseline/README.md#on-several-threads` in `src/history/threads.rs` rustdoc (keeping the inline measurement summary without a broken external link).
   - Delete `bench/history-baseline/`, `bench/visited/`, `bench/state-matching/`, and `bench/legacy.rs`.
   - Simplify `bench/check.py` to compile-check and test only `bench/compare/models/` (including `abp.rs`, `async_sem.rs`, and `send_credit.rs`), and update `[tests.bench-check]` paths in `quest.toml`.
   - Update `justfile`'s `bench` recipe to run `bench/compare/run.py` and verify `README.md` and rustdoc have no broken links into deleted `bench/` paths.
2. **Decouple `[tests.site]` from the PR merge gate**
   - Change `[tests.site]` in `quest.toml` from `tier = "gate"` to `tier = "nightly"` so site/WASM bitrot is still caught nightly without blocking core library PRs.
   - Add a `site-check` recipe to `justfile` (`quest test --all --only site`) and make `deploy-site` depend on `site-check` so deploys always run the full `site/wasm` tests, clippy, and build before uploading.
   - Update `CONTRIBUTING.md` to note that `just site-check` (and nightly CI) verifies `site/wasm`, and that Dependabot PRs touching `site/wasm` must run `just site-check` before landing.
3. **Verify**
   - Run `just ci` (confirming `bench-check` passes with only `bench/compare/models/` and `site` is not in the gate) and run `just site-check` directly to confirm the site check still passes.
