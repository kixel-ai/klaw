# [S] Prune version archaeology from docs and enforce release metadata sync

## Goal

Strip accumulated `"In 0.9..."` and `"Gone since 0.6/0.7"` version-archaeology clutter from user and agent docs (`README.md`, `llms.txt`, `skills/klaw/SKILL.md`, and rustdoc), leaving migration history strictly in `CHANGELOG.md`, and add a fast gate check verifying cross-file version/lockfile sync so minor releases never drift.

## Plan

- Decided 2026-12-29 (maintainer, `/quest-plan`): ✅ **Prune version-archaeology prose from `README.md`, `llms.txt`, `skills/klaw/SKILL.md`, and rustdoc, and mechanically check version/lockfile alignment in `quest.toml`** — keeps agent context windows crisp, describes the current API directly without historical diffs, and eliminates manual release drift across `eval/cold-start/` and `site/wasm/` (rejected: keep inline `"In 0.x"` / `"Gone since 0.x"` callouts across docs).
- Prune version-archaeology prose:
  - Rewrite `README.md`, `llms.txt`, `skills/klaw/SKILL.md`, and `src/` rustdoc to describe the current API directly in present tense, deleting `"In 0.9..."`, `"Gone since 0.6/0.7"`, and version-scoped phrasing (keeping a single concise current-version header in `llms.txt` if needed, and full migration guides strictly in `CHANGELOG.md`).
  - Keep every Rust code block in `README.md`, `llms.txt`, and `skills/klaw/SKILL.md` passing `cargo test --doc`.
- Mechanical version/lockfile sync check in `quest.toml` (`tier = "gate"`, `phase = "fast"`):
  - Check that `eval/cold-start/tasks/*/starter/Cargo.toml`'s `klaw` version requirement matches root `Cargo.toml`'s major.minor version, and that `site/wasm/Cargo.lock`'s `klaw` entry matches root `Cargo.toml`'s version.
  - Update `CONTRIBUTING.md` to reflect that the gate checks sync automatically.
- Verify with `nix develop --command quest gate just ci` and `just site-check`.

## Related

- [/quest/m4/release-0-10-0.md](/quest/m4/release-0-10-0.md) - cuts `0.10.0` before this post-release cleanup lands
