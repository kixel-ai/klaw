# [XS] Document 0.5.0 verification APIs and publish klaw 0.5.0

## Goal

Update `skills/klaw/SKILL.md`, [README.md](/README.md), and crate rustdoc to teach `.cover()`, `.audit()`, `History::quiet`, and `Stats`/`Exceeded` diagnostics, bump `Cargo.toml` to `0.5.0`, and publish `klaw 0.5.0` via `.github/workflows/release.yml` on merge to `main`.

## Plan

- Update `skills/klaw/SKILL.md`, `README.md`, and `src/lib.rs` / `src/history.rs` docs and examples to cover the new 0.5.0 verification workflow (`.cover()` witnesses, `.audit()` during model development, `History::quiet`, and `Exceeded::levels` / `Stats::refused`).
- Bump `version` in `Cargo.toml` (and `Cargo.lock`) from `0.4.1` to `0.5.0` (semver minor break for pre-1.0 `history::Error` unification and API additions).
- Verify `just ci` passes and confirm `.github/workflows/release.yml` publishes `0.5.0` after merging to `main` (per [CONTRIBUTING.md](/CONTRIBUTING.md), `release.yml` publishes automatically whenever `main` carries an unpublished version).

## Required

- [Tighten the agent prompt and ship a reusable klaw skill](/quest/m0/agent-skill.md) - skill file to update with 0.5.0 APIs
- [Support History::quiet terminal states in bounded history checks](/quest/m1/history-quiet.md) - included in 0.5.0
- [Add refusal counts and per-depth frontier breakdown to Stats and Exceeded](/quest/m1/search-diagnostics.md) - included in 0.5.0
- [Add single-pass named .cover() goals with shortest witnesses](/quest/m1/coverage-goals.md) - included in 0.5.0
- [Add opt-in .audit() runtime model contract validation](/quest/m1/model-audit.md) - included in 0.5.0
