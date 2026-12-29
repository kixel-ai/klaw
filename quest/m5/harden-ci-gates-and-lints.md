# [S] Enforce unsafe/dep lints and promote eval-check and tlc-oracle to gate

## Goal

Turn core `AGENTS.md` safety and dependency rules into mechanical gate checks and promote `eval-check` and `tlc-oracle` from `nightly` into path-scoped `tier = "gate"` (keeping `site` in `nightly` per [PR #189](https://github.com/kixel-ai/klaw/pull/189)) so unverified `unsafe`, stray runtime dependencies, broken cold-start evals, and semantic regressions against TLC can never land on `main`.

## Plan

- Decided 2026-12-29 (maintainer, `/quest-plan`): ✅ **Enforce `unsafe_code` + `hashbrown`-only deps mechanically in gate, and promote `eval-check` + `tlc-oracle` to path-scoped `tier = "gate"` while keeping `site` in `nightly` per PR #189** — catches PR #208-style unwind-unsound `unsafe`, API breakages in `eval/cold-start/`, and TLC semantic regressions before landing while respecting `quest test`'s `paths` cache and avoiding WASM drag on `src/` PRs (rejected: keep `eval-check` and `tlc-oracle` nightly-only; add only root lints without gate promotion).
- Root `Cargo.toml` lints:
  - Add `[lints.rust]` `unsafe_code = "deny"`.
  - Under `[lints.clippy]`, upgrade `allow_attributes_without_reason = "deny"` and add `undocumented_unsafe_blocks = "deny"` (matching `site/wasm/Cargo.toml`).
  - Place a tightly scoped `#[allow(unsafe_code, reason = "CPU-detected AES SIMD intrinsics with verified safety preconditions")]` as the only `unsafe` allow inside `src/` (`src/hash/aes.rs`, after `/quest/m4/fix-history-engine-and-tests.md` removes the raw-pointer `unsafe` in `src/history/threads.rs`), plus reasoned `#[allow(unsafe_code, reason = "counting GlobalAlloc test harness")]` on the counting-allocator integration test binaries (`tests/trace.rs` and any planned `tests/memory_budget.rs`) since package-level `[lints.rust]` applies to `--all-targets`.
- Mechanical `hashbrown`-only normal dependency check:
  - Enforce in `deny.toml` or a fast `quest.toml` gate check (e.g., `cargo tree --edges normal --depth 1` / manifest check) that `klaw` declares only `hashbrown` under `[dependencies]` and zero `[features]`.
- Path-scoped `tier = "gate"` promotion in `quest.toml`:
  - Change `[tests.eval-check]` and `[tests.tlc-oracle]` from `tier = "nightly"` to `tier = "gate"`, keeping their tight `paths` lists so doc/quest-only PRs hit cache in 0s.
  - Keep `[tests.site]` in `tier = "nightly"` (per PR #189).
  - Verify `queue-build.yml` (`public-linux-arm64`) and `nightly.yml` (`ubuntu-latest` x86_64) both run `eval-check` and `tlc-oracle` cleanly (and update `nightly.yml`'s `rust` suite skip list if needed so it doesn't duplicate work across matrix jobs).
- Update `AGENTS.md` and `CONTRIBUTING.md` so they no longer list `just tlc-oracle` or `just eval-check` as manual pre-push extras once `just ci` covers them.
- Verify with `nix develop --command quest gate just ci` and `just site-check`.

## Required

- [/quest/m4/fix-history-engine-and-tests.md](/quest/m4/fix-history-engine-and-tests.md) - removes raw-pointer `unsafe` from `src/history/threads.rs` so `unsafe_code = "deny"` applies cleanly outside `src/hash/aes.rs`
