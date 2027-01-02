# [S] Make cold-start eval Cargo/env isolation fail-closed and cover 0.11.0 APIs

## Hosts

- linux - runs `just eval-check` and `python3 eval/cold-start/test_run.py`

## Goal

Make `eval/cold-start/run.py` fail-closed on Cargo cache isolation and environment secret scrubbing, and extend cold-start eval coverage to `Refinement::map_event` (`#293`) and broken-`Hash` `.audit()` (`#282`/`#308`).

## Plan

- **1. Make cold-start eval isolation fail-closed (`eval/cold-start/run.py`, `eval/cold-start/test_run.py`, `eval/cold-start/README.md`):**
  - Default `--cargo-home` (`eval/cold-start/run.py`) to a fresh subdirectory inside the run's `TemporaryDirectory` whenever omitted: leave it **empty** for published runs (preserving `test_published_cargo_home_starts_empty`), and for `--local` runs only, seed from host `registry/cache` and `registry/index` while **skipping any `klaw-*` entries** (preventing `klaw-*.crate` tarball leaks or `KLAW_SOURCES` self-abort) and falling back from `os.link` to file copy on cross-filesystem `EXDEV`. Add a unit test in `test_run.py` with a host cache containing `klaw-*.crate` and update the isolation section of `eval/cold-start/README.md`.
  - Replace the narrow `SECRET_SUFFIXES = ("_API_KEY", "_TOKEN")` with a fail-closed environment allowlist (or expanded denylist scrubbing `*_SECRET`, `*_PASSWORD`, `AWS_*`, `CLOUDFLARE_*`, `DISCORD_*`, `GH_*`, `GITHUB_*` in both `build_env` and `agent_env`), backed by unit tests in `test_run.py`.
- **2. Cover `0.11.0` APIs (`eval/cold-start/tasks/`):**
  - Extend cold-start eval coverage (`08-refinement-ring` / `09-keyed-link` or a targeted task/wrong variant) to cover `Refinement::map_event` (`#293`) and a broken-`Hash` model caught by `.audit()` under always-128-bit matching (`#282`/`#308`).
- **3. Verification:**
  - Run `just eval-check`, `python3 eval/cold-start/test_run.py`, `just fix`, and `nix develop --command quest gate just ci`.
