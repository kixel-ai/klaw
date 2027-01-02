# [S] Wire unprivileged snek rs materialize, CI paths, and bench/eval support before migrating src

## Hosts

- linux - verifies offline `snek rs verify-package`, `cargo package`, `just eval-check`, `just bench-check`, and `release.yml` packaging flow

## Goal

Wire `build.rs`, `Cargo.toml` `include`, unprivileged `snek rs materialize` + `verify-package` in `.github/workflows/release.yml`, complete `quest.toml`/`justfile` path and sanitizer triggers, and `bench/compare/run.py` + `eval/cold-start/run.py` source copy lists against the minimal `rattle/klaw_core/` smoke crate **before** any production `src/` module moves to Rattle — so `main` stays continuously releasable, the crates.io OIDC `publish` job never runs `snek`, Nix, or build scripts, and no `rattle/klaw_core/` edit can ever bypass Rust tests or sanitizers.

Non-goals: adopting `snek release publish` (which currently hardcodes `<name>-v<version>` tags instead of `klaw`'s `v<version>` tags and skips SLSA attestation, while `kixel-ai/snek` `m20` is frozen pending `moq`/`kodecs` adoption); publishing a new crates.io version in this PR; migrating `src/liveness/*` algorithms yet (owned by [extract-klaw-core-graph-and-liveness-mir2rs.md](/quest/m10/extract-klaw-core-graph-and-liveness-mir2rs.md)).

## Plan

- Decided 2027-01-01 (orchestrator, `/quest-plan`): ✅ **Keep `src/generated/` gitignored and emitted by `build.rs` (`snek rs emit`) in git checkouts while materializing `src/generated/` strictly in the unprivileged `package` job for crates.io tarballs** — matches `snek/docs/proving.md` and `moq-dev/kodecs`, keeps git diffs free of generated Rust blobs, keeps crates.io consumers free of `snek`/Rattle, and preserves `CONTRIBUTING.md:46`'s trust boundary keeping `publish` free of Nix and build scripts (rejected: committing generated `.rs` into git; running `snek` or `verify-package` inside the `id-token: write` `publish` job).
- **1. Zero-`build-dep` `build.rs` & fail-closed packaging (`Cargo.toml`, `build.rs`, `.gitignore`, `justfile`):**
  - Supply the Snek pin from `devShells.rattle` to the default shell and any other shell compiling klaw from a Git checkout, including Miri and TSan. Keep packaged builds independent of Snek.
  - Add zero-`build-dep` `build.rs` that uses materialized `src/generated/` (verifying `src/generated/manifest.sha256` against `rattle/klaw_core/mir/rpkg.sha256`) when present in a packaged `.crate` tarball with no `snek` on `PATH`, and invokes `snek rs emit klaw_core --out $OUT_DIR/generated` in git checkouts. Wire the minimal smoke export into an internal `klaw_core` module (strictly scoping `#[allow(unsafe_code)]` to that generated include) with a unit test exercising it.
  - Update `Cargo.toml` `include` to ship `/build.rs`, `/rattle/klaw_core/mir/{rpkg.sha256,sources.sha256,cases.txt}`, and `/src/generated/**` when materialized, while keeping `/src/generated/` in `.gitignore`.
  - Add `just verify-package` (`snek rs verify-package klaw_core`) verifying that the materialized `.crate` tarball builds and passes tests offline with `snek` absent from `PATH`, including `--cfg mir2rs_scalar` and `wasm32-unknown-unknown`.
- **2. Preserve the `release.yml` OIDC trust boundary & `.cargo_vcs_info.json` attestation (`.github/workflows/release.yml`, `.github/scripts/verify-crate.sh`):**
  - Run `snek rs materialize klaw_core`, `snek rs verify-package klaw_core`, verify `git status --porcelain --ignored` contains **only** the materialized `src/generated/` files, then run `cargo package --locked --all-features --allow-dirty` and `cargo-semver-checks check-release --package klaw` **strictly inside the unprivileged `package` job** (which has no `id-token: write` and no crates.io credentials).
  - Record SHA-256 digests for `src/generated/**` (linked to the committed `rattle/klaw_core/mir/rpkg.sha256` in `src/generated/manifest.sha256`) and the staged `.crate` in a workflow artifact uploaded from `package` to `publish`.
  - For post-publish recovery, reuse the unprivileged `package` job's materialization and archive digest in place of `plan`'s standalone `cargo package`. Verify the reproduced archive against crates.io and the release commit while keeping `publish` skipped.
  - In the privileged `publish` job (`environment: crates-io`, `id-token: write`), install **neither Nix nor `snek`** and run **no build scripts**: download the `package` artifact, verify every materialized file's SHA-256 matches `manifest.sha256` and the expected `package` digest and that `git status --porcelain --ignored` lists only those exact `src/generated/` files, then run only `cargo package --locked --no-verify --allow-dirty` (checking its SHA-256 matches `package`) and `cargo publish --locked --no-verify --allow-dirty` — preserving `CONTRIBUTING.md:46`, `CHANGELOG.md` GitHub Releases, and `klaw.kixel.me` deploy verification.
  - Update `.github/scripts/verify-crate.sh:50-54` so `attest` accepts `"dirty": true` in `.cargo_vcs_info.json` **only** when every file in the downloaded `.crate` outside `src/generated/` matches the release commit verbatim and every file under `src/generated/` matches `src/generated/manifest.sha256` (whose `rpkg.sha256` equals the release commit's `rattle/klaw_core/mir/rpkg.sha256`), continuing to fail closed on any other dirty file or commit mismatch.
- **3. Close CI cache, sanitizer, benchmark, and eval blind spots (`quest.toml`, `justfile`, `.github/scripts/manifests.py`, `bench/compare/run.py`, `eval/cold-start/run.py`):**
  - In `quest.toml`, extend `paths` of **every** task that compiles `klaw` (`lint`, `manifest-check`, `clippy`, `wasm-check`, `x86-check`, `test`, `doc`, `doctest`, `bench-check`, `site`, `tlc-oracle`, `fuzz-smoke`, `eval-check`, `miri`, `miri-2`, `miri-smoke` if landed, `tsan`) to include `"rattle/klaw_core/"`, `"build.rs"`, and `"snek.toml"` so no edit to `rattle/klaw_core/` can ever reuse stale Rust passes.
  - In `justfile`, extend `just verify`'s diff trigger to include `rattle/klaw_core/` (`.rt` and `mir/*`) and `build.rs` so concurrent/unsafe Rattle-core edits always trigger Miri/TSan/fuzz verification.
  - Update `bench/compare/run.py:263` (filtering the `git archive BASE ...` path list via `git ls-tree` so `build.rs`, `snek.toml`, and `rattle/klaw_core/` are archived only when they exist at `BASE`, avoiding failures on older pinned baselines) and `eval/cold-start/run.py:352-356` (sandbox copy list) to include `build.rs`, `snek.toml`, and `rattle/klaw_core/` (or pre-materialized `src/generated/` for sandboxes without `snek` on `PATH`) so `just eval-check` and `bench-regress` never fail to build `klaw`.
  - Extend `.github/scripts/manifests.py` (and `test_manifests.py`) to check `mir/rpkg.sha256` / `mir/sources.sha256` freshness for `[rs]` Rattle crates, allowlist only the generated `mir2rs` module path alongside `src/hash/aes.rs` for `unsafe_code`, and assert zero extra runtime crates leak into `Cargo.toml`.
- **4. Verification:**
  - Run `actionlint` / `zizmor`, `just fix`, `nix develop --command quest gate just ci`, `just eval-check`, `just bench-check`, and a clean-`PATH` (no `snek`) dry-run exercising the full `package` → artifact → `publish` (`--no-verify --allow-dirty`) → `.github/scripts/verify-crate.sh` handoff (including a negative control confirming `verify-crate.sh` still rejects an unexpected dirty file outside `src/generated/`).

## Required

- [graduate-rattle-klaw-and-bootstrap-snek.md](/quest/m10/graduate-rattle-klaw-and-bootstrap-snek.md) - provides `snek.toml`, the `mir2rs` go/no-go gate, and the minimal `rattle/klaw_core/` smoke crate

## Related

- [consolidate-nightly-ci-jobs-and-add-pre-release-gate.md](/quest/m8/consolidate-nightly-ci-jobs-and-add-pre-release-gate.md) - pre-release verification gate
- [extract-klaw-core-graph-and-liveness-mir2rs.md](/quest/m10/extract-klaw-core-graph-and-liveness-mir2rs.md) - populates `rattle/klaw_core/` once this pipeline and CI path wiring are live
