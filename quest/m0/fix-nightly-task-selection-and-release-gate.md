# [S] Fix Nightly task selection, release gate soundness, and local cache/sanitizer guards

## Hosts

- linux - verifies `quest test --all ... --json`, `just miri-smoke`, `just tlc-oracle-fixtures`, `actionlint`, `zizmor`, and `manifests.py`

## Goal

Stop `nightly (rust)` from accidentally pulling Miri and running `miri-smoke` + `tlc-oracle-fixtures`, close the fail-open Nightly check and `package`/`recover` bugs in `release.yml` and `.github/scripts/release_check.py`, and fix local `justfile` / `quest.toml` / `flake.nix` / `manifests.py` sanitizer, cache, and lint gaps.

## Plan

- **1. Fix `nightly (rust)` task selection & `rattle-prove` setup (`.github/workflows/nightly.yml`, `.github/scripts/test_release_check.py`):**
  - In `.github/workflows/nightly.yml`, explicitly `--skip miri-smoke --skip tlc-oracle-fixtures` (`miri-smoke` is redundant with `miri` + `miri-2` and pulls `devShells.miri` into a 20-min job; `tlc-oracle-fixtures` is redundant with `fast`'s `tlc-oracle`).
  - Skip `setup-mbx` on `matrix.suite == 'rattle-prove'`, since `[tests.rattle-prove]` declares no `caches = ["mbx"]`.
  - Update `.github/scripts/test_release_check.py` to assert the exact task list selected by `quest test --all ... --json` for every `nightly.yml` matrix entry against `quest.toml`, preventing future task-graph drift.
- **2. Harden `.github/scripts/release_check.py` and `.github/workflows/release.yml` (`CONTRIBUTING.md`, preserving the zero-Nix / zero-OIDC trust boundaries):**
  - In `.github/scripts/release_check.py`, stop querying `status=success&per_page=1`: inspect the latest completed Nightly runs on `main` without hiding failures so a newer failed Nightly (e.g. a new RustSec CVE in `advisories` or a regression on the release commit) fails closed instead of falling back to an older green run, and enforce a freshness bound (e.g. 72 hours). Keep all Nightly matrix jobs required so the release gate is never loosened. Add unit tests in `test_release_check.py` covering newer-failed Nightly rejection and stale-run rejection.
  - In `.github/workflows/release.yml`:
    - Add `--no-verify` to `plan.recover` so recovery matches `publish` and never runs build scripts on runner Cargo.
    - Raise `timeout-minutes` on `package` (e.g. to `60`, matching `build-site`/Nightly headroom) **without** adding `setup-mbx` or `id-token: write`, so `package` stays strictly unprivileged with no OIDC token while running `setup-nix`, `cargo package --all-features`, `just eval-check tlc-oracle fuzz-smoke`, and `cargo-semver-checks`.
    - Run `just site-check` before `publish` (installing `quest` via the same `"Install quest"` step `build-site` uses, and keeping `build-site`'s 30-minute headroom) whenever `CHANGELOG.md`, `README.md`, `llms.txt`, or `skills/` changed since the verified Nightly (which `release_check.py` exempts), so a changelog/doc formatting error cannot publish to crates.io and then fail `build-site`/`deploy-site`.
    - Keep `publish` strictly free of Nix and build scripts (`--no-verify`), preserving `CONTRIBUTING.md`'s `# Releases` trust boundary.
  - Update `CONTRIBUTING.md`'s `# Releases` section to document the stricter latest-Nightly and freshness checks.
- **3. Fix local `justfile`, `quest.toml`, `flake.nix`, and `manifests.py` fail-open and cache-poisoning gaps (`justfile`, `quest.toml`, `flake.nix`, `CONTRIBUTING.md`, `.github/scripts/manifests.py`, `.github/scripts/test_manifests.py`, `tests/tlc_oracle.rs`):**
  - Remove the `eval-check` skip on `src/` changes in `justfile` (`verify` recipe) so `quest.toml`'s `[tests.eval-check].paths` and task cache govern selection, and update `CONTRIBUTING.md`'s `# Landing` table to match.
  - Fix `_miri smoke` in `justfile` so it does not `exit` before running `site/wasm`'s `unsafe` `abi::` tests on `i686-unknown-linux-gnu`; trigger `miri-smoke` in `just verify` when `justfile`, `flake.nix`, `flake.lock`, `Cargo.toml`, `Cargo.lock`, or `.config/nextest.toml` change; and add `.config/nextest.toml` to `[tests.miri-smoke].paths` in `quest.toml` so `miri-smoke`'s task cache invalidates on nextest profile edits.
  - Add `pkgs.flock` to `devShells.miri` in `flake.nix` (so it works on both macOS and Linux) and wrap `cargo miri setup` in `justfile` with `flock` per sysroot directory so concurrent worktree runs on a shared host cannot race; batch the 4 `refinement::` Miri filters into one `run_miri` invocation.
  - Pin `_tlc` in `justfile` to `flake.lock`'s `nixpkgs#tlaplus.src` whenever `nix` is available (ignoring ambient `PATH` `tlc` or `TLC_JAR` under cached `quest test` runs) so an unpinned host TLC cannot poison `quest`'s public task cache; add a `Drop` cleanup guard for `/tmp/klaw-tlc-oracle-*` in `tests/tlc_oracle.rs`.
  - In `quest.toml` (`[tests.rattle-prove]`), add `set -o pipefail` and `rm -rf .tmp/rattle-smoke` before staging `rattle/smoke/`.
  - In `.github/scripts/manifests.py`, add `rattle/{,.}clippy.toml` and `rattle/smoke/{,.}clippy.toml` to the `clippy.toml`-shadowing check with tests in `test_manifests.py`.
- **4. Verification:**
  - Run `actionlint`, `zizmor --offline --quiet .github`, `python3 .github/scripts/test_release_check.py`, `python3 .github/scripts/manifests.py`, `python3 .github/scripts/test_manifests.py`, `just fix`, and `nix develop --command quest gate just ci`.
