# [XS] Try and share klaw.kixel.me

## Goal

Help Rust developers use their coding agent to check implicit invariants with klaw, and verify the live WASM playground across browsers before sharing `klaw.kixel.me`.

## Plan

Decided 2026-12-25 (maintainer, `/quest-run`): agent deployed the updated site (`just deploy-site`, version `35b916f9`) and verified in Chrome that the "How it works" section animates and Broken, Fixed, and Replay work with no errors; try and share stays with the maintainer.

Settled 2026-12-26 (triage, `/quest-import`): folded [#144](https://github.com/kixel-ai/klaw/issues/144)'s cross-browser playground trial and sharing into this quest instead of opening a duplicate try-and-share quest, while splitting the `just deploy-site` rollout into a separate `m0` quest so live 404 fixes for `/llms.txt`, `/SKILL.md`, and `/llms-full.txt` do not wait on manual evaluation.

The agent-doc fix shipped in [#154](https://github.com/kixel-ai/klaw/pull/154).

Decided 2026-12-26 (maintainer, `/quest-run`): agent deployed the simplified 3-model playground from [#171](https://github.com/kixel-ai/klaw/pull/171) (`just deploy-site`, version `407e16ee`, `klaw_playground.wasm` 272,517 bytes) and verified live in Chrome with zero console errors; cross-browser Firefox/Safari trial and sharing stay with the maintainer.

## Waiting

- Maintainer (action): The simplified 3-model playground is live on [klaw.kixel.me](https://klaw.kixel.me/). Try it in Chrome, Firefox, and Safari (Buggy vs. Fixed toggle, live trace/witnesses, and JS-disabled static fallback), try the [agent prompt](https://klaw.kixel.me/) on a Rust project, and share the site once the results are useful.

## Closes

- [#144](https://github.com/kixel-ai/klaw/issues/144)

## Related

- [#137](https://github.com/kixel-ai/klaw/issues/137) - live agent-doc endpoint deployment handled by the prerequisite deploy quest
