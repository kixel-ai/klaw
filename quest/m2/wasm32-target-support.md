# [S] Gate wasm32-unknown-unknown target in CI and docs.rs

## Goal

Verify and gate `klaw` compilation on `wasm32-unknown-unknown` in CI, fail loud at setup when unsupported multi-threaded `.threads(n > 1)` is called on single-threaded WASM, document WASM hashing and panic semantics in rustdoc, and publish the verified target on `docs.rs`.

Non-goals: adding WASM, JS, or `wasm-bindgen` dependencies to root `Cargo.toml`; changing hot-path matching arithmetic in `src/matching/quotient.rs` or `src/parallel/record.rs` (their `u32` limits are unreachable inside a 32-bit address space); building browser demos or the `site/wasm/` wrapper (owned by [Build live WASM playground and trace explorer on klaw.kixel.me](/quest/m2/wasm-interactive-demos.md)); enabling `wasm32` shared-memory atomics/Web Worker thread pools.

## Plan

Settled design choices:

- **Fail loud at setup on multi-threaded WASM**: ✅ Keep `.parallel()` safely degrading to `1` thread via `available_parallelism().unwrap_or(NonZeroUsize::MIN)` while asserting `n.get() == 1` inside `Checker::threads` and `Histories::threads` on `#[cfg(all(target_family = "wasm", not(target_feature = "atomics")))]` (rejected: letting `.threads(n)` silently run until a BFS level hits `SPREAD` and panicking inside `std::thread::scope::spawn`).
- **Gate WASM compilation in CI before listing on `docs.rs`**: ✅ Wire the `wasm32-unknown-unknown` target into the repo toolchain and add a gate check in `quest.toml` before adding `"wasm32-unknown-unknown"` to `[package.metadata.docs.rs]` (rejected: listing an unverified target on `docs.rs`).
- **Leave hot-path matching untouched**: ✅ Keep `src/matching/quotient.rs` and `src/parallel/record.rs` unmodified after verifying that `SHARD_BITS = 10` (`1024` uniform SipHash-1-3-128 shards) makes 32-bit `usize` filter overflow unreachable inside `wasm32`'s 4 GiB address space (rejected: editing delicate hot-path arithmetic for unreachable 32-bit sizes).

### Implementation

1. **Fail loud on multi-threaded `.threads(n > 1)` and document WASM behavior (`src/lib.rs`, `src/history/threads.rs`, `src/hash.rs`)**:
   - Add a `#[cfg(all(target_family = "wasm", not(target_feature = "atomics")))]` assertion in `Checker::threads` (`src/lib.rs`) and `Histories::threads` (`src/history/threads.rs`) rejecting `n.get() > 1` with a clear panic message pointing to 1-thread execution.
   - Verify `Checker::parallel` and `Histories::parallel` fall back cleanly to `NonZeroUsize::MIN` when `std::thread::available_parallelism()` returns `Err`.
   - Document in rustdoc (`src/lib.rs` / `src/hash.rs`):
     - `wasm32` uses `Engine::Portable` (SipHash-1-3-128) and pointer-sized `write_usize`, so 128-bit fingerprints are per-target while BFS visitation order, verdicts, and traces are identical across targets.
     - Under WASM's default `panic = "abort"`, model panics (including `.audit()` failures) trap rather than unwinding through `catch_unwind`, while normal `Violation`, `Exceeded`, and `Uncovered` verdicts return `Result` cleanly.
2. **Toolchain, CI gate, and `docs.rs` target (`rust-toolchain.toml`, `flake.nix`, `quest.toml`, `Cargo.toml`)**:
   - Add `targets = ["wasm32-unknown-unknown"]` to `rust-toolchain.toml` (verifying `quest.lib.mkFlake` in `flake.nix` installs it in the dev shell; add `rust.targets` in `flake.nix` only if `mkFlake` requires it).
   - Add `[tests.wasm-check]` (`tier = "gate"`, `paths = ["src/", "Cargo.toml", "Cargo.lock", ".cargo/"]`, `caches = ["mbx"]`) in `quest.toml` running `CARGO_TARGET_DIR=.tmp/target-wasm cargo check --locked --target wasm32-unknown-unknown`.
   - Add `targets = ["x86_64-unknown-linux-gnu", "wasm32-unknown-unknown"]` under `[package.metadata.docs.rs]` in `Cargo.toml`.

### Verification

- Run `cargo check --locked --target wasm32-unknown-unknown` and `cargo clippy --locked --target wasm32-unknown-unknown --lib -- -D warnings` with zero warnings.
- Run `just ci` (`lint`, `deny`, `clippy`, `test`, `doc`, `doctest`, `bench-check`, `site`, `wasm-check`, `quest-check`).

Public API: none (adds verified `wasm32-unknown-unknown` target support and fails fast on `threads(n > 1)` on single-threaded WASM). Wire: none.

## Related

- [Engine progress telemetry, cooperative budgets, and violation metadata](/quest/m2/progress-budgets-and-violation-metadata.md) - runs in parallel; together with this quest prepares `klaw` for live browser execution
- [Build live WASM playground and trace explorer on klaw.kixel.me](/quest/m2/wasm-interactive-demos.md) - consumes verified `wasm32-unknown-unknown` support
