# [S] Re-pin nightly benchmark baseline and refresh x86-64 benchmarks once

## Hosts

- linux - measures Linux `VmHWM` and runs `bench/compare/run.py`
- x86_64 - refreshes Linux x86-64 benchmark tables and charts

## Goal

Update nightly `bench-regress` to guard the post-`m7` recovered RSS (including 4-group exact liveness and `abp`) and `async-sem` `History` throughput baselines, refresh Linux x86-64 benchmarks and SVG charts once after all `m7` engine changes settle with accurate version/commit attribution, and confirm every `nightly.yml` suite passes on `main`.

## Plan

- Update `BASE` in `bench/compare/run.py` to the `main` commit after all four `m7` engine quests land, add `("klaw-exact-live-8",)` for `credit-four` to `CASES_TO_RUN` (and tighten `MAX_RSS` where paired variance allows so a +12% 4-group exact liveness RSS regression cannot slip through), and verify `nix develop --command quest gate quest test --all --only bench-regress` passes cleanly on Linux.
- Run one clean 5-sample x86-64 comparison + scaling refresh (`bench/compare/run.py --runs 5`, `--scaling --runs 5`, `python3 bench/charts.py`) and sync `bench/charts.py` (`KLAW = ...`), `bench/compare/README.md`, `README.md`, `src/lib.rs`, and `site/index.html` in a single PR — updating every chart and prose label to name the exact release or commit measured so post-`m7` results are never misattributed to `klaw 0.10.0`.
- Verify with `nix develop --command quest gate just ci` and `nix develop --command just site-check`, and confirm the next `nightly.yml` run on `main` passes across `rust`, `site`, `advisories`, `tlc-oracle`, `eval-check`, `fuzz-smoke`, `bench-regress`, `miri`, and `tsan`.

## Required

- [rewrite-history-key-dedup](/quest/m7/rewrite-history-key-dedup.md) - keyed history engine rewrite
- [recover-parallel-liveness-rss](/quest/m7/recover-parallel-liveness-rss.md) - exact 8-thread liveness RSS recovery
- [recover-history-branching-throughput](/quest/m7/recover-history-branching-throughput.md) - `async-sem` History throughput recovery
- [trim-refinement-overhead](/quest/m7/trim-refinement-overhead.md) - Refinement hot-path cleanup
