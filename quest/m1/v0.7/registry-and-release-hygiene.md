# [S] Fix crates.io/docs.rs metadata, CHANGELOG, doc CI gate, and GitHub Release tags

## Goal

Ship clean registry, documentation, and release metadata ahead of `klaw 0.7.0`: complete `Cargo.toml` metadata, ship version-matched `CHANGELOG.md` and `skills/klaw/SKILL.md` in the crate tarball, gate `cargo doc` warnings in CI, and cut immutable `vX.Y.Z` git tags and GitHub Releases automatically after crates.io publication.

Non-goals: bumping `Cargo.toml` to `0.7.0` (owned by `/quest/m1/v0.7/README.md` / PR #85); adding `wasm32-unknown-unknown` to `docs.rs` targets before CI verifies it (owned by `/quest/m2/wasm-interactive-demos.md`); rewriting `README.md` positioning or `SKILL.md` content.

## Plan

Settled design choices:

- **0.7.0 gating**: ✅ Place in `quest/m1/v0.7/` so `0.7.0` publishes with complete `crates.io`/`docs.rs` metadata, a `CHANGELOG.md` migration guide, and an automated `v0.7.0` tag + GitHub Release rather than repeating the untagged `0.4.0`–`0.6.0` releases (rejected: deferring to post-`0.7.0`, which leaves `0.7.0` permanently missing `documentation`, changelog, and tag).
- **Release workflow permissions**: ✅ Keep `permissions: contents: read` at workflow top level and on `publish`, and add a dedicated post-publish `github-release` job restricted to `kixel-ai` + `refs/heads/main` with `permissions: contents: write` so crates.io OIDC publishing never shares write token scope (rejected: granting `contents: write` to the `publish` job or workflow top level).
- **`docs.rs` targets**: ✅ Declare `[package.metadata.docs.rs]` with `rustdoc-args = ["--cfg", "docsrs"]` now, and defer adding `wasm32-unknown-unknown` to `targets` until `/quest/m2/wasm-interactive-demos.md` adds a CI compile check for it (rejected: declaring an unverified `docs.rs` target that could fail the `0.7.0` `docs.rs` build).

### Implementation

1. **Crate metadata & tarball contents (`Cargo.toml`, `src/lib.rs`)**:
   - Add `documentation = "https://docs.rs/klaw"` (currently `null` on crates.io).
   - Update `description` to cover pure Rust state machines, bounded histories, and async futures concisely.
   - Fill the 5th keyword slot (`"concurrency"`) and add `"concurrency"` to `categories` alongside `"development-tools::testing"`.
   - Update `include` to ship `"/CHANGELOG.md"` and `"/skills/klaw/SKILL.md"` inside the published crate tarball (giving offline and vendored agents version-matched docs) and remove unused `"/assets/klaw.svg"`.
   - Add `[package.metadata.docs.rs]` with `rustdoc-args = ["--cfg", "docsrs"]`.
   - Add `#![doc(html_logo_url = "https://klaw.kixel.me/klaw.svg", html_favicon_url = "https://klaw.kixel.me/crab.svg")]` in `src/lib.rs`.
2. **Changelog & `0.6 -> 0.7` migration guide (`CHANGELOG.md`)**:
   - Add `CHANGELOG.md` in Keep a Changelog format covering `Unreleased` / `0.7.0` (with a concise migration guide from `0.6.0`: unified `Machine` + `Step`, exact-by-default + `.fingerprint()`, `.quotient()`, 1-pass `.cover()`/`Report`, `Fairness<C>` + sink `Fair::fairness`, `history(model).max_depth()`/`.up_to()` + `ReplayCx`, hardened `Tasks`, `klaw::walk`, boxed `Error`/`Violation`, and Fair-free `.properties()`) plus brief entries for `0.6.0`, `0.5.0`, `0.4.1`, and `0.4.0`.
3. **CI `cargo doc` gate (`quest.toml`)**:
   - Add `[tests.doc]` (`tier = "gate"`, `caches = ["mbx"]`, `paths = ["src/", "Cargo.toml", "Cargo.lock", "README.md"]`) running `RUSTDOCFLAGS="-D warnings" cargo doc --locked --no-deps` so broken intra-doc links or rustdoc warnings fail `just ci`.
4. **Automated git tag & GitHub Release (`.github/workflows/release.yml`)**:
   - Export `version` from the `plan` job's outputs alongside `publish`.
   - Validate in the unprivileged `package` job that `CHANGELOG.md` contains a non-empty `## [$version]` section so missing release notes fail *before* `publish` pushes to crates.io.
   - Add a `github-release` job (`needs: [plan, publish]`, `if: github.repository_owner == 'kixel-ai' && github.ref == 'refs/heads/main' && needs.plan.outputs.publish == 'true'`, `permissions: contents: write`) so it runs **only** immediately after `publish` succeeds on the exact published `$GITHUB_SHA` (never firing on untagged historical versions like `0.6.0` or later `main` pushes). Check whether tag `v$version` already exists (no-op if present), extract the `## [$version]` section from `CHANGELOG.md`, and run `gh release create "v$version" --target "$GITHUB_SHA" --title "v$version" --notes-file ...` (keeping workflow top-level `permissions: contents: read` and never sharing `id-token: write` with `contents: write`).
   - Update `CONTRIBUTING.md` `## Releases` to document the tag, changelog pre-check, and recovering from a transient `github-release` failure via GitHub Actions' **Re-run failed jobs** on the original release run (which preserves the original `plan`/`publish` outputs and exact published `$GITHUB_SHA`).

### Verification

- Run `cargo package --locked --list` and verify `CHANGELOG.md` and `skills/klaw/SKILL.md` are included and `assets/klaw.svg` is absent.
- Run `just ci` (verifying `[tests.doc]` passes with `-D warnings`, `actionlint` and `zizmor --offline --quiet .github` pass on `release.yml`, and `cargo deny` / `clippy` / `nextest` / `site` pass).
- Verify the changelog section extractor script/command cleanly parses a sample `## [0.7.0]` heading from `CHANGELOG.md`.

Public API: none. Wire: none.

## Related

- [Document, polish, and release klaw 0.7.0](/quest/m1/v0.7/README.md) - gated by this quest so `0.7.0` publishes with complete metadata, changelog, and release tag
- [Build live WASM interactive demos on klaw.kixel.me](/quest/m2/wasm-interactive-demos.md) - adds `wasm32-unknown-unknown` to `docs.rs` targets once CI verifies it
