# [S] Fix automated klaw.kixel.me release deployment

## Goal

Make `.github/workflows/release.yml`'s `deploy-site` and `deploy-site-manual` jobs succeed end-to-end with least-privilege Cloudflare credentials, fail fast before Wrangler when credentials are absent, and prove automated deployment on `klaw.kixel.me` with live headless Chromium readback.

## Plan

- Decided 2026-12-30 (maintainer, `/quest-plan`): ✅ **Add a `main`-only protected `site` GitHub Actions environment with a credential preflight and drop `routes` from `wrangler.jsonc` once the custom domain binding is confirmed** — limits the Cloudflare token to `Individual Workers Editor` on `klaw-kixel-me` instead of zone-wide `kixel.me` route permissions (rejected: keep declarative `routes` with broader zone permissions; remove automated Cloudflare deploy from `release.yml`).
- Decided 2026-12-31 (maintainer, `/quest-run`): ✅ **Provision the `site` environment now with the existing Cloudflare admin token, then merge the workflow fix and prove it by redeploying `v0.10.0`** — unblocks automated deploys without widening scope (rejected: provision but hold the merge and deploy; leave it waiting). Done: `klaw.kixel.me` is bound to Worker `klaw-kixel-me`; the `main`-only `site` environment holds `CLOUDFLARE_ACCOUNT_ID` and a `CLOUDFLARE_API_TOKEN` with only `Individual Workers Editor` on that Worker, which read its settings and got a 403 for another Worker's. An actual deploy with it is still unproven.
- Confirm the custom domain binding `klaw.kixel.me` is attached to Worker `klaw-kixel-me` on Cloudflare outside Wrangler deploy, then remove the redundant `routes` entry from `wrangler.jsonc`.
- Scope `deploy-site` and `deploy-site-manual` in `.github/workflows/release.yml` to `environment: site` (`main`-only protection), pass `CLOUDFLARE_ACCOUNT_ID` and `CLOUDFLARE_API_TOKEN`, and add a preflight step before `wrangler deploy` that fails loudly without printing secrets if either variable is empty.
- In `deploy-site-manual`, deploy with `main`'s route-free `wrangler.jsonc` (e.g., fetch/pass `--config` from `main` rather than the checked-out historical tag's `wrangler.jsonc`) so redeploying `v0.10.0` (whose tag still carries `routes`) and future tags both succeed under the Worker-only token.
- Update `CONTRIBUTING.md`'s Releases section to document the `site` environment and least-privilege token scope.
- Verify with `just ci` (`actionlint`, `lint`) and, after merge, prove the automated path via `release.yml`'s `deploy-site-manual` workflow dispatch on `v0.10.0` (confirming live `site/verify_browser.py` readback passes) before closing `#235`.

## Closes

- [#235](https://github.com/kixel-ai/klaw/issues/235)
