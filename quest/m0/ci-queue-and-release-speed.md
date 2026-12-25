# [S] Speed up CI queue, remote task cache, release gating, and Dependabot

## Goal

Cut `Queue` CI wall time on non-Rust and failing PRs via remote cross-slot task caching, `phase = "fast"`, and `--fail-fast`, parallelize uncached doctests alongside `nextest`, eliminate Cargo target lock stalls across concurrent gate tasks, eliminate ~85% of no-op `Release` workflow runs (and their downstream `Alert` triggers), and stop Dependabot from opening broken `rust-toolchain` bumps that cannot update `flake.lock` — without weakening `main`'s `--all` pre-merge gate or changing `Queue / Check`'s required status context.

Non-goals: switching `queue-build.yml` away from `--all` (keep full gate coverage on `main`'s only pre-merge check and rely on remote + local task caching instead), dropping `nix develop` from `queue-build.yml` (self-hosted `ci-slot` runners provide `quest` and `just` from the flake), stripping IDE components (`rust-analyzer`, `rust-src`, `llvm-tools`) from `rust-toolchain.toml`, or modifying `kixel-ai/dotfiles` runner settings.

## Plan

Settled design choices:

- **Queue caching & fail-fast (keeping `--all`)**: ✅ Update `flake.lock`'s `quest` input past `kixel-ai/quest` commit `6545964` ([`kixel-ai/quest#2338`](https://github.com/kixel-ai/quest/pull/2338), which added `refs/heads/quest-queue/main/candidate` to `TRUSTED_CANDIDATES`), enable `[repo] task_cache = "public"` + `[repo] ci = false` (verified: no crate code or test reads `CI`), mark `[tests.test]`, `[tests.doctest]`, and `[tests.site]` with `cpu_features = true` (soundness for runtime AES-NI / ARMv8-AES dispatch via `Engine::detect()` in `src/hash.rs`), grant `id-token: write` on the protected `quest-queue/main/candidate` job in `queue.yml`/`queue-build.yml`, set `QUEST_GATE_PRIORITY: 1`, and run `nix develop --command just ci --fail-fast` (rejected: switching `queue-build.yml` to diff-only `--base "$BASE"` without a periodic full run on `main`, which risks missing undeclared `paths` inputs on `main`'s only pre-merge gate; calling `quest` directly via `nix develop --command quest`, which previously hit `./quest/` directory shadowing in [issue #58](https://github.com/kixel-ai/klaw/issues/58)).
- **Release gating**: ✅ Gate `.github/workflows/release.yml` `on.push` with `paths: ['Cargo.toml']` (keeping `workflow_dispatch`) and parse `Cargo.toml` in `plan` with `python3` `tomllib` instead of `cargo metadata` (rejected: running `cargo metadata` on every push to `main`, which triggered a 14s `rustup` auto-install of 5 toolchain components on 75 no-op pushes in 14 days).
- **Dependabot `rust-toolchain` ecosystem**: ✅ Remove the standalone `rust-toolchain` entry from `.github/dependabot.yml` (rejected: keeping broken automated PRs that cannot update `rust-overlay` in `flake.lock`, requiring manual takeover on 2 of 2 Rust releases — [PR #1](https://github.com/kixel-ai/klaw/pull/1) and [PR #92](https://github.com/kixel-ai/klaw/pull/92) -> [PR #95](https://github.com/kixel-ai/klaw/pull/95)).
- **Parallel Cargo lock contention**: ✅ Split `[tests.doctest]` out of `[tests.test]`, place fast checks (`lint`, `actionlint`, `deny`, `quest-check`) in `phase = "fast"`, and isolate Cargo build directories for concurrent `[tests.clippy]`, `[tests.doctest]`, and `[tests.site]` runs under gitignored `.tmp/` while still sharing `mbx`'s action cache (rejected: serializing `doctest` after `nextest` or letting `clippy`/`test`/`doctest`/`site` block each other on `target/.cargo-lock`).

### Implementation

1. **Bump `flake.lock`'s `quest` input so candidate runs publish remote task passes**:
   - Run `nix flake update quest` so `flake.lock` moves past `kixel-ai/quest` commit `6545964` ([`kixel-ai/quest#2338`](https://github.com/kixel-ai/quest/pull/2338), which added `refs/heads/quest-queue/main/candidate` to `TRUSTED_CANDIDATES`); the currently pinned `3347622ae0b5` predates candidate cache publishing and would skip/403 uploads on `quest-queue/main/candidate`.
2. **Gate and speed up `.github/workflows/release.yml`**:
   - Add `paths: ['Cargo.toml']` under `on.push` (keep `branches: [main]` and `workflow_dispatch`).
   - In `jobs.plan`, replace `cargo metadata --no-deps --format-version 1 --locked | jq ...` with `python3 -c 'import tomllib; print(tomllib.load(open("Cargo.toml", "rb"))["package"]["version"])'` so `plan` reads the version directly in milliseconds without invoking `rustup`.
   - Keep `jobs.package` and `jobs.publish` (and their OIDC isolation) unchanged.
3. **Enable remote task caching, fast phase, and parallel doctests in `quest.toml`**:
   - Under `[repo]`, add `task_cache = "public"` and `ci = false`.
   - Add `phase = "fast"` to `[tests.lint]`, `[tests.actionlint]`, `[tests.deny]`, and `[tests.quest-check]` so sub-second checks run and fail before `clippy`/`test`/`doctest`/`site` and never starve behind `test` under `quest gate`.
   - Add `cpu_features = true` to `[tests.test]`, `[tests.doctest]`, and `[tests.site]` so runtime AES-NI / ARMv8-AES dispatch (`Engine::detect()` in `src/hash.rs`) never reuses a pass across incompatible CPU feature sets.
   - Move `cargo test --locked --doc` out of `[tests.test]` into its own gate task:
     - `[tests.doctest]` with `tier = "gate"`, `cpu_features = true`, `paths = ["src/", "Cargo.toml", "Cargo.lock", ".cargo/"]`, `caches = ["mbx"]`, and `CARGO_TARGET_DIR=.tmp/target-doctest cargo test --locked --doc` so uncached `rustdoc` runs in parallel with `cargo nextest` without contending on `target/.cargo-lock`, and stays cached when only `tests/` or `examples/` change.
   - Isolate `[tests.clippy]` (`CARGO_TARGET_DIR=.tmp/target-clippy`) and `[tests.site]` (`CARGO_TARGET_DIR=.tmp/target-site just site`, which `site/build.py`'s `subprocess.run` inherits) so concurrent `clippy`, `test`, `doctest`, and `site` runs never block each other on `target/.cargo-lock`.
4. **Update `justfile`, `.github/workflows/queue.yml`, and `.github/workflows/queue-build.yml`**:
   - Keep exact job names `Queue` (`queue.yml`) and `Check` (`queue-build.yml`) so `main`'s required status context `Queue / Check` (enforced by `kixel-ai/dotfiles` `repo-settings`) is preserved.
   - In `justfile`, update `just test *args` to `quest test --all --only test --only doctest {{ args }}` so `just test` continues to run doc tests (keeping `just ci *args` as `quest test --tier gate --all {{ args }}`).
   - In `queue.yml`, add `permissions: { contents: read, id-token: write }` on `jobs.build`.
   - In `queue-build.yml`:
     - Keep top-level `permissions: { contents: read }` and add job-level `permissions: { contents: read, id-token: write }` on `jobs.check` (protected candidate ref only; mirrors `kixel-ai/rind`).
     - Set `QUEST_GATE_PRIORITY: 1` on the check step so queue builds never wait behind background host load.
     - Run `nix develop --command just ci --fail-fast` (keeping shallow `actions/checkout` and full `--all` gate coverage backed by remote + local task caching).
5. **Fix `.github/dependabot.yml` and update `CONTRIBUTING.md`**:
   - Remove the `rust-toolchain` update block from `.github/dependabot.yml` with a brief comment explaining that Rust toolchain bumps must update `rust-overlay` in `flake.lock` in the same PR.
   - Update `CONTRIBUTING.md`'s Landing and Releases notes to document remote task caching, `--fail-fast`, and `Cargo.toml`-gated releases.

### Verification

- Verify `nix develop --command quest --version` matches the updated `flake.lock` rev containing `TRUSTED_CANDIDATES` (`refs/heads/quest-queue/main/candidate`).
- Run `actionlint` and `zizmor --offline --quiet .github` (confirming `id-token: write` on the protected candidate job passes cleanly).
- Verify `quest test --explain-key test` and `quest test --explain-key doctest` show CPU features populated and no `CI` environment variable, while `doctest` excludes `tests/` and `examples/`.
- Verify `python3 -c 'import tomllib; print(tomllib.load(open("Cargo.toml", "rb"))["package"]["version"])'` matches `cargo metadata --no-deps --format-version 1 --locked | jq -er '.packages[] | select(.name == "klaw") | .version'`.
- Run `just ci --no-cache` and confirm `doctest` runs concurrently with `test`, no `Blocking waiting for file lock on build directory` stall appears between `clippy`/`test`/`doctest`/`site`, `mbx` still hits its action cache for the isolated `.tmp/target-*` directories (verify via `mbx explain` or warm rerun timings), and `just test` runs both `test` and `doctest`.

Public API: none. Wire: none.

## Related

- [Shard slow differential tests and bound multi-thread concurrency in nextest](/quest/m0/shard-slow-tests-and-nextest.md) - cuts `test` runtime after `doctest` and lock contention are removed from the critical path
- [Move public-API test suites to tests/*.rs and split src/lib.rs into internal modules](/quest/m1/split-lib-and-integration-tests.md) - cuts `test` compile time in parallel with these workflow speedups
