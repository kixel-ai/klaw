# [S] Isolate and recover History branching throughput after PR #224

## Hosts

- linux - paired `async-sem` timing and `VmHWM` comparison

## Goal

Isolate the cause of the 33% `async-sem` `History` throughput regression between `0.9.0` (`0.505 s`, `1.95M histories/s`) and `0.10.0` (`0.672 s`, `1.47M histories/s`), recover branching `History` throughput while keeping live state memory strictly bounded, and preserve all `History` soundness and `tests/memory_budget.rs` invariants.

## Plan

- Run a paired same-host comparison on `async-sem` across `v0.9.0` (`b279a735`), [PR #224](https://github.com/kixel-ai/klaw/pull/224) (`dfde6db`), and `HEAD` (`d7db0df`) to isolate how much of the slowdown came from removing level-wide live state storage (`#224`) vs keyed-search checks and per-child overhead (`#228`).
- Recover hot-path throughput without reintroducing unbounded O(width) live state storage:
  - Keep the serial non-keyed, non-audited fast path free of key-table and scratch overhead.
  - Evaluate bounded O(1)/depth-bounded live-state reuse (for example, carrying the parent state into its final offer or maintaining a small fixed-cap/depth-bounded live-state cache rather than only single-parent single-offer chains (`let chain = level.len() == 1 && events.len() == 1` at `src/history.rs:1797`)) while proving peak live states remain strictly bounded regardless of level width.
- Verify with paired `async-sem` runs, `tests/memory_budget.rs`, `nix develop --command quest gate just ci`, and `just fuzz-smoke`.

## Related

- [rewrite-history-key-dedup](/quest/m7/rewrite-history-key-dedup.md) - shares `src/history.rs` search loop
- [repin-bench-baseline](/quest/m7/repin-bench-baseline.md) - re-pins nightly `BASE` and refreshes charts once all `m7` perf quests land
