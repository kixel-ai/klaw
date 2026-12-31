# [S] Make Miri, TSan, and hash AES/diffusion tests fail closed

## Goal

Ensure sanitizer and hash verification targets never silently pass without running assertions: fail `just miri` and `just tsan` when any filter matches zero tests, make `hash::test::every_input_bit_flips_every_output_bit_evenly` actually execute under Miri (instead of running zero iterations), and stop `hash::test::aes_matches_the_standard` from silently returning when AES instructions are expected.

## Plan

- Decided 2026-12-31 (orchestrator, `/quest-plan`): ✅ **Land fail-closed sanitizer filters in `m0` ahead of expanding sanitizer test coverage in `m8`** — `m0`'s search, liveness, and history fixes rely on `just miri` and `just tsan` as mechanical verification evidence, so silent 0-match passes must be eliminated first (rejected: bundle filter hardening with `m8` coverage expansion).
- In `justfile` (`miri` lines 33–68 and `tsan` lines 79–86): capture or check `cargo [miri] test` output (or run a `-- --list` count check before running each filter) and exit non-zero if any filter matches `0` tests. Keep the preemptive seed sweep failing loudly on 0 matches too.
- In `src/hash/test.rs:216-222` (`every_input_bit_flips_every_output_bit_evenly`): `if cfg!(miri) { &[] }` turns the Miri entry in `justfile:37` into a 0-iteration no-op. Either run a small Miri-feasible diffusion/execution check (e.g., short lengths/samples) or split the statistical avalanche check from the Miri-targeted hash test and update `justfile:37` so every test listed in `just miri` exercises real assertions.
- In `src/hash/test.rs:128-132` (`aes_matches_the_standard`): stop silently returning `Ok` when `Engine::detect()` falls back to `Portable` on targets where hardware AES is expected in CI, or assert hardware AES execution explicitly on AES-capable `x86_64`/`aarch64` runners (without breaking non-AES hosts via an explicit target/feature or CI check).
- Verify with `nix develop --command quest gate just ci`, `just miri`, and `just tsan`.

## Hosts

- linux - `just tsan` requires Linux
- x86_64 - `just tsan` requires x86_64

## Related

- [/quest/m8/harden-miri-tsan-and-memory-budgets.md](/quest/m8/harden-miri-tsan-and-memory-budgets.md) - expands Miri, TSan, and memory-budget coverage on top of these fail-closed gates
