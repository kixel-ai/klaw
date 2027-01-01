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
Passes are shared through Kixel Quest's remote task cache, which only `main` and its protected queue candidate publish to.

| Command | Tier | What it runs |
| :--- | :--- | :--- |
| `just ci` | Gate | Every gate test in `quest.toml` (including `wasm-check`, `bench-check`, and `tlc-oracle-fixtures`), skipping cached passes for unchanged inputs (`--no-cache` reruns all) |
| `just check` / `just test` | Gate | Subset: lint/manifest/Clippy/doc/quest checks, or unit/integration/doctest/example suites (run `just --list` for all recipes) |
| `just tlc-oracle-fixtures` | Gate | Runs live TLC against the generated inputs and checks the snapshot byte for byte, independently of klaw |
| `just eval-check` | Nightly and release | Grades `eval/cold-start/`'s reference models against this checkout |
| `just tlc-oracle` | Nightly and release | Compares live TLC with both klaw and the snapshot (fetches a JVM) |
| `just fix` | Local | Formatters (`quest fmt`), `cargo shear --fix`, and `cargo sort --no-format` |
| `just verify` | Nightly | The checks this branch's diff calls for: affected gate tests, `eval-check` for changes under `eval/cold-start/` or to the root `Cargo.toml`, `fuzz-smoke`, `site-check` and `site-browser-check`, and, for concurrent or `unsafe` code, `miri` and `tsan` (`just verify <ref>` diffs against another base) |
| `just fuzz-smoke` | Nightly | Replays configurable graph, property, `Refinement`, History, Tasks, progress, and panic cases |
| `just site-check` | Nightly | Tests and lints `site/wasm/` and builds the staged `klaw.kixel.me` assets |
| `just site-browser-check` | Nightly | Serves the staged assets in headless Chromium, checks every playground model and the JavaScript-disabled fallback, and verifies same-origin requests |
| `just miri` | Nightly | Runs every unit test of klaw and `site/wasm/` not ignored with a reason, and a few refinement integration tests, under Miri. Sweeps preemption seeds for worker wakeups. Run after changing unsafe or lock-free code. Size a slow test with `cfg!(miri)`, and exclude one only with `#[cfg_attr(miri, ignore = "reason")]`. |
| `just tsan` | Nightly | Runs every unit test, and the progress integration tests, under ThreadSanitizer on Linux x86-64. |

The gate's `test` task runs all integration targets except the nightly `fuzz` target. On every source change,
`tests/tlc_oracle.rs` checks all 1,292 generated TLA+ module/config digests and compares klaw's answers with the
saved TLC verdicts without a JVM. The live fixture check is cached across source-only changes. After intentionally
changing the cases, run `KLAW_UPDATE_TLC_SNAPSHOT=1 just tlc-oracle` and review the diff in
`tests/fixtures/tlc-verdicts.txt`. Regeneration requires agreement with live TLC.

Dependabot runs nothing locally, so run `just ci` on its PR's head before landing it. If it touches `site/wasm/`, also run `just site-check`.
It opens no Rust toolchain bumps: update `rust-toolchain.toml` and `rust-overlay` (`nix flake update quest/rust-overlay`) in one PR.
The admin bypass of `main`'s rulesets is for emergencies.

# Releases

`release.yml` publishes `klaw` to crates.io on each push to `main` that changes `Cargo.toml` (or manual dispatch on `main`), whenever it holds a version crates.io lacks.
The unprivileged `package` job runs `just eval-check tlc-oracle` on the release commit and `cargo-semver-checks` against crates.io. Both must pass before publishing. Before 1.0, a breaking change requires a minor version bump.
The `publish` job uses the Cargo version `rust-toolchain.toml` pins, without Nix so that job trusts less, then stages and hashes the `.crate`. Cargo packages again to upload, and `attest` fails if the bytes differ. Both Cargo commands use `--no-verify` so build scripts never run beside the OIDC token.
crates.io trusts only `.github/workflows/release.yml` in the `crates-io` environment, which only `main` may deploy to.

Record notable changes in `CHANGELOG.md`. A release's PR bumps `Cargo.toml` and dates that version's `## [X.Y.Z]` section. Packaging fails if the section is missing or empty.
Open the section with a one- or two-sentence summary, which `just ci` requires and `klaw.kixel.me` shows.
A new minor version also updates `llms.txt` and each `eval/cold-start/tasks/*/starter/Cargo.toml`.
`just ci` checks that each starter requires klaw's major.minor version and that `site/wasm/Cargo.lock` records the exact version from the root manifest.
`site/wasm/` is a workspace of its own, so a change to klaw's version or dependencies also needs `cargo update --manifest-path site/wasm/Cargo.toml --workspace`. Run `just site-check` after that update because `just ci` does not run the nightly site test.
A fix that leaves `Cargo.toml` alone starts no release, so dispatch `release.yml` on `main` once it lands.

After publishing, `attest` checks the downloaded `.crate` against the staged SHA-256, the crates.io index checksum and the clean release commit, then signs a SLSA v1 build provenance attestation.
Once verified, `github-release` tags the published commit `vX.Y.Z` and cuts a GitHub Release from that section. It can finish a missing release for an existing tag on that commit.
If a downstream job fails, use **Re-run failed jobs** on the original run. A fresh dispatch normally skips published versions. While `main` is still at the published commit, dispatch with `recover` to reproduce the archive and repeat verification, attestation, GitHub Release and site deployment without publishing. A different digest or commit stops recovery.

In parallel with `github-release`, `build-site` runs `just site-check` on the release without deployment secrets. To redeploy only the site, dispatch on `main` with the `tag` of a published GitHub Release in its history.
In both cases `deploy-site` uses the dispatch commit's Chromium verifier and Wrangler config to check and dry-run the staged assets before uploading them to `klaw.kixel.me`, then verifies the live endpoints. Older tags must build assets that pass the current checks.
Only the upload step receives the protected, `main`-only `site` environment's `CLOUDFLARE_ACCOUNT_ID` and `CLOUDFLARE_API_TOKEN`, scoped to `Individual Workers Editor` for the `klaw-kixel-me` Worker. For a local explicit upload, `just deploy-site` runs both checks before Wrangler uploads.
