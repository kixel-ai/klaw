# [S] Add cargo-semver-checks gate and SLSA .crate provenance to release workflow

## Goal

Harden `.github/workflows/release.yml` for published `klaw` releases on crates.io:
1. Gate releases on `cargo-semver-checks check-release --package klaw` in the unprivileged `package` job so accidental breaking changes in a patch release (e.g. `0.7.0 -> 0.7.1`) fail before publishing, without breaking pre-1.0 minor-cycle `nightly.yml` runs or bloating `flake.nix`'s default dev shell.
2. Stage and hash the `.crate` in `publish` (preserving the no-Nix/no-build-script trust boundary beside the OIDC token), then verify the published `.crate` archive from crates.io and sign a SLSA v1 build-provenance attestation in a separate `attest` job so transient post-publish failures can be retried without re-running `cargo publish`.
3. Document both release checks in `CONTRIBUTING.md`.

Non-goals: adding `cargo-semver-checks` to `flake.nix`'s default dev shell, adding an unconditional or commit-parsed semver check to `nightly.yml`, or introducing `release-plz` / multi-crate release scripts (`crates/klaw-trace/Cargo.toml:9` and `crates/klaw-cli/Cargo.toml:9` have `publish = false`).

## Plan

### 1. Semver check in `release.yml`'s `package` job

- `klaw` is a published crates.io library (`0.7.0`, `Cargo.toml:1-49`, `hashbrown`-only), while `klaw-trace` and `klaw-cli` are unpublished workspace members.
- `CHANGELOG.md:4` states that before `1.0`, a minor version may break the API, and `main` intentionally accumulates `0.8.0` breaking changes during a minor cycle (e.g., `#172` already landed on `main` and `#170` is open). Running an unconditional `cargo-semver-checks` against `0.7.0` in `.github/workflows/nightly.yml` would turn `nightly.yml` red and page `.github/workflows/alert.yml` every night during pre-1.0 minor cycles.
- Keep `cargo-semver-checks` strictly in `.github/workflows/release.yml`'s unprivileged `package` job (`release.yml:51-64`), excluding any `nightly.yml` check (avoiding the complexity of guarding it behind conventional-commit breaking markers).
- Do not add `cargo-semver-checks` to `flake.nix:27-39`'s default dev shell; invoke it on demand with `nix shell --inputs-from . nixpkgs#cargo-semver-checks -c cargo-semver-checks check-release --package klaw` (matching `justfile:27-49`'s `nix shell --inputs-from .` pattern; the locked `nixpkgs#cargo-semver-checks` is `0.51.0`).
- Because `release.yml` runs after a release PR bumps `Cargo.toml`, comparing the bumped `Cargo.toml` version against crates.io permits intentional `0.7.0 -> 0.8.0` minor breaks while failing loudly on accidental `0.7.0 -> 0.7.1` patch breaks.

### 2. SLSA v1 `.crate` provenance attestation in `release.yml`

- Preserve the existing trust boundary in `.github/workflows/release.yml:51-85`: `package` stays unprivileged (`contents: read`) and runs Nix + `cargo package --locked --all-features`; `publish` holds `environment: crates-io` and `id-token: write`, avoids Nix and build scripts, and runs system `cargo publish --locked --no-verify`.
- In `publish`, before `cargo publish --locked --no-verify`, stage the `.crate` archive locally with `cargo package --locked --no-verify` (which packages without running build scripts), compute its SHA-256 digest (`target/package/klaw-<version>.crate`), and expose it as a `publish` job output (`outputs.sha256`). Keep `publish` free of post-upload fallible steps and free of `attestations: write`, and do not pass `.crate` bytes from `package` to `publish` or `attest`.
- Add a separate `attest` job (`needs: [plan, publish]`, `if: github.repository_owner == 'kixel-ai' && github.ref == 'refs/heads/main' && needs.plan.outputs.publish == 'true'`, `permissions: { contents: read, id-token: write, attestations: write }`, no `crates-io` environment) so a transient index, CDN, or Sigstore failure cannot block `github-release` (`needs: [plan, publish]`) and can be retried cleanly with **Re-run failed jobs** without re-running `cargo publish`:
  1. Poll `https://index.crates.io/kl/aw/klaw` (with bounded attempts and per-request timeouts, since `cargo publish` can exit before the sparse index updates) until `klaw` `<version>` appears with a 64-hex-char `cksum`, and assert that `cksum` equals `needs.publish.outputs.sha256`.
  2. Download `https://static.crates.io/crates/klaw/klaw-<version>.crate` to `$RUNNER_TEMP` and verify its `sha256sum` matches `cksum`.
  3. Inspect `klaw-<version>/.cargo_vcs_info.json` inside the downloaded archive and assert `git.sha1 == GITHUB_SHA` and that `git.dirty` is absent or `false`.
  4. Sign the verified downloaded `.crate` archive with a SHA-pinned `actions/attest-build-provenance` (or `actions/attest`). Because `klaw` publishes a single crate directly from `GITHUB_SHA` without `release-plz` or a GitHub App token, keep the verification helper minimal (a small `.github/scripts/` shell script rather than `kixel-ai/rind`'s multi-crate `sh/cargo-publish.sh` + `sh/crate-subject.sh` + `sh/crate-provenance.sh`, referencing `kixel-ai/rind` only for the index-polling and `.cargo_vcs_info.json` checks).
- Ensure `actionlint`, `zizmor --offline --quiet .github` (`quest.toml:38-45`), `shfmt`, and `shellcheck` (`quest.toml:19-35`) all pass with zero warnings.

### 3. Release documentation

- Update `CONTRIBUTING.md:27-39` (`# Releases`) to document that `package` runs `cargo-semver-checks` against crates.io before publishing, `attest` verifies the uploaded `.crate` archive and attaches a SLSA v1 build-provenance attestation, and **Re-run failed jobs** retries `attest` or `github-release` independently if either fails after `publish`.

### Verification

- Run `just ci` (`lint`, `actionlint` including `zizmor --offline --quiet .github`, `quest-check`, etc.).
- Verify `nix shell --inputs-from . nixpkgs#cargo-semver-checks -c cargo-semver-checks check-release --package klaw` works against the locked nixpkgs (`0.51.0`) and confirm its exit behavior on a breaking change under a patch bump vs. a minor bump.
- Unit-test the `.crate` verification script locally against a packaged archive: confirm pass on matching checksum + clean `git.sha1 == GITHUB_SHA`, and loud failure on mismatched checksum, mismatched `sha1`, or dirty VCS metadata.

## Closes

- https://github.com/kixel-ai/klaw/issues/151
