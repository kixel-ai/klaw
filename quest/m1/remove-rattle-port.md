# [S] Remove standalone Rattle port and dual-language parity rule

## Goal

Keep `klaw` a focused Rust model-checking crate by removing the standalone Rattle port (`rattle/`, `snek.toml`, `tests/rattle_parity.rs`), its nightly `snek` recipe, and the dual-language mirroring mandate in `CONTRIBUTING.md`.

Non-goals: migrating or updating `kixel-ai/rattle2` (tracked in [kixel-ai/rattle2#556](https://github.com/kixel-ai/rattle2/issues/556); `rattle2` pins `c426da04064d32f3ae99ec5b961a7c1635bfc2ab` by exact commit SHA, which remains reachable in git history).

## Plan

Decided 2026-12-27 (maintainer): ✅ extract `rattle/` out of `klaw` and drop the `CONTRIBUTING.md` mirroring rule so Rust semantic changes are not coupled to an in-house Rattle port (rejected: keeping `rattle/` in `klaw` with best-effort parity, or keeping lock-step dual-language parity in `klaw`).

### Concrete changes

1. **Delete Rattle files and parity test**
   - Remove `rattle/`, `snek.toml`, and `tests/rattle_parity.rs`.
2. **Remove CI, justfile, and contributor coupling**
   - Remove the `rattle-parity` recipe from `justfile`.
   - Remove `[tests.rattle]` from `quest.toml`.
   - Remove the `just rattle-parity` and dual-language mirroring paragraph from `CONTRIBUTING.md`.
   - Remove the two `[Unreleased]` Rattle bullets from `CHANGELOG.md` (they never shipped in a published crate release).
3. **Verify**
   - Run `just ci` and confirm no broken references to `rattle/`, `snek.toml`, or `rattle_parity` remain across docs, workflows, and tests.

## Related

- https://github.com/kixel-ai/rattle2/issues/556 - downstream issue to host the Rattle klaw core outside `kixel-ai/klaw`
- https://github.com/kixel-ai/klaw/issues/156 - original issue that added the Rattle port
