# [S] Recheck the mir2rs crates.io gate before wiring klaw_core into Rust

## Hosts

- linux - prove and test on both aarch64 (merge queue) and x86_64
- x86_64 - run ThreadSanitizer

## Goal

Keep [the release pipeline](/quest/m10/crates-io-snek-materialize-release-pipeline.md) and production Rust migration blocked until the unmodified output for `rattle/klaw_core` passes all four checks below. [The original check](https://github.com/kixel-ai/klaw/pull/301) found two blockers at Snek `157cfe5a1630f6bee08a5e1969dc14da9aa0bf0e`. The native `rattle/klaw` library has its own MIR proof and tests, independent of this translation.

## Plan

The green `main` SHA after [PR #301](https://github.com/kixel-ai/klaw/pull/301) has already been posted on [Snek #946](https://github.com/kixel-ai/snek/issues/946) so Snek can switch `native_klaw_handoff` and `native_klaw_lifecycle` to `[external.klaw]` and delete its shadow copy independently of the `mir2rs` blockers.

Use `nix develop .#rattle` for Snek commands. Pin an immutable Snek commit with [the lint fixes](https://github.com/kixel-ai/snek/issues/978), drop `inputs.quest.follows = "quest"` from `flake.nix:20` if [Snek #996](https://github.com/kixel-ai/snek/issues/996) has published cached `snek` binaries to `nix.kixel.quest` so `nix flake update quest` does not invalidate `snek`'s binary-cache hash, refresh the proof records and mirror with `snek prove --write --upload klaw_core`, and run `just rattle-prove` on both Linux architectures. Use the staged consumer at `.tmp/rattle-smoke`, which contains the exact output of `snek rs emit`. Keep the Rust engine and its build setup unchanged here.

1. Check that `cargo tree --locked --edges normal` lists only the consumer. Package and test offline with the inlined runtime and SIMD files.
2. Run `cargo clippy --locked --lib -- -D warnings`. The consumer confines its `unsafe_code` exception to the generated module and forbids suppressing `disallowed_methods`. Snek's `allow(clippy::all)` in both `api.rs` and `mir.rs` currently fails with E0453. Emitted files live outside the source scan. With `deny` instead of `forbid`, Clippy accepted an injected `Mutex::lock` there while rejecting the same call in `lib.rs`.
3. On Rust 1.88, run `cargo check --locked --target` for each of `x86_64-unknown-linux-gnu`, `aarch64-unknown-linux-gnu` and `wasm32-unknown-unknown`. All three previously compiled with two unknown-lint warnings. Run `RUSTDOCFLAGS="-D warnings" cargo doc --locked --no-deps` on the pinned toolchain and at the MSRV to catch attributes unknown to supported compilers. This passed on Rust 1.101. Rust 1.88 rejected the generated `mismatched_lifetime_syntaxes` attributes.
4. Run the consumer tests including the owning handle dropped during `catch_unwind` with strict-provenance Miri and Linux x86-64 ThreadSanitizer using the same nightly and flags as `just miri` and `just tsan`. Run both root suites too.

## Waiting

- kixel-ai/snek: [#978](https://github.com/kixel-ai/snek/issues/978) is fixed on main and the unchanged emitter output passes checks 2 and 3.

## Related

- [Snek #946](https://github.com/kixel-ai/snek/issues/946) retires the shadow checker after the handoff.
- [Snek #996](https://github.com/kixel-ai/snek/issues/996) publishes cached `snek` binaries to `nix.kixel.quest` and provides a lightweight `snek-rs` package without LLVM 23.
