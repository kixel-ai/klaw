# [S] Restore dev-build AES hashing speed with concrete Buffer methods

## Goal

Eliminate the ~14% dev-build hashing regression (introduced by [PR #67](https://github.com/kixel-ai/klaw/pull/67)) when downstream crates check models under `[profile.dev.package.klaw] opt-level = 3` (such as `moq-dev/moq`), making dev-build AES hashing faster than pre-AES SipHash while keeping release-build throughput and cross-endian byte semantics identical.

Non-goals: changing the AES or SipHash-1-3-128 algorithms, hash output values, or `klaw`'s public API.

## Plan

Settled design choices:

- **Concrete `Buffer<Sip>` and `Buffer<Aes>` `Hasher` impls via a private macro**: ✅ Replace generic `impl<C: Core> Hasher for Buffer<C>` and the separate `Words` struct with a private `buffer!($core:ty)` macro stamped out once for `Sip` (`src/hash.rs`) and once for `Aes` (`src/hash/aes.rs`), marking `new`, `digest`, and `Hasher::write*` with `#[cfg_attr(not(debug_assertions), inline)]` and `push` with `#[inline(always)]` (rejected: leaving `Buffer<C>` generic, which forces rustc to monomorphize `Hasher::write_*` inside the downstream model crate at `opt-level = 0`; forcing `#[inline(never)]` in release builds, which hurts release throughput).

### Implementation

1. **Concrete `buffer!` macro in `src/hash.rs` & `src/hash/aes.rs`**:
   - Inline `blocks`, `tail`, and `len` directly into `Buffer<C>` (removing `Words` and the generic `fn digest<C: Core, T: Hash + ?Sized>`).
   - Define a private `buffer!($core:ty)` macro generating `impl Buffer<$core>` (`new`, `push`, `digest`) and `impl Hasher for Buffer<$core>` (`write`, `write_u8`, `write_u16`, `write_u32`, `write_u64`, `write_usize`, `finish`), using `#[cfg_attr(not(debug_assertions), inline)]` on the entry points so dev builds invoke pre-compiled optimized code inside `libklaw` while release builds still inline into the caller's `Hash` impl.
   - **Preserve [PR #102](https://github.com/kixel-ai/klaw/pull/102)'s big-endian fixes**: keep `value.to_le()` in `write_u16`, `write_u32`, `write_u64`, and `write_usize` inside `buffer!`, so `splitting_writes_changes_nothing` and cross-endian byte equivalence remain intact.
   - Invoke `buffer!(Sip)` in `src/hash.rs` and `buffer!(Aes)` in `src/hash/aes.rs` (moving `mod aes;` below `buffer!` so the macro is in scope). The speedup comes from compiling `Buffer<Aes>`'s word-packing `Hasher` methods at `klaw`'s own `opt-level = 3` inside `libklaw` rather than at the model crate's `opt-level = 0` (`aes::absorb` and `aes::finish` carry `#[target_feature(enable = "aes")]`, so they do not inline into safe `Hasher::write*` methods lacking that target feature; use `bench/visited/dev.py` to confirm whether changing `#[cfg_attr(debug_assertions, inline(never))]` on `aes::absorb`/`aes::finish` helps `aes::digest` or should stay as-is).
   - Call `Buffer::<Sip>::new(...)` / `Buffer::<Aes>::new(...)` directly inside `Engine::digest` and `aes::digest`.

### Verification

- Run `bench/visited/dev.py` via `quest gate` comparing before vs. after on `[profile.dev.package.klaw] opt-level = 3` (`check` and `live` cases) and confirm dev-build hashing recovers well past the pre-AES SipHash baseline (issue baseline: `71 ms -> 52 ms` on `check`, `100 ms -> 77 ms` on `live`).
- Run a release A/B check (`bench/state-matching/run.py --case grid` / `abp`) via `quest gate` confirming zero release regression.
- Record `quest pr caused-by` pointing to [PR #67](https://github.com/kixel-ai/klaw/pull/67).
- Run `just ci` (including `src/hash/test.rs`).

Public API: none. Wire: none.

## Closes

- [#83](https://github.com/kixel-ai/klaw/issues/83)
