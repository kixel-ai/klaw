# [M] Replace SipHasher13 with Wide-Trail AES-128 and 256-bit portable fallback

## Goal

Replace `SipHasher13` (`Wide::probe`) and `DefaultHasher` (`Exact::probe`) with a fixed-seed, zero-dependency 128-bit hasher using Wide-Trail 4-round hardware AES-NI / ARMv8-AES with an in-crate 256-bit-state SipHash-1-3-128 portable fallback, dropping the `siphasher` dependency while preserving exact determinism per host and full 128-bit collision resistance.

## Plan

Settled design choices:

- **Hasher choice**: ✅ Hardware AES-128 (`x86_64` AES-NI `_mm_aesenc_si128` + `aarch64` ARMv8-AES `vaesmcq_u8`/`vaeseq_u8`) via runtime feature detection with a 256-bit-state portable fallback, dropping the `siphasher` crate so `klaw` keeps only `hashbrown` (rejected: portable-only hasher; keeping `SipHasher13`).
- **Digest portability**: `Wide::probe` is strictly internal (`pub(crate)`), never persisted across machines, and never affects BFS visitation order, `Stats`, traces, or verdicts (absent a ~10^-23 collision), so CPU-specific fixed-key digests preserve exact observable determinism across hosts.

Measured baseline on Neoverse-V3 (`--release`): `SipHasher13` consumes 22.6% of serial runtime on both `Abp<2,4>` (`0.339 s` / `1.499 s`) and `Grid 100^3` (`0.032 s` / `0.141 s`). Because a single AES round per 16-byte block does not diffuse single-byte differences before the next block mixes in (a 1-byte difference can cancel against a 4-byte column difference in the next block with probability ~2^-7), the absorb step MUST achieve full Wide-Trail diffusion per block rather than 1-round absorption.

### Implementation

1. Add a private `src/hash.rs` implementing full 128-bit collision-resistant constructions (`n^2 / 2^129` contract in `src/lib.rs:44-47`):
   - **Wide-Trail 256-bit-state AES hasher (`Aes128`)**:
     - Pack small `write_u8`/`write_u16`/`write_u32`/`write_u64`/`write_usize` calls into a `u128` register accumulator before absorbing each 16-byte block (with multi-block unrolling for bulk `write(&[u8])` slices).
     - Maintain a **256-bit internal state** `(s0, s1)` (two 128-bit lanes) and absorb each 16-byte block with **4 full AES rounds** + Davies-Meyer feed-forward / cross-lane mixing (by Daemen & Rijmen's Wide Trail Strategy, 4 AES rounds guarantee >= 25 active S-boxes and differential characteristic probability <= 2^-150, preventing multi-block differential cancellation across structured small-integer state fields). Finalize with total byte length and 4 full AES rounds down to `[u64; 2]`.
     - Isolate ~50 lines of `unsafe` intrinsics per architecture (`x86_64` and `aarch64`) behind `#[target_feature(enable = "aes")]`, keeping `cfg(miri)` and other targets on the safe fallback.
   - **256-bit-state portable fallback**: implement an in-crate 4-word (256-bit internal state) SipHash-1-3-128 (~50 lines of safe Rust) for non-AES CPUs, `wasm32`, and Miri, guaranteeing zero collision-resistance regression on targets without hardware AES while still dropping the external `siphasher` crate.
   - **Once-per-search dispatch**: check `is_x86_feature_detected!("aes")` / `is_aarch64_feature_detected!("aes")` once at search entry so the hot probe path pays no per-state detection overhead.
2. Wire `Wide::probe` (`src/matching.rs:80`) to the new 128-bit hasher and `Exact::probe`/`rehash` (`src/matching.rs:120,142`) to its 64-bit output (replacing `std::hash::DefaultHasher`).
3. Remove `siphasher` from `Cargo.toml` and `Cargo.lock`, and update `src/lib.rs:47` crate docs from "fixed-key SipHash" to fixed-key 128-bit hashing.

### Verification

- Unit tests verifying avalanche / bit-independence, length-delimitation (no prefix collisions on slices or tuples), and **multi-block differential collision resistance** (explicitly probing single-byte differences in block `i` paired against MixColumns `(2,1,1,3)` and all 4-byte column deltas in block `i+1`, plus structured small-integer grid vectors) across both AES and portable paths, plus Miri coverage of the portable path.
- Full differential safety and liveness oracle (`src/oracle.rs`, `src/matching/test.rs`, `src/liveness/test.rs`) and `just ci`.
- Controlled A/B benchmarks via `quest gate` on `bench/visited` and `bench/state-matching` (`credit-streams`, `credit-four`, `abp`, and a 512 B state probe) verifying the 4-round AES-256-state construction beats `SipHasher13` past noise with identical state/step counts (if 4-round AES does not beat `SipHasher13` end-to-end, report the numbers and stop rather than weakening collision resistance).

Public API: none (internal hasher replacement; drops private `siphasher` dependency). Wire: none.
