# [XS] Try and share klaw.kixel.me

## Goal

Help Rust developers use their coding agent to check implicit invariants with klaw, and verify the live WASM playground across browsers before sharing `klaw.kixel.me`.

## Plan

Decided 2026-12-25 (maintainer, `/quest-run`): agent deployed the updated site (`just deploy-site`, version `35b916f9`) and verified in Chrome that the "How it works" section animates and Broken, Fixed, and Replay work with no errors; try and share stays with the maintainer.

Settled 2026-12-26 (triage, `/quest-import`): folded [#144](https://github.com/kixel-ai/klaw/issues/144)'s cross-browser playground trial and sharing into this quest instead of opening a duplicate try-and-share quest, while splitting the `just deploy-site` rollout into a separate `m0` quest so live 404 fixes for `/llms.txt`, `/SKILL.md`, and `/llms-full.txt` do not wait on manual evaluation.

Feedback 2026-12-26 (maintainer, after live 5-model WASM playground deploy): *"it's way too complicated it needs to be simplified"*. Scoped the simplification in [Simplify the live playground on klaw.kixel.me](/quest/m1/simplify-site-playground.md) as a prerequisite before re-deploying and sharing. Because the live agent-doc 404 fix already deployed in [#154](https://github.com/kixel-ai/klaw/pull/154), re-deploying the simplified playground stays folded into this quest instead of adding another single-step deploy quest.

## Waiting

- Maintainer (action): Once the simplified playground is merged, run `just deploy-site` from `main` (or ask an agent to run it), then try [klaw.kixel.me](https://klaw.kixel.me/) in Chrome, Firefox, and Safari (Buggy vs. Fixed toggle, live trace/witnesses, and JS-disabled static fallback), try the [agent prompt](https://klaw.kixel.me/) on a Rust project, and share the site once the results are useful.

## Required

- [Simplify the live playground on klaw.kixel.me](/quest/m1/simplify-site-playground.md) - simplifies the live playground based on maintainer feedback before re-deploying and sharing

## Closes

- [#144](https://github.com/kixel-ai/klaw/issues/144)

## Related

- [#137](https://github.com/kixel-ai/klaw/issues/137) - live agent-doc endpoint deployment handled by the prerequisite deploy quest
