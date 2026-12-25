# [S] Compile-check offline bench harnesses in CI

## Goal

Catch `bench/` API compilation breaks automatically in `just ci` (offline once deps are fetched, zero new Cargo dependencies, `<2s` warm), eliminating the recurring late review-round breakages seen in [PR #75](https://github.com/kixel-ai/klaw/pull/75) (`bench/history-baseline/expiry.py`) and [PR #78](https://github.com/kixel-ai/klaw/pull/78) (`bench/visited/dev.rs`).

Non-goals: running timed benchmarks in CI, downloading pinned `moq-dev/moq` tarballs or `stateright`/`swole` crates during `just ci`, parsing prose or Markdown docs (`README.md` has no `klaw::` snippets and `skills/klaw/SKILL.md` is updated holistically by `/quest/m1/v0.7/README.md`), adding `bench/` files to the published crates.io package (`Cargo.toml` `include`), or adding any Cargo dependency to `klaw`.

## Plan

Settled design choices:

- **Offline ephemeral check crate**: ✅ Add a small zero-dependency `bench/check.py` invoked by a new `[tests.bench-check]` gate task in `quest.toml` that primes `$CARGO_HOME` via `cargo fetch --locked` (when `CARGO_NET_OFFLINE` is unset, matching `[tests.deny]`), stages an ephemeral Cargo check crate under gitignored `.tmp/bench-check` pointing at `klaw = { path = ... }` seeded with the root `Cargo.lock`, and runs `cargo check --offline --all-targets` (without `--locked`, since the synthetic `bench-check` package is absent from root `Cargo.lock`, while verifying every resolved external crate version still matches root `Cargo.lock`) to type-check every self-contained offline bench Rust source and `bench/history-baseline/expiry.py`'s injected Rust snippets (rejected: adding `bench/` crates to the root `[workspace]`, which would pull external `moq`/`stateright`/`swole` deps into `Cargo.lock`; relying on manual reviewer catch, which repeatedly leaked into round 2 of expensive PRs).
- **Compiler-backed snippet check for `expiry.py`**: ✅ Extract `PORT` and `TIMED` from `bench/history-baseline/expiry.py` via Python `ast.literal_eval` and compile-check them inside `.tmp/bench-check` against a minimal stub `Copies`/`Event` `History` impl so `rustc` catches moved types, removed items, or signature changes with zero regex fragility (rejected: regex checks on `expiry.py` or a Markdown extractor over `SKILL.md`/`README.md`, where almost all API mentions omit the `klaw::` prefix).

### Implementation

1. **Add `bench/check.py` to compile-check offline `bench/` sources**:
   - Stage an ephemeral crate in `.tmp/bench-check` with `klaw = { path = "<repo-root>" }`, seeding `.tmp/bench-check/Cargo.lock` from root `Cargo.lock`, using `CARGO_TARGET_DIR=.tmp/target-bench-check` (avoiding Cargo lock contention with `clippy`/`test`/`doctest`/`site` while sharing `mbx`'s action cache), and run `cargo check --offline --all-targets`. Assert afterward that every external package version in `.tmp/bench-check/Cargo.lock` matches root `Cargo.lock`.
   - Include every self-contained offline `bench/` Rust source that depends only on `std` + `klaw`:
     - `bench/legacy.rs` (checked as a module)
     - `bench/visited/probe.rs` (checked as a `[[bin]]` target)
     - `bench/visited/dev.rs` (checked as a `[[bin]]` target with a 1-entry `const SEARCHES: [fn(&str) -> usize; 1] = [search::<0>];` stub appended, mirroring `bench/visited/dev.py`)
     - `bench/state-matching/abp.rs` and `bench/state-matching/grid.rs` (checked as modules)
   - Extract `PORT` and `TIMED` from `bench/history-baseline/expiry.py` (via Python `ast.literal_eval`, avoiding importing network/script side effects) and compile-check `TIMED` and the replacement-side lines of `PORT` inside `.tmp/bench-check` wrapped in a small stub `Copies`/`Event` `History` harness so any break in `klaw::history`, `Histories::up_to`, `Histories::threads`, `ReplayCx`, `klaw::Error::Violation`, or `Violation::trace()` fails `rustc` directly.
2. **Wire `[tests.bench-check]` into `quest.toml`**:
   - Add `[tests.bench-check]` (`tier = "gate"`, `paths = ["bench/check.py", "bench/legacy.rs", "bench/visited/dev.rs", "bench/visited/probe.rs", "bench/state-matching/abp.rs", "bench/state-matching/grid.rs", "bench/history-baseline/expiry.py", "src/", "Cargo.toml", "Cargo.lock", ".cargo/"]`, `caches = ["mbx"]`, running `cargo fetch --locked` when `CARGO_NET_OFFLINE` is unset, followed by `python3 bench/check.py`).
   - Confirm `bench/check.py` passes `ruff check --select F` in `[tests.lint]` (already checks all `**/*.py`).
   - Keep `Cargo.toml` `include` unchanged so `cargo package` ships none of `bench/`.

### Verification

- Run `CARGO_NET_OFFLINE=true python3 bench/check.py` after `cargo fetch --locked` and confirm it completes in `<2s` warm with zero network access and clean exit 0.
- Verify in a throwaway check (restored afterward) that breaking a method call in `bench/visited/dev.rs` or breaking `TIMED`/`PORT` in `bench/history-baseline/expiry.py` fails `bench/check.py` loudly.
- Run `just ci` and `cargo package --locked --list` (confirming `bench/` stays excluded from published crate).

Public API: none. Wire: none.

## Related

- [Speed up CI queue, remote task cache, release gating, and Dependabot](/quest/m0/ci-queue-and-release-speed.md) - shares the isolated `.tmp/target-*` convention for concurrent `quest test` Cargo tasks
- [Document, polish, and release klaw 0.7.0](/quest/m1/v0.7/README.md) - updates `SKILL.md` (including the stale `klaw::history(model, depth)` line) and `README.md` for `0.7.0`
