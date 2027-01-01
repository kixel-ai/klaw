# [S] Unify site and README benchmark charts and harden verify_browser.py

## Hosts

- linux - `just site-browser-check` requires Linux headless Chromium

## Goal

Eliminate the color inversion, scaling x-axis divergence, and stale release-version banner between `bench/charts.py` and `site/benchmarks.py`, and decouple `site/verify_browser.py` from leaked `site.js` globals and brittle readback/DOM assumptions.

## Plan

- Decided 2027-01-01 (maintainer, `/quest-plan`): ✅ **Keep `site/benchmarks.py` for mobile-friendly live site charts, align visual semantics and release metadata with `bench/charts.py`, and harden `site/verify_browser.py`** — `klaw.kixel.me`'s HTML/SVG charts read far better on phones than GitHub-styled SVGs, but exact vs 128-bit colors are currently inverted between README SVGs and the site, scaling axes disagree, `NEWER_THAN = "0.10.0"` is already stale after `0.10.1`, and `verify_browser.py` churned across #253/#260/#275 (rejected: reverting PR #260's site charts; dropping the static fallback demo or README SVGs right now).
- **Align `bench/charts.py`, `site/benchmarks.py`, and `site/style.css`:**
  - Draw klaw's one series in the same color across README SVGs (`bench/charts.py`) and `klaw.kixel.me` (`site/style.css`), and regenerate `assets/charts/*.svg` from the same palette/semantics. The exact series is gone since [#282](https://github.com/kixel-ai/klaw/pull/282).
  - Unify thread-scaling x-axis geometry (`[1, 2, 4, 8]`) between `bench/charts.py` and `site/benchmarks.py`.
  - Replace hardcoded stale `NEWER_THAN = "0.10.0"` with accurate metadata (e.g., compare `COMMIT` / benchmark label against `Cargo.toml` version or describe the measured commit cleanly without falsely claiming it is newer than `0.10.1` once `0.10.1` includes it), and add a check so release bumps cannot leave contradictory benchmark version text behind.
  - Deduplicate `CHANGELOG.md` parsing between `site/build.py`, `.github/scripts/manifests.py`, and `.github/scripts/release-notes.sh` where practical or pin one shared contract.
- **Harden `site/verify_browser.py` and `site/site.js`:**
  - Remove direct `page.evaluate` calls into leaked `site.js` globals (`render`, `model`, `worker`, `headline`, `proof`); interact via real DOM controls/attributes or a single explicit read-only test surface so `site.js` can be cleanly scoped.
  - Add propagation retry parity to `browser_check()` byte verification (matching `fetch_artifacts()`), honor `KLAW_SITE_COMMIT` consistently with `site/build.py`, and scope selectors (e.g., avoiding bare `details > summary` strict-mode hazards).
- **Verification:** Run `just fix`, `nix develop --command quest gate just ci`, `just site-check`, `just site-browser-check`, and `python3 -m unittest site/test_verify_browser.py`.
