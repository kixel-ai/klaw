# [S] Add targeted paired mode and baseline binary caching to bench/compare

## Hosts

- linux - `bench/compare/run.py` measures Linux `VmHWM` and `wait4` `ru_maxrss`

## Goal

Cut per-run local benchmark CPU burn (from ~800+ CPU-s across 120 full `--regress` runs + double Stateright compilation down to a single targeted klaw-only case in ~15–40s with zero baseline recompilation on repeat runs) by adding `--pair` mode, auto-skipping Stateright in all klaw-only invocations, and caching compiled baseline binaries with a complete toolchain+manifest+flags cache key.

## Plan

- Decided 2027-01-01 (orchestrator, `/quest-plan`): ✅ **Add targeted `--pair` local comparison, auto-skip Stateright whenever no `stateright-*` tool is selected, and cache baseline binaries keyed by commit, toolchain, resolved manifests/lockfile, harness, and build flags** — 7-day telemetry shows 213 `python3` runs (6.1h wall, avg 103s) plus ad-hoc `bash` wrappers; `bench/compare/run.py` currently rejects `--case` and `--runs != 5` in `--regress` mode, hardcodes `BASE`, compiles Stateright + 58 crates even for klaw-only `HISTORY_CASES` (`async-sem*`) or local `just bench --case ...`, and wipes/re-extracts `BASE` with `tar -xm` to recompile the baseline `--release` binary on every invocation (rejected: dropping paired local benchmarks for perf PRs; keeping full `--regress` as the only paired mode; keying the cache without compiler version, lockfile, or build flags).
- **Coordinate cleanly with `/quest/m8/fix-bench-regress-and-release-workflows.md` and `/quest/m8/fix-bench-regress-rss-flake-and-dev-speed-gate.md`:** Build on the klaw-only harness introduced for nightly `regress()`, extending it cleanly to all klaw-only modes and local targeted paired runs without altering nightly `--regress`'s 5-run `BASE` contract, RSS gates, or dev-build throughput gate.
- **Add fast targeted paired local mode (`bench/compare/run.py`, `bench/compare/README.md`):**
  - Add `--pair` (mutually exclusive with `--regress` and `--scaling`) supporting `--base <ref>` (defaulting to `git merge-base HEAD origin/main`, resolved to its full commit SHA), repeatable `--case <name>` (required or defaulting to a compact subset), `--runs <n>` (default `3`), and optional `--tool <name>` filter.
  - Run interleaved paired `base` vs `head` trials (same alternation and Linux `VmHWM - RssFile` / throughput median reporting as `--regress`, without mutating nightly `.tmp/bench-regress` artifacts unless requested), printing a clean summary table of throughput and peak-RSS ratios.
- **Skip Stateright in ALL klaw-only invocations (`bench/compare/run.py`):**
  - Add `--klaw-only` (or `--skip-stateright`) for non-regress runs and automatically select the klaw-only harness (zero Stateright / 58-crate compilation) whenever the selected cases/tools contain no `stateright-*` tools (including all `HISTORY_CASES`: `async-sem`, `async-sem-keyed`, `async-sem-merged`, and all `--pair` runs).
- **Cache compiled baseline binaries with a complete cache key (`bench/compare/run.py`):**
  - Compute a SHA-256 cache key covering ALL build inputs: `(base_sha, target_triple, profile, rustc -vV output, generated runner Cargo.toml, resolved runner Cargo.lock, bench/compare/main.rs, bench/compare/models/**, RUSTFLAGS, CARGO_ENCODED_RUSTFLAGS, relevant CARGO_PROFILE_* env vars)`.
  - Store compiled baseline binaries under `.tmp/klaw-regress/bins/<key>/klaw-compare` (copying/linking atomically so concurrent runs never observe a half-written binary), skipping baseline extraction and compilation on cache hits while automatically invalidating on any toolchain bump, lockfile update, harness edit, or flag change.
  - Add unit tests in `bench/compare/test_regress.py` verifying cache key invalidation on `base_sha`, `rustc -vV`, `Cargo.lock`, `RUSTFLAGS`, and harness edits, plus `--pair` argument validation and automatic Stateright skipping for klaw-only case sets.
- **Verification:** Run `just fix`, `nix develop --command quest gate just ci` (including `bench-check`), `python3 bench/compare/test_regress.py`, and two consecutive local Linux `python3 bench/compare/run.py --pair --case async-sem-keyed --runs 3` runs confirming zero Stateright compilation and a warm baseline binary cache hit on the second run (recording before/after wall and CPU seconds).

## Related

- [fix-bench-regress-and-release-workflows.md](/quest/m8/fix-bench-regress-and-release-workflows.md) - introduces the klaw-only harness for nightly `bench-regress` and enables `mbx`
- [fix-bench-regress-rss-flake-and-dev-speed-gate.md](/quest/m8/fix-bench-regress-rss-flake-and-dev-speed-gate.md) - fixes the `credit-streams` RSS flake and adds a dev-build throughput gate
