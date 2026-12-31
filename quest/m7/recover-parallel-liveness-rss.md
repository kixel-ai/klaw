# [S] Recover exact 8-thread liveness peak RSS after PR #225

## Hosts

- linux - measures Linux `VmHWM` peak RSS
- x86_64 - paired comparison against the `v0.9.0` x86-64 baseline

## Goal

Attribute and eliminate the +12% to +21% exact 8-thread liveness peak RSS regression introduced in [PR #225](https://github.com/kixel-ai/klaw/pull/225) (`SendCreditStreams` 4-group `1.39 GiB -> 1.56 GiB`, `Alternating bit` `280.6 MiB -> 339.4 MiB`) while preserving `#225`'s throughput gains, and guard heap-backed liveness memory in `tests/memory_budget.rs`.

## Plan

- First profile and attribute the peak RSS delta between `v0.9.0` (`b279a735`) and `HEAD` (`d7db0df`) on `credit-four` and `abp` exact 8-thread liveness (e.g., per-phase allocation/peak tracking across BFS expansion, numbered resolution, `Share::share`, and SCC/Tarjan) to pinpoint the exact source of the +170 MiB / +59 MiB peaks before editing.
- Test candidate hypotheses from `#225` and address the measured root cause(s):
  - `Share::share` (`src/liveness/recall.rs:258-264`) converting `Exact` chunks into `SharedChunk` (two separate `Vec<Q>` and `Vec<u32>` allocations via `.collect()` + `.unzip()` vs retaining compact storage without peak duplication or allocator fragmentation).
  - Per-worker `sources` / `spares` / bin buffer growth and lifetime across levels in `src/parallel.rs` (`sources: Vec<Option<M>>`, `source_refs`, `source_free`, `spares`), plus concurrent phase overlap during level-barrier resolution.
- Run paired 5-sample Linux x86-64 comparisons against `v0.9.0` (`b279a735`) and `HEAD` (`d7db0df`) on `credit-four` and `abp` (exact and 128-bit, 8-thread liveness), confirming peak RSS returns to or below `v0.9.0` without regressing throughput.
- Add a small exact 4-thread liveness budget test on a model with **heap-backed states** (e.g., `Vec`-backed channels where `needs_drop::<M>()` is true, unlike `Lanes`) in `tests/memory_budget.rs`, and tighten the existing exact liveness bytes/state budget if headroom drops meaningfully.
- Verify with `nix develop --command quest gate just ci`, `just miri`, and `just tsan`.

## Related

- [repin-bench-baseline](/quest/m7/repin-bench-baseline.md) - re-pins nightly `BASE` and refreshes charts once all `m7` perf quests land
