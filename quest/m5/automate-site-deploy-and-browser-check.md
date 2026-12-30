# [M] Automate klaw.kixel.me deployment and headless Chromium verification

## Goal

Replace the manual `just deploy-site` step and manual browser check from `/quest/m1/try-site.md` with an automated headless Chromium verification suite and an automated Cloudflare deployment job on releases that verifies live endpoints after upload.

## Plan

- Decided 2026-12-29 (maintainer, `/quest-plan`): ✅ **Automate `klaw.kixel.me` deploy and headless browser verification in `m5`, retiring the stalled manual `/quest/m1/try-site.md` quest** — turns issue #144's "try it" gate into a repeatable regression test covering the WASM playground, JS-disabled fallback, and live agent-doc endpoints, and removes manual deploy lag after crates.io releases (rejected: keep `/quest/m1/try-site.md` waiting on manual human browser checks and manual `just deploy-site`).
- Decided 2026-12-30 (maintainer, `/quest-plan`): ✅ **Narrow headless browser CI to Chromium rather than a 3-engine Playwright matrix (Chromium, Firefox, WebKit)** — catches real playground/WASM/fallback/doc-endpoint regressions for a 3-example static page without multi-browser runner flake and maintenance overhead (rejected: maintain Chromium + Firefox + WebKit Playwright matrix in CI).
- Automated headless Chromium verification suite (`site/verify_browser.py` or Playwright Chromium test, `just site-browser-check`, and nightly/deploy CI):
  - Serve `.tmp/klaw-site` locally and exercise all playground models in headless Chromium:
    - Buggy vs. Fixed toggle, live trace/witness output, Stop/respawn, and zero console/page/WASM errors.
    - JavaScript-disabled static fallback renders cleanly without broken sections.
    - Verify local artifact presence and exact content sanity for `/llms.txt`, `/SKILL.md`, `/llms-full.txt`, `/robots.txt`, and `/sitemap.xml`.
    - Verify no external network calls or credential leaks occur when running models.
- Automated `klaw.kixel.me` deployment (`.github/workflows/release.yml` + manual `workflow_dispatch`):
  - Add a post-`publish` `deploy-site` job in `.github/workflows/release.yml` with `needs: [plan, publish]` and `if: needs.plan.outputs.publish == 'true'` (matching `github-release`), plus a manual `workflow_dispatch` entry point for explicit re-deploys from a release tag — never using `workflow_run` on `Release` (which concludes `success` even when `publish == 'false'` on non-release `Cargo.toml` edits) or raw `push` triggers, so `klaw.kixel.me` never advertises an unreleased API or races a crates.io publish.
  - Run `just site-check` and `just site-browser-check` before deploying via `wrangler deploy` using the Cloudflare OIDC/API token secret (and run `just site-browser-check` in `.github/workflows/nightly.yml`'s `site` job so playground/WASM regressions are caught daily without deploying unreleased docs).
  - After deploy, perform live HTTP readback against `https://klaw.kixel.me/` plus `/llms.txt`, `/SKILL.md`, `/llms-full.txt`, `/robots.txt`, and `/sitemap.xml` (checking status 200, expected content markers, and deployed commit/version) and record the verification matrix in the workflow job summary.
- Note on retired `/quest/m1/try-site.md`: the manual "try the agent prompt on a Rust project and share the site" reminders are intentionally dropped here (agent prompt usability is continuously verified by `eval/cold-start/` and `/quest/m6/live-multi-crate-agent-evals.md`), so closing `#144` upon landing automated deploy and headless Chromium verification leaves no unowned manual gate.
- Update `CONTRIBUTING.md` to document automated site deployment and browser verification.
- Verify with `nix develop --command quest gate just ci`, `just site-check`, and `just site-browser-check`.

## Closes

- [#144](https://github.com/kixel-ai/klaw/issues/144)

## Related

- [#137](https://github.com/kixel-ai/klaw/issues/137) - live agent-doc endpoints continuously verified by this workflow
- [/quest/m4/polish-builder-api-and-docs.md](/quest/m4/polish-builder-api-and-docs.md) - strips stale version-archaeology prose from deployed docs ahead of `0.10.0`
