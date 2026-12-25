# [S] Schedule nightly CI workflow and adopt setup-nix

## Goal

Run `quest.toml`'s `nightly` test tier (`advisories`, `tlc-oracle`, and future `eval-check`) automatically on a daily schedule with failure alerting through `alert.yml`, and replace the stale local `.github/actions/nix/action.yml` composite action with `kixel-ai/quest/.github/actions/setup-nix` so Nix jobs accept the flake's binary-cache `nixConfig` and use `max-jobs = auto`.

Non-goals: moving `advisories` or `tlc-oracle` into `tier = "gate"`; adding macOS or Windows nightly matrices; modifying `queue-build.yml` (owned by `/quest/m0/ci-queue-and-release-speed.md`).

## Plan

Settled design choices:

- **Direct `nightly.yml` using `setup-nix` + `setup-mbx`**: ✅ Add `.github/workflows/nightly.yml` running `nix develop --command quest test --tier nightly --all --report "$RUNNER_TEMP/quest-report"` on `ubuntu-latest` (`schedule` + `workflow_dispatch`), pinning `kixel-ai/quest/.github/actions/setup-nix` and `kixel-ai/quest/.github/actions/setup-mbx` (`auth: oidc`) to the latest `kixel-ai/quest` release tag commit (`v0.39.33`, `7248306aa0b4ee346a2610e15f11fad87df0eb2e`, or newer release at implementation time), posting results via `quest ci post` in a separate `post` job (or `continue-on-error: true` per `kixel-ai/quest` `docs/github-actions.md`), and listing `Nightly` in `.github/workflows/alert.yml` (rejected: calling `kixel-ai/quest/.github/workflows/platform.yml` with `batch.yml` checkpointing, which adds unnecessary `actions: write` checkpoint-artifact complexity for a small Linux-only nightly tier; leaving nightly manual-only).
- **Replace local `.github/actions/nix` in the same PR**: ✅ Swap `./.github/actions/nix` in `.github/workflows/release.yml` (its sole caller) to `kixel-ai/quest/.github/actions/setup-nix@<pinned-sha>` and delete `.github/actions/nix/action.yml` (rejected: maintaining a duplicate local Nix installer missing `accept-flake-config = true` and `max-jobs = auto`).

### Implementation

1. **Add `.github/workflows/nightly.yml`**:
   - Name: `Nightly`.
   - Triggers: `schedule` (`cron: "0 7 * * *"`, or another low-contention UTC slot) and `workflow_dispatch`.
   - Top-level `permissions: { contents: read }` and `concurrency: { group: nightly-${{ github.ref }}, cancel-in-progress: false }`.
   - `nightly` job (`if: github.repository == 'kixel-ai/klaw' && github.ref == 'refs/heads/main'`, `runs-on: ubuntu-latest`, `timeout-minutes: 30`, `permissions: { contents: read, id-token: write }` for OIDC `setup-mbx` on protected `main`, matching `kixel-ai/quest` `docs/github-actions.md` and `moq-dev/kodecs`'s `nightly.yml`):
     - `actions/checkout` (pinned SHA, `persist-credentials: false`, `fetch-depth: 0`, `filter: blob:none` so scheduled `main` runs can seed `mbx` manifests).
     - `kixel-ai/quest/.github/actions/setup-nix@<pinned-sha>`.
     - `kixel-ai/quest/.github/actions/setup-mbx@<pinned-sha>` with `auth: oidc`.
     - Record start timestamp, run `nix develop --command quest test --tier nightly --all --report "$RUNNER_TEMP/quest-report"`, and post the run status/report with `continue-on-error: true` via `nix develop --command quest ci post --job nightly ...` (`QUEST_INGEST_URL: https://kixel.quest`).
2. **Wire `Nightly` alerts (`.github/workflows/alert.yml`)**:
   - Update `on.workflow_run.workflows` from `[Release]` to `[Nightly, Release]` so failed scheduled/dispatched nightly runs on `main` alert automatically.
3. **Adopt `setup-nix` and remove `.github/actions/nix` (`.github/workflows/release.yml`, `.github/actions/nix/action.yml`)**:
   - Replace `- uses: ./.github/actions/nix` in `jobs.package` of `.github/workflows/release.yml` with `- uses: kixel-ai/quest/.github/actions/setup-nix@<pinned-sha>` (leaving `package` permissions read-only and `publish` OIDC isolation untouched).
   - Delete `.github/actions/nix/action.yml`.

### Verification

- Run `just ci` (`actionlint` and `zizmor --offline --quiet .github` must pass with zero warnings on all workflows, plus `quest-check`).
- Run `nix develop --command quest test --tier nightly --all` locally to confirm the exact command invoked by `nightly.yml` succeeds on the current checkout.
- Verify no remaining references to `.github/actions/nix` exist anywhere in the repository.

Public API: none. Wire: none.

## Closes

- [#109](https://github.com/kixel-ai/klaw/issues/109)
- [#108](https://github.com/kixel-ai/klaw/issues/108)

## Related

- [Check overlapping fairness classes against TLC](/quest/m1/tlc-overlapping-fairness.md) - extends `[tests.tlc-oracle]` executed by `nightly.yml`
- [Build 5-task cold-start coding-agent eval harness](/quest/m2/cold-start-agent-eval.md) - adds `[tests.eval-check]` to the `nightly` tier executed by `nightly.yml`
- [Speed up CI queue, remote task cache, release gating, and Dependabot](/quest/m0/ci-queue-and-release-speed.md) - also edits `.github/workflows/release.yml`
- [Fix crates.io/docs.rs metadata, CHANGELOG, doc CI gate, and GitHub Release tags](/quest/m1/v0.7/registry-and-release-hygiene.md) - also edits `.github/workflows/release.yml`
