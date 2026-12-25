# [S] De-genericize Wide 128-bit visited tables

## Goal

With `klaw` at `opt-level = 3` in a dev profile, `Wide` 128-bit fingerprint table operations run optimized (covering both today's default and `0.7.0`'s opt-in `.fingerprint()` callers), with unchanged verdicts, counts and release performance.

## Plan

`Wide`'s key and probe are `[u64; 2]` and its table operations never read the state (`src/matching.rs:75-112`), yet `States`, `Seen`, `Visited`, and `insert` are still generic over `M` (`src/matching.rs:159, 198, 250, 296`). Downstream crates therefore monomorphize `hashbrown::HashTable` operations at their own dev `opt-level = 0` even when `[profile.dev.package.klaw] opt-level = 3` is set. (`Tarjan` at `src/liveness.rs:751` is already non-generic; `Graph` at `src/liveness.rs:273` is generic and holds `States<M, K, u32>`.)

### Implementation

- Extract concrete, non-generic `Wide` table operations inside `klaw` covering:
  - Single-table `insert` and `contains` (`HashTable<[u64; 2]>`).
  - The single-table-to-shards transition (`Visited::shard`), keeping the `SPLIT = 1 << 14` (16,384-state) split and `SHARDS = 1 << 10` (1,024) shards from #33.
  - The locked `Seen` path (`default`, `insert`, `contains`, and unlocked `shard_mut`).
  - Liveness `States` (`u32` value) `insert` and `get` so `Graph` uses concrete `Wide` operations for `[u64; 2]`.
- Keep `Exact` matching generic over `M`, and keep matching modes, hashing/equality, growth, poison handling, and threading contracts unchanged.
- Verify that the concrete `Wide` functions are compiled inside `klaw` rather than inlined back into unoptimized caller crates (check codegen and any `#[inline(never)]` trade-off so release performance does not regress).

### Context & baseline

- Primary consumer: `moq-dev/moq` (~40 files calling `klaw::checker`, planning `klaw.opt-level = 3` in `dev-profile-windows-and-js-install`, which lists #61 as related). `moq-dev/kodecs` already sets `klaw.opt-level = 3`, mostly using `klaw::history` (which gains nothing) plus three `kodecs-srt` checker files where `kodecs-srt` itself is already at `opt-level = 3`.
- Triage probe (insert path only, `klaw`/`hashbrown`/`siphasher` at listed `opt-level`, median of 3 runs pinned to 1 core):
  - Current `opt-level = 0`: 343 ms (117,649 tiny states), 36.8 ms (4,096 heavier states), 1.485 MB binary.
  - Current `opt-level = 3`: 195 ms (tiny), 20.0 ms (heavier), 1.330 MB binary.
  - Prototype `opt-level = 3`: 133 ms (tiny, ~30% faster), 18.5 ms (heavier), 1.335 MB binary.
  - Binary size improvement is unproven (slightly larger with 2 models); compile time is unmeasured.

### Verification

- Confirm unchanged verdicts and counts via `src/matching/test.rs`, `src/oracle.rs`, and `just ci`.
- Check release performance with `quest gate python3 bench/visited/run.py` to confirm no regression.
- Measure a downstream dev build (`klaw` at `opt-level = 3`, caller at `opt-level = 0`) with multiple models for throughput, binary size, and compile time.

## Closes

- [#61](https://github.com/kixel-ai/klaw/issues/61)

## Related

- [Default to exact matching and add fair bisimulation .quotient()](/quest/m1/v0.7/exact-default-and-quotient.md) - flips the default to exact matching in `0.7.0`, leaving `Wide` tables for opt-in `.fingerprint()` callers
