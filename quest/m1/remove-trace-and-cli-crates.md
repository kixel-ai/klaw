# [M] Delete unpublished klaw-trace and klaw-cli crates and decouple site/wasm

## Goal

Remove ~9,000 LOC of unpublished speculative tooling (`crates/klaw-trace` and `crates/klaw-cli`), return the repository root to a single-crate `klaw` package, and decouple `site/wasm` so it emits the minimal playground JSON `site/site.js` needs directly from `klaw`.

Non-goals: redesigning the `klaw.kixel.me` playground UI or changing the 3 live playground models' visible behavior.

## Plan

Decided 2026-12-27 (maintainer): ✅ delete `crates/klaw-trace` and `crates/klaw-cli` and decouple `site/wasm` to emit its own small playground JSON (rejected: keeping both crates out of the main workspace/gate, or publishing `klaw.trace.v1` and `klaw-cli`).

### Concrete changes

1. **Decouple `site/wasm` from `klaw-trace`**
   - Remove the `klaw-trace` dependency from `site/wasm/Cargo.toml` and refresh `site/wasm/Cargo.lock`.
   - Replace `klaw_trace::{Exporter, Source, Observed, tasks}` usage in `site/wasm/src/driver.rs`, `site/wasm/src/models/{moq,ring,semaphore}.rs`, and `site/wasm/src/test.rs` with a small local serializer emitting the exact JSON fields `site/site.js` consumes (`outcome`, `rule`, `bound`, `missing`, `stats.distinct`, `elapsed_ms`, `path.stem`, `steps: [{ index, event, outputs, diff, tasks }]`, `witnesses: [{ name, steps }]`).
   - Because `site/wasm` owns all three concrete model types (`moq`, `ring`, `semaphore`), emit per-step field diffs directly from typed state comparisons instead of parsing `Debug` strings.
   - Keep `site/site.js` rendering identical (update `valueText` only if the local JSON simplifies `$type`/`$raw` wrappers) and verify all `site/wasm` tests and `just site` pass within `MAX_WASM`.
2. **Delete `crates/klaw-trace` and `crates/klaw-cli`**
   - Remove `crates/` completely.
   - Remove `[workspace] members` for `crates/*` in root `Cargo.toml` (keep `exclude = ["site/wasm"]` and root lints clean).
3. **Update build, CI, and docs**
   - Remove `crates/` paths, `--workspace` assumptions where unnecessary, and the `klaw-trace` / `klaw-cli` example commands from `quest.toml`.
   - Remove the `klaw-trace` and `klaw-cli` links from `README.md`.
   - Remove the `[Unreleased]` bullets for `crates/klaw-trace` and `crates/klaw-cli` from `CHANGELOG.md`.
4. **Verify**
   - Run `just ci` AND explicitly run the full `site/wasm` suite (since the sibling prune quest removes `site` from `just ci`):
     - `cargo test --manifest-path site/wasm/Cargo.toml --locked`
     - `cargo clippy --manifest-path site/wasm/Cargo.toml --locked --all-targets -- -D warnings`
     - `cargo clippy --manifest-path site/wasm/Cargo.toml --locked --target wasm32-unknown-unknown -- -D warnings`
     - `just site` (or `just site-check` if already present), confirming `klaw_playground.wasm` stays under its 500 KiB budget and shrinks appreciably.
