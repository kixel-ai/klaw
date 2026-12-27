# Commits

PRs into `main` land as squash commits, so the PR title becomes the commit subject.

- Use conventional-commit subjects (`feat: ...`, `fix: ...`, `chore: ...`, `docs: ...`).
- Never commit compiled binaries or build output.

# PRs

Keep the body short and structured, not narrated.
Have at least these sections:

- **Problem**: a summary of the problem and why this PR is needed.
- **Approach**: a summary of the approach taken to solve the problem.
- **Impact**: a bullet point for every public API change.
- **Alternatives**: any alternative approaches considered.
- **Follow-ups**: any issues encountered or quests created.

# Landing

CI runs no checks on pull requests; `queue.yml` runs `just ci --fail-fast` on each merge candidate before landing to `main`.
`just ci` runs `quest.toml`'s gate tests, reusing a test's cached pass when the files it reads are unchanged; `just ci --no-cache` reruns them all.
Passes are also shared through Kixel Quest's remote task cache, which only `main` and its protected queue candidate publish to.
`just tlc-oracle` compares klaw's verdicts with TLC's on random graphs. It is in the nightly tier, as it fetches a JVM, so run it after changing what a search or property means.
`just rattle-parity` proves the standalone pure-Rattle checker, proves a downstream consumer, and compares safety, fair lassos, replay, and walks against Rust on x86-64 Linux.
Changes to search, rule, bound, or property semantics in `src/` must be mirrored in `rattle/klaw/` and checked with this recipe.
Dependabot runs nothing locally, so run `just ci` on its PR's head before landing it.
It opens no Rust toolchain bumps: update `rust-toolchain.toml` and `rust-overlay` (`nix flake update quest/rust-overlay`) in one PR.
The admin bypass of `main`'s rulesets is for emergencies.

# Releases

`release.yml` publishes `klaw` to crates.io on each push to `main` that changes `Cargo.toml` (or manual dispatch on `main`), whenever it holds a version crates.io lacks.
The unprivileged `package` job runs `cargo-semver-checks` against crates.io. Before 1.0, a breaking change requires a minor version bump.
The `publish` job stages and hashes the `.crate` before uploading it. Both Cargo commands use `--no-verify` so build scripts never run beside the OIDC token.
crates.io trusts only `.github/workflows/release.yml` in the `crates-io` environment, which only `main` may deploy to.

Record notable changes in `CHANGELOG.md`. A release's PR bumps `Cargo.toml` and dates that version's `## [X.Y.Z]` section, and a new minor version also updates `llms.txt` and each `eval/cold-start/tasks/*/starter/Cargo.toml`; packaging fails before anything is published if the section is missing or empty.
`site/wasm/` is a workspace of its own, so a change to klaw's version or dependencies also needs `cargo update --manifest-path site/wasm/Cargo.toml --workspace`; the `site` test fails without it.
A fix that leaves `Cargo.toml` alone starts no release, so dispatch `release.yml` on `main` once it lands.

After publishing, `attest` checks the downloaded `.crate` against the staged SHA-256, the crates.io index checksum and the clean release commit, then signs a SLSA v1 build provenance attestation.
In parallel, `github-release` tags the published commit `vX.Y.Z` and cuts a GitHub Release from that section, doing nothing if the tag exists.
If either job fails, use **Re-run failed jobs** on the same run to retry it independently without repeating `cargo publish`. A new run finds the version on crates.io and skips both jobs.
