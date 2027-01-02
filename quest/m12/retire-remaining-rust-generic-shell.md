# [M] Retire (or permanently scope) the remaining thin generic Rust crates.io adapter

## Hosts

- linux - runs `snek prove`, `snek rs verify-package`, paired Linux `bench/compare`, `just miri`, `just tsan`, and `just eval-check`
- x86_64 - runs `just tsan` and paired Linux `bench/compare`

## Goal

Close the final Rust-retirement decision for `kixel-ai/klaw` once `kixel-ai/snek` settles [`kixel-ai/snek#948`](https://github.com/kixel-ai/snek/issues/948) (`mir2rs` exported generics/traits/`Display`/`Error`) and [`kixel-ai/snek#949`](https://github.com/kixel-ai/snek/issues/949) (`mir2rs` `intrinsic spawn` and unwind-safe callbacks): either emit the entire crates.io `klaw` public library surface directly from `rattle/klaw/` via `mir2rs` and delete the hand-written generic Rust adapter in `src/`, or — if `snek` keeps `mir2rs` concrete-only per `snek/VISION.md` — lock the minimal thin Rust trait/typestate/async/unwind adapter as a permanent, mechanically bounded crates.io binding layer over `mir2rs`-emitted `rattle/klaw_core`.

## Plan

- Decided 2027-01-01 (maintainer, `/quest-run`): ✅ **Keep the consumer-facing Rust suites (`examples/`, `tests/`, `eval/cold-start/`, `bench/compare/`) in Rust for as long as `klaw` ships on crates.io, alongside the native-Rattle suites** — they catch API, doctest, semver, Miri/TSan, and Rust-agent regressions in the published crate (rejected: retiring them and dropping crates.io publishing).
- **1. Settle upstream outcome & consumer-facing Rust suites:**
  - Once [`kixel-ai/snek#948`](https://github.com/kixel-ai/snek/issues/948) and [`kixel-ai/snek#949`](https://github.com/kixel-ai/snek/issues/949) resolve:
    - **If `mir2rs` supports generic Rust crates, traits, `Display`/`Error`, `spawn`, and unwind-safe callbacks (and `Tasks` `Future`/`Waker`):** switch root `klaw`'s `build.rs` / `src/lib.rs` to re-export `mir2rs`-generated `rattle/klaw` directly, delete the remaining hand-written Rust engine/adapter files (`src/{lib,step,error,trace,walk,progress,panic,chunks,coverage,search,parallel,refine,audit,liveness,history,tasks}.rs`), and keep Rust `tests/`, `examples/`, `eval/cold-start/`, and `bench/compare/` strictly as consumer-side crates.io contract tests.
    - **If `snek` closes `#948`/`#949` as won't-fix (keeping `mir2rs` concrete-only):** audit every remaining `.rs` file in `src/` to verify zero non-generic algorithms remain outside `rattle/klaw_core`, tighten `.github/scripts/manifests.py` to enforce the exact thin-adapter file list, and close this quest cleanly with the documented permanent architecture.
- **2. Final `VISION.md` and `AGENTS.md` alignment (with maintainer agreement):**
  - Update `VISION.md` and `AGENTS.md` (already updated for dual Rattle + `mir2rs` operation in `m10`) to reflect the final settled boundary once the thin Rust adapter is either retired or permanently scoped, recording that the consumer-facing Rust suites stay.
- **3. Verification:**
  - Run `just fix`, `nix develop --command quest gate just ci`, `just eval-check`, `just site-check`, `just site-browser-check`, `just verify --full`, `snek rs verify-package`, and paired Linux `bench/compare` confirming zero throughput, RSS, or semver regression on crates.io `klaw`.

## Waiting

- kixel-ai/snek: resolve `mir2rs` exported generic types/traits/`Display`/`Error` ([kixel-ai/snek#948](https://github.com/kixel-ai/snek/issues/948)) and `intrinsic spawn` + unwind-safe callbacks ([kixel-ai/snek#949](https://github.com/kixel-ai/snek/issues/949)); verify both issues are closed (either implemented or explicitly scoped as concrete-only)

## Required

- [crates-io-snek-materialize-release-pipeline.md](/quest/m10/crates-io-snek-materialize-release-pipeline.md) - wires `snek rs materialize` / `verify-package` into crates.io releases
- [klaw-core-128bit-hash-and-visited-tables.md](/quest/m11/klaw-core-128bit-hash-and-visited-tables.md) - moves all non-generic hashing and visited-table algorithms into `rattle/klaw_core`
- [rattle-klaw-parallel-bfs-and-liveness.md](/quest/m11/rattle-klaw-parallel-bfs-and-liveness.md) - achieves full parallel engine parity in native-Rattle `rattle/klaw`
- [rewrite-site-wasm-to-snek-js.md](/quest/m12/rewrite-site-wasm-to-snek-js.md) - retires `site/wasm/` onto `snek js`

## Related

- [rattle-fuzz-suite-examples-and-cold-start-evals.md](/quest/m10/rattle-fuzz-suite-examples-and-cold-start-evals.md) - adds the native-Rattle fuzzer, examples and cold-start evals beside the Rust suites
- [rattle-tlc-oracle-and-bench-compare.md](/quest/m12/rattle-tlc-oracle-and-bench-compare.md) - adds the native-Rattle TLC oracle and benchmarks beside the Rust ones
