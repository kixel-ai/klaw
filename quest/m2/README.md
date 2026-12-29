# m2 — Non-breaking engine and soundness hardening

## Goal

Rework `klaw`'s internal parallel engine, visited-state storage, audit modularity, and additive symmetry support for graph properties without breaking the `0.8.x` public API while downstream `moq-dev/moq` upgrades onto `0.8.0`.
