# [XS] Alert when a scheduled or release workflow hits its time limit

## Goal

Update `.github/workflows/alert.yml` to alert when a monitored `main` workflow (`Release`, and `Nightly` once landed) ends because a job hits `timeout-minutes` (reported by GitHub as `conclusion: cancelled`), while still ignoring manual cancellations.

Non-goals: adding `stable`, `release`, or tag branches to `alert.yml` (`klaw` cuts releases from `main` in `release.yml`, not from tag pushes or release branches); changing job `timeout-minutes` limits.

## Plan

Settled design choices:

- **Wait for a tagged `kixel-ai/quest` release carrying `540f8912`**: ✅ Pin `kixel-ai/quest/.github/workflows/ci-alert.yml` to the first `kixel-ai/quest` release tag newer than `v0.39.33` that includes commit `540f89125107521a6e56d93773e1d52dbf509cbb`, matching `klaw`'s convention of pinning `kixel-ai/quest` workflows and actions to release tags (rejected: pinning an untagged commit SHA on `kixel-ai/quest`'s `main`; leaving job-timeout cancellations silently unalerted).

### Implementation

1. **Update `.github/workflows/alert.yml`**:
   - Bump `uses: kixel-ai/quest/.github/workflows/ci-alert.yml@<sha> # <tag>` from `v0.39.32` (`5ca6f8e2f526be3ce4ded60a8007f51839a92676`) to the verified `kixel-ai/quest` release tag commit carrying `540f89125107521a6e56d93773e1d52dbf509cbb`, following `kixel-ai/quest` `docs/github-actions.md#alert-on-ci-failures`.
   - Add `"cancelled"` to the `github.event.workflow_run.conclusion` allowlist in `jobs.alert.if` and update the comment above it to note that cancelled runs alert only when a job hits its time limit.
   - Grant `checks: read` under `jobs.alert.permissions` alongside `actions: read` and `contents: read` in the same PR (GitHub rejects the reusable workflow call if the caller grants fewer permissions than the callee declares).

### Verification

- Confirm `540f89125107521a6e56d93773e1d52dbf509cbb` is an ancestor of the pinned `kixel-ai/quest` release tag commit and that `jobs.alert.permissions` stays read-only (`actions: read`, `checks: read`, `contents: read`).
- Run `just ci` (`actionlint` and `zizmor --offline --quiet .github` must pass with zero warnings, plus `quest-check`).

Public API: none. Wire: none.

## Waiting

- kixel-ai/quest: wait for a release tag newer than v0.39.33 carrying commit `540f89125107521a6e56d93773e1d52dbf509cbb` (check with `gh api repos/kixel-ai/quest/releases/latest --jq .tag_name` and confirm `gh api repos/kixel-ai/quest/compare/540f89125107521a6e56d93773e1d52dbf509cbb...<tag> --jq .status` returns `ahead` or `identical`)

## Closes

- [#124](https://github.com/kixel-ai/klaw/issues/124)

## Related

- [Schedule nightly CI workflow and adopt setup-nix](/quest/m0/nightly-workflow-and-setup-nix.md) - adds `Nightly` to `.github/workflows/alert.yml`
