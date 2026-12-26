# [XS] Deploy klaw.kixel.me with agent docs and live WASM playground

## Goal

Deploy `main`'s staged `klaw.kixel.me` site via `just deploy-site` so `/llms.txt`, `/SKILL.md`, `/llms-full.txt`, `/robots.txt`, and `/sitemap.xml` ([#135](https://github.com/kixel-ai/klaw/pull/135)), the `0.7.0` benchmarks ([#134](https://github.com/kixel-ai/klaw/pull/134)), and the live 5-model WASM playground ([#143](https://github.com/kixel-ai/klaw/pull/143)) are live and verified with zero errors.

Non-goals: automating site deployment in CI; modifying `site/`, `site/wasm/`, or `klaw` code; cross-browser Firefox/Safari evaluation and sharing (tracked in `quest/m1/try-site.md`).

## Plan

Settled design choices:

- **Separate `m0` deploy quest instead of folding deploy into `quest/m1/try-site.md`**: ✅ Give site deployment its own `[XS]` `m0` quest (`## Closes` [#137](https://github.com/kixel-ai/klaw/issues/137)) because `README.md:203` (`https://klaw.kixel.me/llms.txt`) and `llms.txt:14-15, 106` (`https://klaw.kixel.me/SKILL.md`, `https://klaw.kixel.me/llms-full.txt`) currently link to live 404 URLs while `klaw.kixel.me` still serves the pre-`0.7.0` (`0.4.0`) site, and folding past deploys into `quest/m1/try-site.md` twice forced rewrite PRs ([#30](https://github.com/kixel-ai/klaw/pull/30), [#91](https://github.com/kixel-ai/klaw/pull/91)) while manual try-and-share stayed parked (rejected: folding `#137` into `quest/m1/try-site.md`; closing `#137` as superseded by `#144`).
- **Keep production deploy gated by `Maintainer (action):`**: ✅ Keep `just deploy-site` under `## Waiting` matching [#137](https://github.com/kixel-ai/klaw/issues/137), [#144](https://github.com/kixel-ai/klaw/issues/144), and prior site deploys ([#28](https://github.com/kixel-ai/klaw/pull/28), [#72](https://github.com/kixel-ai/klaw/pull/72), [#91](https://github.com/kixel-ai/klaw/pull/91)), so unattended runs do not push to production `klaw.kixel.me` without confirmation while interactive runs still let the maintainer delegate the deploy to an agent (rejected: making production deploys autonomous without confirmation).

### Execution

1. **Deploy from clean `main`**:
   - Confirm the checkout is up to date with `origin/main` (containing [#134](https://github.com/kixel-ai/klaw/pull/134), [#135](https://github.com/kixel-ai/klaw/pull/135), and [#143](https://github.com/kixel-ai/klaw/pull/143)).
   - Run `just deploy-site` (`justfile:43-44`), which runs `python3 site/build.py` (building `site/wasm` under the 500 KiB budget and staging `.tmp/klaw-site/`) and publishes via `nix shell --inputs-from . nixpkgs#wrangler -c wrangler deploy` (`wrangler.jsonc`). Record the deployed Cloudflare version ID.
2. **Verify live HTTP endpoints**:
   - Confirm `https://klaw.kixel.me/llms.txt`, `/SKILL.md`, `/llms-full.txt`, and `/robots.txt` return HTTP 200 with plain-text `Content-Type` headers, and that `/robots.txt` matches `site/robots.txt` (referencing `https://klaw.kixel.me/sitemap.xml`) rather than Cloudflare's default policy.
   - Confirm `https://klaw.kixel.me/sitemap.xml` returns HTTP 200 with an XML `Content-Type` listing `/`, `/llms.txt`, `/llms-full.txt`, and `/SKILL.md`.
   - Confirm `https://klaw.kixel.me/` serves `site/index.html:49`'s copy-prompt URL (`https://raw.githubusercontent.com/kixel-ai/klaw/main/skills/klaw/SKILL.md`) and the `0.7.0` benchmark table (`site/index.html:150-169`).
3. **Smoke-check the live playground in Chrome**:
   - Load `https://klaw.kixel.me/` in Chrome with zero console errors: confirm the live 5-model WASM playground replaces the static fallback (`site/site.js:307-308`), Buggy vs. Fixed toggles work, `Stop` terminates and respawns cleanly (`site/site.js:182-188`), loading a local `.klaw-trace.json` displays it (`site/site.js:219-226`), and disabling JavaScript shows the static `job_cancel` fallback (`site/index.html:98-117`).
4. **Close out**:
   - Run `quest rm quest/m0/deploy-site.md` (which removes the quest and drops its `## Required` link from `quest/m1/try-site.md`), and record the deployed Cloudflare version ID and verification output in `## Validation`.

Public API: none. Wire: none.

## Hosts

- nix - `just deploy-site` runs `nix shell --inputs-from . nixpkgs#wrangler`

## Waiting

- Maintainer (action): Run `just deploy-site` from `main` (or ask an agent to run it), then verify HTTP 200 plain-text/XML responses on `/llms.txt`, `/SKILL.md`, `/llms-full.txt`, `/robots.txt`, and `/sitemap.xml`, confirm the copied agent prompt names raw `SKILL.md`, and smoke-check the live WASM playground in Chrome.

## Closes

- [#137](https://github.com/kixel-ai/klaw/issues/137)

## Related

- [#144](https://github.com/kixel-ai/klaw/issues/144) - this deploy publishes the live WASM playground and `0.7.0` benchmarks before cross-browser trial
- [Try and share klaw.kixel.me](/quest/m1/try-site.md) - tracks cross-browser playground evaluation (Chrome/Firefox/Safari), trying the agent prompt on a Rust project, and sharing once deployed
