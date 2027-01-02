# [S] Fix bimodal bench-regress peak memory noise at the root

## Hosts

- linux - reproduces Linux `/proc/self/status` peak accounting and runs paired `bench/compare` self-comparisons

## Goal

Eliminate the root cause of bimodal ±1 MiB peak-memory jumps (`VmHWM - RssFile`) on unchanged serial `bench-regress` binaries (`credit-live`, `async-sem-merged`) without relaxing the `1.15` / `1.10` regression limits, replace the noisy metric with a deterministic, sensitivity-verified peak memory measurement across native Linux x86-64 and aarch64, and re-evaluate re-enabling RSS gating on `credit-streams/klaw-check-8` once noise is eliminated.

## Plan

- Decided 2027-01-01 (maintainer, `/quest-plan`): ✅ **Diagnose and fix the Linux peak-memory measurement root cause in `bench/compare/models/runner.rs` and `bench/compare/run.py`, keeping the `1.15` / `1.10` limits intact rather than widening thresholds as a workaround** — `runner.rs:146-150` currently subtracts exit-time `RssFile` from high-water `VmHWM` (`VmHWM - RssFile`), mixing a peak counter with a point-in-time counter under Linux per-CPU split-RSS batching / page-cache / THP alignment and causing 1,048,576-byte (exact 1 MiB) bimodal swings on byte-identical binaries (rejected: relaxing `MAX_RSS` above `1.15`; dropping serial RSS coverage).
- **1. Characterize the bimodal ±1 MiB root cause on native Linux x86-64 and aarch64:**
  - Collect repeated self-comparison distributions (e.g., 50+ fresh processes per case) for `credit-live/klaw-check-1` and `async-sem-merged/klaw-history-1` recording `VmHWM`, `VmRSS`, `RssAnon`, `RssFile`, `RssShmem`, `VmData`, THP/smaps_rollup, allocator peak live heap bytes (`GlobalAlloc` wrapper, matching `tests/memory_budget.rs`), CPU affinity, and host load.
  - Pinpoint why `VmHWM - RssFile` jumps by exact 1 MiB increments across byte-identical runs and confirm whether `VmHWM` (retained for the human-readable tables) vs exact allocator peak heap bytes (or an OS metric free of `RssFile`/split-RSS drift) eliminates the bimodal jump completely.
- **2. Replace the noisy regression metric and verify sensitivity (`bench/compare/models/runner.rs`, `bench/compare/run.py`, `bench/compare/test_regress.py`, `bench/compare/README.md`):**
  - Keep full OS `VmHWM` reported for the public comparison tables (`results.csv`, `scaling.csv`), and switch the `bench-regress` gate's `own_bytes` column to the root-cause-clean deterministic peak metric (e.g., exact `GlobalAlloc` peak live heap bytes during the measured search — zero kernel page-cache, `RssFile`, THP, or split-RSS noise, while still catching every heap growth regression including fragmentation/growth spikes — or a verified OS metric if kernel accounting is strictly tighter).
  - Verify sensitivity by injecting known allocation deltas (+5%, +10%, +20%, and exact known byte sizes) and confirming the self-comparison ratio stays tightly centered at `1.00` (zero false failures across 50+ runs on loaded hosts) while real regressions above `1.15` / `1.10` fail reliably.
  - Guard the harness so `bench-regress` and `--pair` can never silently compare different peak definitions across revisions (e.g., if `BASE` uses the old `runner.rs`, both binaries are built with the current checkout's `runner.rs` — verify this invariant in `test_regress.py`).
  - Re-check `credit-streams/klaw-check-8` under the clean metric: if peak variance drops within the `1.15` noise floor, re-enable its RSS gate in `REGRESSIONS` instead of leaving it `None`.
- **3. Verification:**
  - Run `just fix`, `nix develop --command quest gate just ci`, `just bench-check`, and paired Linux `bench/compare/run.py --regress --skip-tlc` self-comparisons on x86-64 (and aarch64 where available).

## Closes

- [#303](https://github.com/kixel-ai/klaw/issues/303)
