# Engine scaling

## Goal

Scale `klaw`'s safety, `.cover()`, `.exact()`, and `.live()` engines to 10x-100x throughput on multi-core hosts and lower peak memory across sparse and dense models, with zero model rewrites for `moq-dev/moq`'s existing state machines (the sole semver-breaking API changes, for `parallel-live.md`, landed ahead of `0.7.0`). Opt-in partial-order reduction, disk-spill BFS, symmetric liveness, and reversible-step APIs are out of scope for this epic.
