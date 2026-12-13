# [S] Speed up the tiny-graph safety oracle

## Goal

Keep the differential safety test out of nextest's slow report without raising its threshold or reducing the graph, bound, matching or threading cases. In [the audit PR](https://github.com/kixel-ai/klaw/pull/32), `oracle::safety_verdicts_match_tiny_graphs` took 9.03 s in one gate and 31.50 s (SLOW) in another. It exercises searches with auditing disabled.

## Plan

Measure where the seeded cases in `src/oracle.rs` spend time, including repeated worker creation. Verify the same cases and verdicts before and after the change.
