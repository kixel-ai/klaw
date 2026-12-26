# [XS] Try and share klaw.kixel.me

## Goal

Help Rust developers use their coding agent to check implicit invariants with klaw, and verify the live WASM playground across browsers before sharing `klaw.kixel.me`.

## Plan

Decided 2026-12-25 (maintainer, `/quest-run`): agent deployed the updated site (`just deploy-site`, version `35b916f9`) and verified in Chrome that the "How it works" section animates and Broken, Fixed, and Replay work with no errors; try and share stays with the maintainer.

Settled 2026-12-26 (triage, `/quest-import`): folded [#144](https://github.com/kixel-ai/klaw/issues/144)'s cross-browser playground trial and sharing into this quest instead of opening a duplicate try-and-share quest, while splitting the `just deploy-site` rollout into a separate `m0` quest so live 404 fixes for `/llms.txt`, `/SKILL.md`, and `/llms-full.txt` do not wait on manual evaluation.

## Waiting

- Maintainer (action): Once the updated site is live, try the live 5-model WASM playground on [klaw.kixel.me](https://klaw.kixel.me/) in Chrome, Firefox, and Safari (Buggy vs. Fixed toggle, live `states/sec` HUD, Stop/respawn, local `.klaw-trace.json` drop, and JS-disabled static fallback), try the [agent prompt](https://klaw.kixel.me/) on a Rust project, and share the site once the results are useful.

## Required

- [Deploy klaw.kixel.me with agent docs and live WASM playground](/quest/m0/deploy-site.md) - publishes the live WASM playground, agent docs, and `0.7.0` benchmarks before cross-browser trial

## Closes

- [#144](https://github.com/kixel-ai/klaw/issues/144)

## Related

- [#137](https://github.com/kixel-ai/klaw/issues/137) - live agent-doc endpoint deployment handled by the prerequisite deploy quest
