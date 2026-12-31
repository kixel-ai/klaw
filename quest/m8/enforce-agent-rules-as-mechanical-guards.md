# [S] Enforce agent rules as mechanical guards and collapse blast-radius prose

## Goal

Replace prose rules in `AGENTS.md` with fail-closed mechanical checks in `clippy.toml`, `site/wasm/Cargo.toml`, `.github/scripts/manifests.py`, `quest.toml`, and `justfile` — confining `unsafe_code`, banning raw `Mutex::lock` / `RwLock::{read,write}` in library code, rejecting version-archaeology prose, and driving blast-radius nightly verification from `quest.toml` (`just verify`) instead of a hand-maintained table in `AGENTS.md`.

## Plan

- Decided 2026-12-31 (maintainer, `/quest-plan`): ✅ **Convert enforceable `AGENTS.md` prose into mechanical CI/Clippy/quest.toml guards and delete the corresponding prose** — enforces `unsafe` confinement, poison-safe mutex locking, version-archaeology bans, and blast-radius test selection at check time instead of relying on agent memory (rejected: keep manual rules in `AGENTS.md`).
- **Confine `unsafe_code` across both workspaces (`site/wasm/Cargo.toml`, `.github/scripts/manifests.py`):**
  - Add `[lints.rust] unsafe_code = "deny"` and upgrade `allow_attributes_without_reason = "deny"` in `site/wasm/Cargo.toml:18-20`, adding scoped `#[allow(unsafe_code, reason = "...")]` only on `site/wasm/src/abi.rs` and `site/wasm/src/buffer.rs` (and `buffer/test.rs`).
  - Add a fail-closed check in `.github/scripts/manifests.py` (updating `[tests.manifest-check]` `paths` in `quest.toml` to include `src/` and `site/wasm/src/`, or placing the scan in `[tests.lint]`) using a whitespace-tolerant, multi-line match covering `#!?\[\s*(?:allow|expect|cfg_attr\s*\([^]]*,\s*(?:allow|expect))\s*\([^]]*\bunsafe_code\b` (matching wrapped attributes like `src/hash/aes.rs:3-6`, `expect(unsafe_code)`, and lint lists) so `unsafe_code` suppressions appear only in `src/hash/aes.rs` and `site/wasm/src/{abi,buffer}.rs` (plus `site/wasm/src/buffer/test.rs`).
- **Forbid raw `Mutex::lock` / `RwLock::{read,write}` in library code (`clippy.toml`, `src/history/key.rs`, `quest.toml`):**
  - Route `src/history/key.rs:140` through `crate::parallel::crew::lock` so `src/parallel/crew.rs:33` is the single poison-recovering mutex helper in `src/`.
  - Add `clippy.toml` with `disallowed-methods` for `std::sync::Mutex::lock`, `std::sync::RwLock::read`, and `std::sync::RwLock::write`, with `#[allow(clippy::disallowed_methods, reason = "central poison-recovering lock helper")]` on `crate::parallel::crew::lock`. Run `cargo clippy --locked --lib -- -D warnings` with `clippy.toml` active (or set `allow-in-tests` if supported by the pinned Rust toolchain; otherwise allow in test modules only) so production code in `src/` cannot reintroduce `.lock().unwrap()` poison races while tests stay ergonomic.
- **Ban version-archaeology prose mechanically (`[tests.lint]` or `.github/scripts/manifests.py`):**
  - Fail closed on case-insensitive `(?i)\b(?:in|since|gone since|before)\s+`?v?0\.\d` in `src/`, `README.md`, `llms.txt`, `skills/klaw/SKILL.md`, `AGENTS.md`, or `VISION.md` (excluding `CHANGELOG.md` and `quest/`), and remove the `"and version-archaeology prose"` clause from `AGENTS.md` once the guard is live.
- **Make `quest.toml` + `just verify` drive blast-radius verification without breaking nightly or over-running sanitizers (`quest.toml`, `justfile`, `AGENTS.md`, `CONTRIBUTING.md`):**
  - Add `platforms = ["linux/x86_64"]` on `[tests.tsan]` (`quest.toml:232-236`) and `os = ["linux"]` on `[tests.bench-regress]` (`quest.toml:147-149`). Do **not** add a separate `[tests.site-browser]` nightly task (so `.github/workflows/nightly.yml`'s `rust` suite skip list and cached `site` step cannot break or test stale `.tmp/klaw-site` assets).
  - Add a `just verify` recipe in `justfile` that diffs against the merge base and:
    - runs `quest test --tier nightly --skip advisories --skip bench-regress --skip miri --skip tsan --skip site` (selecting `fuzz-smoke` only when its `paths` changed);
    - when `[tests.site]` paths changed, runs `just site-check` (uncached, staging fresh `.tmp/klaw-site`) and, if `site/` itself changed, chains `just site-browser-check`;
    - when concurrency/`unsafe` paths changed (`src/parallel.rs`, `src/parallel/`, `src/liveness/threads.rs`, `src/liveness/flood.rs`, `src/history/threads.rs`, `src/history/key.rs`, `src/coverage.rs`, `src/chunks.rs`, `src/tasks.rs`, `src/hash/aes.rs`, `site/wasm/src/`) or any changed Rust file matches `Atomic|Mutex|RwLock|UnsafeCell|thread::|\bunsafe\b`, runs `just miri` and either runs `just tsan` (on `linux/x86_64`) or prints a loud notice that `just tsan` requires `linux/x86_64` — staying fail-closed on new concurrent files while avoiding full Miri/TSan sweeps on unrelated doc edits.
  - Collapse the manual blast-radius bullet list in `AGENTS.md` to `just verify` (plus paired `bench/compare` on hot-path changes) and update `CONTRIBUTING.md`'s command table to match.
- **Verification:** Add negative self-tests (including a multi-line wrapped `#[allow(\n\tunsafe_code,\n\treason = "..."\n)]` case, an `#[expect(unsafe_code)]` case, and a backticked ``Since `0.9.0` `` case) confirming each guard fails closed before reverting, verify `quest check`, `nix develop --command quest gate just ci`, `just site-check`, and `just verify` on clean and diffed trees.

## Required

- [/quest/m0/fix-liveness-threads-poison-and-determinism.md](/quest/m0/fix-liveness-threads-poison-and-determinism.md) - removes the remaining `.lock().unwrap()` calls in `src/liveness/threads.rs` before enabling `clippy::disallowed_methods`

## Related

- [/quest/m0/fail-closed-miri-tsan-filters.md](/quest/m0/fail-closed-miri-tsan-filters.md) - ensures Miri and TSan filters fail closed on zero matched tests
- [/quest/m8/harden-ci-and-release-gates.md](/quest/m8/harden-ci-and-release-gates.md) - also updates `quest.toml` CI gates and `miri`/`tsan` paths
