# [S] Skip Stateright in nightly bench-regress and harden release/nightly workflows

## Hosts

- linux - `bench/compare` nightly regression harness runs on Linux

## Goal

Stop nightly `bench-regress` from compiling Stateright and its 58 transitive crates twice when zero Stateright cases are run, enable `mbx` caching on `bench-regress`, remove dead `bench/compare/quotient-roi.csv`, and close the site-deploy duplication, timeout, and telemetry gaps in `.github/workflows/release.yml` and `.github/workflows/nightly.yml`.

## Plan

- Decided 2027-01-01 (maintainer, `/quest-plan`): ✅ **Use `bench/compare/models/runner.rs`'s existing `Rival` abstraction to run klaw-only regression builds without Stateright and harden both workflows** — nightly `bench-regress` currently builds 59 Stateright crates twice uncached inside a 20-minute budget without running a single Stateright benchmark (rejected: keeping the double Stateright build or duplicating workflow steps further).
- **Eliminate Stateright from klaw-only `bench-regress` runs (`bench/compare/`, `quest.toml`):**
  - When `bench/compare/run.py` runs `regress()` (or any case set containing only `klaw-*` tools), build a klaw-only harness against `bench/compare/models/runner.rs` without pulling `stateright` or `bench/compare/Cargo.lock`'s 58 transitive crates, reserving Stateright compilation strictly for full cross-checker refresh runs.
  - Add `caches = ["mbx"]` to `[tests.bench-regress]` in `quest.toml`.
  - Delete dead `bench/compare/quotient-roi.csv` and any stale references to it in `bench/compare/README.md`.
- **Harden `.github/workflows/release.yml`:**
  - Keep `publish` Nix-free (trusting only the `rust-toolchain.toml`-pinned toolchain inside the `id-token: write` job, per `CONTRIBUTING.md`).
  - Deduplicate the 70+ shared lines between `deploy-site` and `deploy-site-manual` (keeping `--dry-run` parity and updating `GITHUB_STEP_SUMMARY` to reflect the real checked files), ensure `deploy-site-manual` checks out tooling from `main` or handles older tags safely, and handle post-publish recovery when `publish` succeeded on crates.io before a downstream job failed.
- **Harden `.github/workflows/nightly.yml`:**
  - Pin runner OS consistently (`ubuntu-24.04` matching `release.yml`), add an explicit `timeout-minutes` to the headless Chromium `site-browser-check` step, and run Chromium verification inside the reported task or before `Post to Kixel Quest` so telemetry never posts `--status failure` with an all-passing `quest-report`.
  - Keep the `rust` job fail-closed on x86_64 (derive its `--skip` flags from the dedicated matrix suites rather than switching to a fail-open allowlist, so any new `quest.toml` task still runs by default).
- **Verification:** Run `just fix`, `nix develop --command quest gate just ci` (including `actionlint` / `zizmor` and `bench-check`), and verify `bench/compare/test_regress.py` plus a dry/local `bench/compare/run.py` klaw-only build confirms Stateright is not compiled.
