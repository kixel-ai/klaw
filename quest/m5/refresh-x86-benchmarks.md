# [S] Refresh x86-64 benchmark baselines, charts, and memory claims

## Goal

Re-run `bench/compare` on Linux x86-64 after `0.10.0` and the parallel liveness optimizations land, updating `bench/compare/results.csv`, `bench/compare/scaling.csv`, `assets/charts/*.svg`, `README.md`, `src/lib.rs`, and `site/index.html` so published speed and memory ratios reflect the current plain-table fingerprint storage ([PR #201](https://github.com/kixel-ai/klaw/pull/201)) and single-pass parallel liveness engine ([PR #209](https://github.com/kixel-ai/klaw/pull/209)).

## Hosts

- linux - `bench/compare/run.py` reads Linux `VmHWM` peak RSS
- x86_64 - matches the existing x86-64 benchmark baseline metadata in `bench/compare/results.csv`

## Plan

- Decided 2026-12-29 (maintainer, `/quest-plan`): ✅ **Plan the x86-64 benchmark refresh as a non-breaking follow-up quest in `m5` after `0.10.0`** — avoids blocking release on x86-64 hardware while correcting stale `0.7.0` claims (`"1.8 to 2.7 times less memory"` in `src/lib.rs`, pre-#201 fingerprint RSS, pre-#209 parallel liveness numbers) per `VISION.md` ("No overclaiming") (rejected: keep stale `0.7.0` numbers indefinitely).
- Run `just bench` (with TLC and Stateright enabled) on a Linux x86-64 host, regenerate `assets/charts/*.svg` via `python3 bench/charts.py`, and update the measured numbers, ratios, and version notes in `README.md`, `src/lib.rs`, `bench/compare/README.md`, and `site/index.html`.
- Verify with `nix develop --command quest gate just ci` and `just site-check`.

## Related

- [/quest/m5/optimize-parallel-liveness-recording.md](/quest/m5/optimize-parallel-liveness-recording.md) - preferably lands first so refreshed charts reflect the optimized parallel liveness engine
