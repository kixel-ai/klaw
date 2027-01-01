# [M] Default-include Miri/TSan sweeps and fix mechanical guards

## Hosts

- linux - `just tsan` and `just site-browser-check` require Linux
- x86_64 - `just tsan` requires Linux x86-64

## Goal

Eliminate recurring sanitizer filter drift by replacing `justfile`'s hardcoded Miri/TSan test allowlists with default-included module sweeps, enforce `clippy.toml` on `site/wasm`, fix `just verify`'s macOS crash and missed inputs, and stop `test_manifests.py` from copying `src/` five times and spawning 101 Python subprocesses on every `src/` edit in the `fast` CI phase.

## Plan

- Decided 2027-01-01 (maintainer, `/quest-plan`): ✅ **Replace hardcoded Miri/TSan allowlists with default-included sweeps and fix `just verify` + `manifests.py` in one `m8` quest (absorbing the `justfile` sanitizer coverage item from dropped #270)** — manual test-name allowlists (currently 46 Miri + 13 TSan filters) have churned across #252, #261, #264, and #270 while still missing `history::threads::test`, `progress::test`, and `canonical_threads_report_what_one_thread_does` (rejected: adding more individual test names to the allowlists).
- **Flip `just tsan` and `just miri` from fail-open allowlists to default-included sweeps (`justfile`, `src/`):**
  - **TSan:** Run all unit tests in one `--lib` invocation (plus `--test integration -- progress::`), marking only genuinely TSan-unsuitable tests in-source with `#[cfg_attr(sanitize = "thread", ignore)]` (or minimal `--skip`), while keeping `tests/require-pass.awk` fail-closed.
  - **Miri:** Run the full `--lib` suite by default (marking only genuinely Miri-incompatible or too-slow tests in-source with `#[cfg_attr(miri, ignore)]`, reusing existing `cfg!(miri)` sizing, and parallelizing via `cargo miri nextest` or discovering top-level `--lib` modules rather than maintaining a hardcoded allowlist) so `hash::`, `search::`, `oracle::`, `history::threads::test`, `progress::test`, `canonical_threads_report_what_one_thread_does`, and future modules all run automatically. Keep the four `refinement::` `--test integration` Miri checks, the 16-seed `Bell`/`Crew` preemption sweep, and extend `site/wasm` Miri coverage to `abi` alongside `buffer`. Verify wall time stays well within CI budgets.
- **Fix `just verify` (`justfile`):**
  - On non-Linux hosts where Chromium is absent, print a `NOT VERIFIED: site-browser-check` banner (matching `tsan`) instead of crashing unconditionally on `^site/` diffs.
  - Gate `site-browser-check` on `picks site` (so `CHANGELOG.md`, `bench/compare/results.csv`, `examples/`, `llms.txt`, and `skills/klaw/SKILL.md` diffs trigger it too, not only `^site/`).
  - Expand the sanitizer `paths` and `shared` regexes to cover all sanitizer-tested modules (`matching/dense`, `audit`, `hash`, `progress`, `liveness/scc`) and synchronization primitives (`Barrier`, `Condvar`, `OnceLock`, `mpsc`, `std::ptr::`, `use std::thread;`).
- **Fix `.github/scripts/manifests.py`, `test_manifests.py`, and `site/wasm` Clippy enforcement (`quest.toml`, `site/wasm/`):**
  - Make `clippy.toml` actually apply to `site/wasm` (via `CLIPPY_CONF_DIR` in `quest.toml`/`justfile` or a verified `site/wasm/clippy.toml` check), and verify a disallowed `Mutex::lock` in `site/wasm` fails Clippy.
  - Fix `manifests.py` bugs: unwrap dict-form `[lints]` tables on the `deny`/`forbid` check, guard `task.is_dir()` on `eval/cold-start/tasks/`, validate `CHANGELOG.md` dates with `date.fromisoformat` and verify the current version is the first section (consistent with `site/build.py`), and tighten the raw-text lint and version-archaeology regexes so legitimate comments/decimals don't false-positive while string-literal `)` bypasses are caught.
  - Make `[tests.manifest-check]` genuinely fast in `phase = "fast"`: refactor `manifests.py` into an importable function `check(root)` so `test_manifests.py` runs in-process against a minimal synthetic fixture tree (zero 40k-LOC `src/` copies and zero 101 subprocess spawns), while still running `manifests.py` once against the real repo.
- **Verification:** Run `just fix`, `nix develop --command quest gate just ci`, `just miri`, `just tsan`, and `just verify` on a test diff (confirming macOS-safe fallback logic and real `manifest-check` wall-time drop).

## Related

- [revert-history-first-offer-lookahead.md](/quest/m0/revert-history-first-offer-lookahead.md) - supersedes dropped #270's lookahead parts
