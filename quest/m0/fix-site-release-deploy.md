# [S] Fix automated klaw.kixel.me release deployment

## Goal

Make `.github/workflows/release.yml`'s `deploy-site` and `deploy-site-manual` jobs succeed end-to-end with least-privilege Cloudflare credentials, fail fast before Wrangler when credentials are absent, and prove automated deployment on `klaw.kixel.me` with live headless Chromium readback.

## Plan

- Decided 2026-12-30 (maintainer, `/quest-plan`): ✅ **Add a `main`-only protected `site` GitHub Actions environment with a credential preflight and drop `routes` from `wrangler.jsonc` once the custom domain binding is confirmed** — limits the Cloudflare token to `Individual Workers Editor` on `klaw-kixel-me` instead of zone-wide `kixel.me` route permissions (rejected: keep declarative `routes` with broader zone permissions; remove automated Cloudflare deploy from `release.yml`).
- Confirm the custom domain binding `klaw.kixel.me` is attached to Worker `klaw-kixel-me` on Cloudflare outside Wrangler deploy, then remove the redundant `routes` entry from `wrangler.jsonc`.
- Scope `deploy-site` and `deploy-site-manual` in `.github/workflows/release.yml` to `environment: site` (`main`-only protection), pass `CLOUDFLARE_ACCOUNT_ID` and `CLOUDFLARE_API_TOKEN`, and add a preflight step before `wrangler deploy` that fails loudly without printing secrets if either variable is empty.
- In `deploy-site-manual`, deploy with `main`'s route-free `wrangler.jsonc` (e.g., fetch/pass `--config` from `main` rather than the checked-out historical tag's `wrangler.jsonc`) so redeploying `v0.10.0` (whose tag still carries `routes`) and future tags both succeed under the Worker-only token.
- Update `CONTRIBUTING.md`'s Releases section to document the `site` environment and least-privilege token scope.
- Verify with `just ci` (`actionlint`, `lint`) and, after merge, prove the automated path via `release.yml`'s `deploy-site-manual` workflow dispatch on `v0.10.0` (confirming live `site/verify_browser.py` readback passes) before closing `#235`.

## Waiting

- Maintainer (action): Confirm `klaw.kixel.me` is attached to Worker `klaw-kixel-me` on Cloudflare and provision the `main`-only `site` GitHub Actions environment in `kixel-ai/klaw` with `CLOUDFLARE_ACCOUNT_ID` and a `CLOUDFLARE_API_TOKEN` scoped to `Individual Workers Editor` on `klaw-kixel-me`. Verify with `gh api repos/kixel-ai/klaw/environments/site`.

## Closes

- [#235](https://github.com/kixel-ai/klaw/issues/235)
