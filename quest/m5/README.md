# m5 — Post-0.10.0 verification hardening, performance recovery, and pruning

## Goal

Recover parallel liveness throughput and memory headroom after [PR #209](https://github.com/kixel-ai/klaw/pull/209), refresh Linux x86-64 benchmark baselines and charts, lock down mechanical safety/CI gates (`unsafe_code`, `hashbrown`-only deps, path-scoped `eval-check` and `tlc-oracle`, Miri/TSan/Crew concurrency checks, fixed TLC quotient and fuzz oracles, deterministic allocation/RSS regression gates), prune version-archaeology clutter from docs, and automate `klaw.kixel.me` deployment and cross-browser verification.
