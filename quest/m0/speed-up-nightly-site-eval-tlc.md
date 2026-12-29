# [M] Fix site mbx cache misses, eval-check lock contention, and Nightly/TLC overhead

## Goal

Eliminate the biggest non-gate CPU, cache, and wall-clock wastes across `site`, `eval-check`, `tlc-oracle`, and `.github/workflows/nightly.yml` (currently 8m 39s on `ubuntu-latest`, with 204s in `tlc-oracle` and 49s in `site`).

## Plan

- **Restore `mbx` caching in `site/build.py` without weakening host-path stripping**:
  - Stop embedding the unmapped `/nix/store/...-rust-minimal-*` sysroot path in `CARGO_ENCODED_RUSTFLAGS` (`site/build.py:239-243`), which currently causes `mbx[warning]: absolute path has no stable cache mapping` and forces an uncached 19.72s release LTO WASM rebuild on every run. Replace it with an `mbx`-cacheable remap mechanism (or verify how `mbx` handles sysroot remapping / `--remap-path-prefix`), **and** extend the leak check at `site/build.py:254-256` to assert that `sysroot` (and `/nix/store`) never appears in the staged `.wasm` so Nix store paths cannot be published unnoticed.
  - Pass `--lib` to `cargo test --manifest-path site/wasm/Cargo.toml --locked` in `quest.toml`'s `site` task so it stops invoking `rustdoc` on 0 doctests (which bypasses `mbx`).
- **Eliminate Cargo lock contention in `eval/cold-start/run.py`**:
  - Give each task thread in `verify()` (`eval/cold-start/run.py:74,158-159`) its own `CARGO_TARGET_DIR` (`scratch / task.name / "target"`, letting `mbx` share compiled `klaw`/`hashbrown`) instead of serializing all 5 tasks (40 Cargo invocations) behind one `.cargo-lock`.
  - Cap `ThreadPoolExecutor(max_workers=...)` using `QUEST_WORKERS` (when set) instead of Python's unbounded default (`min(32, cpu_count + 4)`).
- **Reduce 809-JVM cold-start overhead in `tests/tlc_oracle.rs`**:
  - Investigate and implement a reusable-JVM batch driver for `tlc2.TLC` per worker thread (cutting 809 cold JVM launches totaling 204s on 4-core Nightly):
    - Resolve `java` and `tla2tools.jar` cleanly both when `TLC_JAR` is set and when `just tlc-oracle` provides `tlc` from `nix shell nixpkgs#tlaplus` (e.g., exporting `TLC_JAR` from the `tlc` wrapper or reading the jar path from the `tlc` script).
    - Compile a small Java batch harness once (or ship a tiny helper compiled into the temp dir using the JDK if present, falling back cleanly if only a JRE is available), capturing per-case stdout/stderr and verdict/exit status without letting `tlc2.TLC` static state or `System.exit` leak across cases (e.g., via isolated `URLClassLoader` / `ToolIO` or bounded multi-case batches if `tlc2.TLC` static state proves non-reentrant—document the measured speedup and fallback if in-process reuse is unsound).
- **Eliminate Nightly CI serialization without losing x86_64 coverage (`.github/workflows/nightly.yml`)**:
  - Keep x86_64 `clippy`, `doc`, `test`, `doctest`, and `bench-check` running on Nightly so `#[cfg(target_arch = "x86_64")]` code in `src/hash/aes.rs` keeps full x86_64 lint, rustdoc, and runtime coverage (which the arm64 queue runner does not check).
  - Split Nightly into parallel jobs (e.g., x86_64 gate checks vs. `site` + `advisories` vs. `tlc-oracle` vs. `eval-check`) and skip only genuinely arch-independent checks already verified on `main` (`lint`, `actionlint`, `quest-check`) so `tlc-oracle` no longer stalls `eval-check` behind `quest gate` CPU pressure on one 4-core runner.
- Verify with `nix develop --command quest gate just ci`, `just site-check`, `just eval-check`, and `just tlc-oracle`, reporting before/after wall time and `mbx` cache hit behavior.

## Related

- [/quest/m0/bound-ci-and-test-concurrency.md](/quest/m0/bound-ci-and-test-concurrency.md) - adds `CARGO_PROFILE_DEV_DEBUG=0` / `[profile.dev] debug = 0` that also removes 3.8 GiB debuginfo churn in Nightly `test`
