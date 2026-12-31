# m8 — 0.10.x verification hardening, CI gates, and 0.10.1 release

## Goal

Close the oracle, fuzzer, Miri/TSan, memory-budget, CI/release, WASM/browser, and eval-grader blind spots surfaced by the post-`m7` audit, measure and trim liveness stem/recall overhead, and cut `0.10.1` once the `m0` bug fixes land — keeping the `0.10.x` public API non-breaking until `moq-dev/moq` merges its upgrade to `0.10.x` ([moq-dev/moq#14949](https://github.com/moq-dev/moq/issues/14949)).
