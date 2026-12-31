# [S] Close CI-gate x86_64 AES, bench-check, and release workflow holes

## Goal

Ensure the merge queue type-checks `x86_64` `unsafe` AES SIMD, gates the `klaw` benchmark harness without fetching `stateright`, tracks `.cargo/` in Miri/TSan cache paths, pins nightly benchmark dependencies, and restricts `deploy-site-manual` in `.github/workflows/release.yml` to `refs/heads/main`.

## Plan

- Decided 2026-12-31 (orchestrator, `/quest-plan`): ✅ **Split CI/release gates, site WASM/browser hardening, and cold-start eval grader fixes into three independent `[S]` quests** — they touch disjoint files and need distinct validation surfaces (rejected: bundle all three into one `[M]` quest).
- Decided 2026-12-31 (orchestrator, `/quest-plan`): ✅ **Check `x86_64` `unsafe` AES SIMD (`src/hash/aes.rs`) via a type-only `cargo check --target x86_64-unknown-linux-gnu` in the merge queue (or a native `x86_64` runner), never via emulation** — eliminates the `arm64`-only merge-queue blind spot on the crate's only `unsafe` module while respecting the native-only rule (rejected: emulate `x86_64` on `arm64`; leave `x86_64` unchecked until nightly).
- **Gate `x86_64` check and Miri/TSan paths in `quest.toml`:**
  - Add a path-scoped gate test running `cargo check --locked --target x86_64-unknown-linux-gnu` (adding the `x86_64-unknown-linux-gnu` rust std target in `flake.nix` if needed for cross-checking on `arm64`, or running on a native `x86_64` runner) so `src/hash/aes.rs`'s `x86_64` branch cannot break before merge.
  - Keep `[tests.site]` in `tier = "nightly"` (respecting the recorded PR #189 decision not to run `site/wasm` builds on every `src/` PR).
  - Add `".cargo/"` to `[tests.miri]` and `[tests.tsan]` `paths` (`quest.toml:229-236`).
- **Harden `bench-check` and `nightly.yml`:**
  - Split the `klaw`-only runner code in `bench/compare/main.rs` out from the `stateright`-dependent parts into its own module/file (either under `bench/compare/models/` or explicitly added to `[tests.bench-check]` `paths` in `quest.toml:134-144`) so `bench/check.py` compiles and checks the `klaw` benchmark harness `--offline` against the root `Cargo.lock` without referencing or fetching `stateright`.
  - Pin `bench/compare/run.py`'s generated workspace build (`Cargo.lock` / `--locked`) instead of resolving unpinned `hashbrown`/`stateright` deps live on every nightly, and fix `.github/workflows/nightly.yml:65-75` so a mid-run crash still uploads partial `samples.csv` instead of failing on missing `summary.json`.
- **Harden `.github/workflows/release.yml`:**
  - Add `github.ref == 'refs/heads/main'` to `deploy-site-manual`'s `if:` condition (`release.yml:213`) so `wrangler.jsonc` can never be read from a non-`main` branch under production Cloudflare credentials.
  - Pin the toolchain in `publish` (`release.yml:78-105`) with `setup-nix` (matching the other jobs) and avoid re-packaging between `cargo package` and `cargo publish` where Cargo supports it cleanly.
- **Verification:** Run `nix develop --command quest gate just ci` (including `actionlint`, `zizmor`, `bench-check`, `quest-check`).
