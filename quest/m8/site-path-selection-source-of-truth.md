# [S] Derive site verification paths from chart and changelog inputs

## Goal

Ensure `just verify` and nightly path selection always select `tests.site` whenever any chart SVG or changelog script tested by the site suite changes (`assets/charts/`, `.github/scripts/manifests.py`, `.github/scripts/release-notes.sh`), while keeping unrelated changes out of `tests.site`, backed by a mechanical source-of-truth regression test so `quest.toml` cannot drift from site inputs again.

## Plan

- Decided 2027-01-01 (maintainer, `/quest-plan`): ✅ **Keep `#298` as a simple, mechanical cold bugfix that ties `quest.toml`'s `tests.site.paths` directly to the site/chart/changelog test inputs with isolated positive and negative selection tests** — prevents silent path drift without over-engineering or broadening `site` to run on unrelated edits (rejected: hand-editing `quest.toml` with no regression guard; running `tests.site` unconditionally on every diff).
- **1. Add missing inputs and single source of truth (`quest.toml`, `.github/scripts/manifests.py`, `site/`):**
  - Add `"assets/charts/"`, `".github/scripts/manifests.py"`, and `".github/scripts/release-notes.sh"` (plus any other file read by `site/build.py`, `site/benchmarks.py`, `site/metadata.py`, or the chart/changelog verification tests) to `tests.site.paths` in `quest.toml`.
  - Add a mechanical check in `.github/scripts/manifests.py` (covered by `.github/scripts/test_manifests.py`) that derives the required site inputs from the same manifest/constants used by the site and chart/changelog checks and fails if `tests.site.paths` omits any of them.
  - Expand `ARTIFACTS` in `site/verify_browser.py` to include `og.png`, `night.png`, `klaw.svg`, `crab.svg`, and the `.woff2` font files so a broken or missing static asset cannot deploy silently, and isolate `site/build.py`'s `.tmp/klaw-site` / `.tmp/klaw-sysroot` staging paths so concurrent site builds do not clobber each other.
- **2. Isolated positive and negative selection regression tests:**
  - Add tests verifying that a diff isolated to each added input (`assets/charts/*.svg`, `.github/scripts/manifests.py`, `.github/scripts/release-notes.sh`), including renames/deletions, causes `quest test --tier nightly --base ... --json` (used by `just verify`) to select `site`, while a diff touching an unrelated path (e.g., `README`-unrelated file or `quest/`) does not select `site`.
- **3. Verification:**
  - Run `just fix`, `nix develop --command quest gate just ci`, and `just verify`.

## Closes

- [#298](https://github.com/kixel-ai/klaw/issues/298)
