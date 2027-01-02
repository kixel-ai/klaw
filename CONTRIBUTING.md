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
| `just release-check` | Local | Run the reference eval, live TLC, fuzz smoke and site check, plus full Miri and TSan on Linux x86-64. Other hosts print **NOT VERIFIED** for those two suites. |
| `just verify [<ref>]` | Nightly | Runs affected gate tests, fuzz, site, and `eval-check` checks selected by `quest.toml`. Concurrent, `unsafe`, recipe, toolchain, manifest, or nextest-profile changes also select the cached `miri-smoke` task. Pass a ref to change the diff base. |
| `just verify --full [<ref>]` | Nightly | Runs the same affected checks plus full Miri and, on Linux x86-64, TSan regardless of the diff. Nightly requires both Miri slices and TSan. Run the full sweeps before release. |
| `just miri-smoke` | Nightly | Checks worker wakeups with four preemption seeds, chunks, task wakers, panic recovery, portable hashing, the playground buffer under strict provenance, and the 32-bit playground ABI on `i686`. Pass `--no-cache` to force a fresh run. |
| `just fuzz-smoke` | Nightly and release | Replays configurable graph, property, `Refinement`, History, Tasks, progress, and panic cases |
| `just site-check` | Nightly | Tests and lints `site/wasm/` and builds the staged `klaw.kixel.me` assets |
| `just site-browser-check` | Nightly | Serves the staged assets in headless Chromium, checks every playground model and the JavaScript-disabled fallback, and verifies same-origin requests |
| `just miri` | Nightly | Runs every unit test of klaw and `site/wasm/` not ignored with a reason, and a few refinement integration tests, under Miri. Sweeps preemption seeds for worker wakeups. Run after changing unsafe or lock-free code. Size a slow test with `cfg!(miri)`, and exclude one only with `#[cfg_attr(miri, ignore = "reason")]`. |
| `just tsan` | Nightly | Runs every unit test and the progress integration tests under ThreadSanitizer on Linux x86-64. Some randomized tests use smaller samples under `cfg!(klaw_tsan)` with the same coverage assertions. |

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
The read-only `package` job checks the latest Nightly on `main` without filtering out in-progress or failed runs. That run must have completed and succeeded, started within 72 hours, and included every job in its last attempt, including every Miri slice and TSan.
It accepts that commit or a descendant with only documentation, skills, quest and klaw version edits. The [readiness check](.github/scripts/release_check.py) compares the parsed manifests and lockfiles. Changes to dependencies, build settings, workflows or Rust need a new Nightly.
If the latest Nightly is still running or queued, failed, timed out, was cancelled, is older than 72 hours, or is partial or unreadable, the gate stops without falling back to an older green run. Wait for an active Nightly to finish, dispatch **Nightly** on `main`, or re-run **all** jobs of the latest Nightly if it already targets the intended commit.
Once Nightly passes, re-run the failed release jobs only if `main` is still at the original release commit. A rerun keeps the old SHA. If `main` advanced, check that its current commit is the one to publish and dispatch a fresh **Release** on `main` after Nightly covers it.
For emergency hotfixes only, a manual release on `main` can set `skip_async_checks`. This skips the Nightly requirement and writes a warning to the log and run summary. It defaults to false and is unavailable on pushes.
Every new release still runs `just eval-check tlc-oracle fuzz-smoke` on the release commit and `cargo-semver-checks` against crates.io. Whenever `CHANGELOG.md`, `README.md`, `llms.txt`, `skills/`, `Cargo.toml`, `Cargo.lock`, or `site/wasm/Cargo.lock` changed since the verified Nightly (or `skip_async_checks` skipped Nightly), `package` also runs `just site-check site-browser-check` before publishing. All must pass before publishing. Before 1.0, a breaking change requires a minor version bump.
The `publish` job uses the Cargo version `rust-toolchain.toml` pins, without Nix so that job trusts less, then stages and hashes the `.crate`. Cargo packages again to upload, and `attest` fails if the bytes differ. Both Cargo commands (and `plan.recover`) use `--no-verify` so build scripts never run outside Nix or beside the OIDC token.
crates.io trusts only `.github/workflows/release.yml` in the `crates-io` environment, which only `main` may deploy to.

Record notable changes in `CHANGELOG.md`. A release's PR bumps `Cargo.toml` and dates that version's `## [X.Y.Z]` section. Packaging fails if the section is missing or empty.
Open the section with a one- or two-sentence summary, which `just ci` requires and `klaw.kixel.me` shows.
A new minor version also updates `llms.txt` and each `eval/cold-start/tasks/*/starter/Cargo.toml`.
`just ci` checks that each starter requires klaw's major.minor version and that `site/wasm/Cargo.lock` records the exact version from the root manifest.
`site/wasm/` is a workspace of its own, so a change to klaw's version or dependencies also needs `cargo update --manifest-path site/wasm/Cargo.toml --workspace`. Run `just site-check` after that update because `just ci` does not run the nightly site test.
A fix that leaves `Cargo.toml` alone starts no release. After the fix lands, run **Nightly** on `main` and dispatch `release.yml` there once it passes.

After publishing, `attest` checks the downloaded `.crate` against the staged SHA-256, the crates.io index checksum and the clean release commit, then signs a SLSA v1 build provenance attestation.
Once verified, `github-release` tags the published commit `vX.Y.Z` and cuts a GitHub Release from that section. It can finish a missing release for an existing tag on that commit.
If a downstream job fails, use **Re-run failed jobs** on the original run. A fresh dispatch normally skips published versions. While `main` is still at the published commit, dispatch with `recover` to reproduce the archive and repeat verification, attestation, GitHub Release and site deployment without publishing. A different digest or commit stops recovery.

In parallel with `github-release`, `build-site` runs `just site-check` on the release without deployment secrets. To redeploy only the site, dispatch on `main` with the `tag` of a published GitHub Release in its history.
In both cases `deploy-site` uses the dispatch commit's Chromium verifier and Wrangler config to check and dry-run the staged assets before uploading them to `klaw.kixel.me`, then verifies the live endpoints. Older tags must build assets that pass the current checks.
Only the upload step receives the protected, `main`-only `site` environment's `CLOUDFLARE_ACCOUNT_ID` and `CLOUDFLARE_API_TOKEN`, scoped to `Individual Workers Editor` for the `klaw-kixel-me` Worker. For a local explicit upload, `just deploy-site` runs both checks before Wrangler uploads.
