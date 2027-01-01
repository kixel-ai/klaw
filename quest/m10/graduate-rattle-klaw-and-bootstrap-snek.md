# [S] Graduate rattle/klaw, bootstrap snek, and verify mir2rs crates.io gate

## Hosts

- linux - proves 64-bit Rattle MIR via `snek prove` on both `aarch64` (merge queue) and `x86_64`, and runs `just miri` / `just tsan`
- x86_64 - runs `just tsan`

## Goal

Bootstrap `snek` in `kixel-ai/klaw` (`snek.toml`, `flake.nix`, `quest.toml`), graduate the 1,976-line native-Rattle `klaw` core from `kixel-ai/snek/rattle/klaw` into `kixel-ai/klaw/rattle/klaw/` as its canonical home (unblocking retirement of the shadow copy in [`kixel-ai/snek#946`](https://github.com/kixel-ai/snek/issues/946)), create a minimal `rattle/klaw_core/` smoke crate for the release-pipeline quest, and pass the mandatory `mir2rs` crates.io packaging/sanitizer go/no-go gate before any Rust engine code moves onto `mir2rs`.

Non-goals: modifying `VISION.md` or `AGENTS.md` (requires maintainer sign-off in [rattle-klaw-api-audit-refinement-and-properties.md](/quest/m10/rattle-klaw-api-audit-refinement-and-properties.md)), wiring `build.rs` into root `Cargo.toml` yet (owned by [crates-io-snek-materialize-release-pipeline.md](/quest/m10/crates-io-snek-materialize-release-pipeline.md)), or migrating production `src/` engine modules yet (owned by [extract-klaw-core-graph-and-liveness-mir2rs.md](/quest/m10/extract-klaw-core-graph-and-liveness-mir2rs.md)).

## Plan

- **1. Bootstrap `snek` toolchain & unidirectional pinning (`snek.toml`, `flake.nix`, `quest.toml`, `.gitignore`):**
  - Add `snek` (pinned to an immutable `kixel-ai/snek` commit SHA / release flake input, matching `moq-dev/kodecs` and `moq-dev/moq`) to `flake.nix` so `nix develop` provides `snek` on both `aarch64-linux` (the `public-linux-arm64` merge queue in `.github/workflows/queue-build.yml:18`) and `x86_64-linux` without network fetches during builds. Keep pinning strictly unidirectional (each repo pins an immutable historical SHA of the other) so `kixel-ai/klaw` and `kixel-ai/snek` never form a circular CI deadlock once [`kixel-ai/snek#946`](https://github.com/kixel-ai/snek/issues/946) adopts `[external.klaw]`.
  - Create root `snek.toml` (`repository = "https://github.com/kixel-ai/klaw"`, `crates-dir = "rattle"`, `mir-url` pointing to the org R2 mirror, bundled Rattle pin default).
  - Add a gate task (`rattle-prove`) to `quest.toml` and `justfile` scoped to `paths = ["rattle/", "snek.toml", "flake.nix", "flake.lock"]` that runs `snek prove --check` and `snek test` on **both** `aarch64-linux` (using `snek`'s ARM64 prover bundle + `mir2llvm`, matching `kixel-ai/snek`'s own `public-linux-arm64` merge queue) and `x86_64-linux` — never skipping Rattle verification on the ARM64 merge queue.
- **2. Graduate `kixel-ai/snek/rattle/klaw` → `kixel-ai/klaw/rattle/klaw/` and seed minimal `rattle/klaw_core/`:**
  - Import `rattle/klaw/` (`README.md`, `snek.toml`, `proofs/Lib.antt`, `src/**/*.rt`) from `kixel-ai/snek`, updating README provenance to `kixel-ai/klaw`, removing `#![targets("x86_64-linux")]` so 64-bit proving and `mir2llvm` tests run on both `aarch64-linux` and `x86_64-linux`, and preserving `#![never_panics]` and all existing safety + liveness tests.
  - Seed a minimal, target-agnostic `rattle/klaw_core/` crate (e.g., `Digest(u128)` rolling digest or a tiny `#[never_panics]` helper with `[rs]` exports, no production callers yet) so [crates-io-snek-materialize-release-pipeline.md](/quest/m10/crates-io-snek-materialize-release-pipeline.md) can test end-to-end unprivileged materialization before any `src/` module depends on it.
  - Run `snek prove --write klaw` and `snek prove --write klaw_core` (uploading `.rpkg.zst` to `mir-url`) and confirm `snek prove --check` + `snek test` pass cleanly on Linux (`aarch64` and `x86_64`).
- **3. Mandatory `mir2rs` crates.io packaging & sanitizer go/no-go gate (exercising `rattle/klaw_core/`):**
  - Mechanically verify `mir2rs`-emitted output from `rattle/klaw_core/` satisfies **every** crates.io invariant before wiring it into `klaw`:
    1. **Zero extra crates.io dependencies:** `mir2rs` inlines `mir2rs-rt` (`rt.rs`/`simd.rs`), leaving `Cargo.toml` with zero unpublished or transitive runtime deps.
    2. **`unsafe_code = "deny"` isolation:** confirm `#[allow(unsafe_code)]` can stay strictly scoped to the generated `mir2rs` module (matching `kodecs-h265`'s `#[forbid(unsafe_code)]` hand-written modules) with `.github/scripts/manifests.py` allowlisting only that module path and `clippy --lib` passing with `disallowed_methods`.
    3. **Target & MSRV matrix:** passes `cargo check --locked` on Rust `1.88` (MSRV), `x86_64-unknown-linux-gnu`, `aarch64-unknown-linux-gnu`, `wasm32-unknown-unknown`, and `docs.rs` (`RUSTDOCFLAGS="-D warnings" cargo doc --locked --no-deps`).
    4. **Sanitizers & unwind safety:** passes `just miri` (`-Zmiri-strict-provenance`), `just tsan`, and dropping an opaque `mir2rs` handle during an outer Rust `catch_unwind` panic without leaking or poisoning.
  - Record exact measurements/findings (or file any newly discovered `mir2rs` blocker on `kixel-ai/snek` immediately) before closing.
- **4. Follow-up & governance hygiene:**
  - Leave `VISION.md` and `AGENTS.md` unchanged in this PR; once landed on `main`, comment on [`kixel-ai/snek#946`](https://github.com/kixel-ai/snek/issues/946) with the green `main` commit SHA so `kixel-ai/snek` can switch `native_klaw_{handoff,lifecycle}` to `[external.klaw]` and delete its shadow `rattle/klaw/`.
  - Run `just fix` and `nix develop --command quest gate just ci`.

## Related

- [kixel-ai/snek#946](https://github.com/kixel-ai/snek/issues/946) - retires shadow `snek/rattle/klaw` via `[external.klaw]` once this lands on `main`
- [crates-io-snek-materialize-release-pipeline.md](/quest/m10/crates-io-snek-materialize-release-pipeline.md) - wires unprivileged materialization, `quest.toml` paths, and `bench`/`eval` copy lists next
