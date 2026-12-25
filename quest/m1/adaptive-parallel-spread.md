# [S] Auto-calibrate parallel thread spread for small levels of expensive steps

## Goal

Let `Checker::threads(n)` and `Checker::parallel()` utilize all requested threads on models with small BFS levels and millisecond-scale steps (such as `moq-dev/moq`'s `stale_model.rs`, 1,437 states, peak level ~320, ~1 ms/step) without slowing down microsecond-step models (`Grid`, `Abp`), so downstream tests can delete custom scoped-thread workarounds (`moq-dev/moq#13935`).

Non-goals: changing single-threaded search behavior, BFS ordering, or `Stats` parity; adding a manual tuning knob that leaks internal scheduling constants into the public API.

## Plan

Settled design choices:

- **Automatic step-time calibration (zero new public API)**: ✅ Keep `SPREAD = 128` as the initial ceiling and measure per-state wall time (`std::time::Instant`) across early levels while `active < threads`, lowering the effective `spread` proportionally down to `1` when stepping is expensive (targeting at least ~200 µs of work per active thread per level: `effective_spread = (TARGET_LEVEL_WORK_NS / ns_per_state).clamp(1, spread)`). At ~1 ms/state, `effective_spread` drops to `1` right after level 0, immediately saturating `.threads(4)` on a 4-state level; at ~1 µs/state, `effective_spread` stays at `128`, leaving fast models untouched (rejected: adding a public `Checker::spread(usize)` knob, which violates `klaw`'s zero-config design and forces callers to guess magic constants).
- **Keep test override exact**: ✅ Preserve `Checker`'s crate-private `spread` field (`pub(crate) fn spread(...)` sets `spread = 1`, where `clamp(1, 1) == 1`) so differential tests continue forcing every thread on tiny graphs deterministically.

### Implementation

1. **Adaptive spread helper (`src/parallel.rs`, `src/parallel/record.rs`, and `src/liveness/threads.rs` once landed)**:
   - Add a small shared helper (e.g., `struct Spread { max: usize, current: usize, ... }`) updated at level end while a level is narrow enough that `spread` still affects `active` (`active(len, max, threads) < threads`, reusing the existing `active()` function so it stays exact even past 16 threads where `active()` grows with `isqrt(share * 16)`):
     - Compute estimated per-state work `ns_per_state = (elapsed_ns * active) / states_expanded` (integer math, clamped against zero/overflow).
     - Guard against one noisy/cold 1-state level permanently pinning a fast model to `spread = 1`: keep measuring on narrow levels so `current` can rise back up when later levels run fast (e.g., track a smoothed or minimum-of-recent per-state time, or require a minimum sample of expanded states / two agreeing levels before dropping `current` below `max`), deriving `next_spread = (TARGET_WORKER_WORK_NS / ns_per_state.max(1)).clamp(1, max)` (with `TARGET_WORKER_WORK_NS` around `200_000`–`500_000` ns, calibrated via A/B measurement on both slow-step synthetic models and `Grid`/`Abp`).
     - Apply the same calibration in `parallel::pass` (`src/parallel.rs`), `parallel::record` (`src/parallel/record.rs`), and parallel liveness (`src/liveness/threads.rs` if already on `main`).
   - Avoid calling `Instant::now()` per state — take at most **one** pair of `Instant::now()` timestamps per narrow BFS level (`active(len, max, threads) < threads`), adding zero hot-loop overhead.
   - Verify `wasm32` / portable builds (`Instant::now()` is never reached in single-threaded checks; `.parallel()` already depends on `std::thread`).
2. **Tests & benchmarks (`src/parallel/test.rs`, `bench/state-matching/`)**:
   - Add a deterministic unit test in `src/parallel/test.rs` exercising `Spread` calibration across simulated nanosecond, microsecond, and millisecond per-state costs — including a single noisy level spike followed by fast levels (confirming `spread` recovers back toward `128`), sustained 1 ms steps dropping to `1`, and `max = 1` staying `1`.
   - Add a small integration/benchmark check with a slow-step model (~1 ms/step, 16-state levels, `.threads(4)`) confirming it runs across all 4 threads and achieves clear multi-core speedup over 1 thread without relying on `pub(crate) fn spread`.
   - Confirm zero regression on fast narrow/wide models (`Grid 20×20×600`, `Grid 100³`, `Abp<2,4>`).
   - On merge, file a follow-up issue in `moq-dev/moq` noting `stale_model.rs` can drop its local scoped-thread replay helper (`moq-dev/moq#13935`) once on this `klaw` version.

### Verification

- Run `src/parallel/test.rs` unit tests + differential parity tests (`src/oracle.rs`, `src/parallel/record/test.rs`) confirming bit-for-bit identical verdicts, traces, and `Stats`.
- Run controlled A/B measurements via `quest gate` on both a 1 ms/step small-level model (4 threads vs 1 thread) and fast `Grid`/`Abp` benchmarks.
- Run `just ci`.

Public API: none (behavior improvement on existing `Checker::threads` / `Checker::parallel`). Wire: none.

## Closes

- [#88](https://github.com/kixel-ai/klaw/issues/88)

## Related

- [Unlock .parallel().live() with parallel deterministic CSR construction](/quest/m1/engine-scaling/parallel-live.md) - also uses `workers.spread` in `src/liveness/threads.rs`
- [Move public-API test suites to tests/*.rs and split src/lib.rs into internal modules](/quest/m1/split-lib-and-integration-tests.md) - moves `SPREAD` from `src/lib.rs` to `src/search.rs`
