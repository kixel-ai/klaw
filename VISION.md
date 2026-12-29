# Vision

AI writes Rust faster than humans can review it; unit tests only check the orders someone thought to write. `klaw` makes exhaustive model checking the default verification layer for shipped Rust — from millisecond `cargo test` checks to billion-state protocol proofs, written, audited, and scaled by coding agents.

## North star

- **Kill drifting specs for Rust.** Wire `klaw` directly into real production crates — `moq-dev`/`kixel-ai` protocols, QUIC, HTTP/2, relays, async drivers, storage — proving safety, deadlocks, recoverability, deadlines, past-time rules, fair liveness, and refinement against abstract specs, returning shortest traces or replayable shortest-stem lassos.
- **Anti-slop verification by construction.** Make lying or sloppy agent-written models unrepresentable at compile time and loud at runtime: exact `Eq` default, consuming transitions, explicit depth claims, non-vacuous properties, reachability witnesses, audit-gated reductions, and deep/exhaustive model audits.
- **Prove the checker itself and compose with unbounded provers.** Back every engine algorithm with brute-force, TLC, Miri, and concurrency oracles — and formally verify `klaw`'s own core (WF/SF fair-SCC splitting, lasso soundness, quotient/symmetry preservation, graph fixed points) in Lean (`proofs/`). Use `klaw` to falsify invariants, check refinements, and lock witnesses alongside unbounded provers (Lean, Verus, Kani).
- **Meet Rust where it lives, without hitting depth walls.** Pull protocols toward pure sans-IO `Machine` + `Fair` models where symmetry, quotient, and `WF`/`SF` liveness shine — including permutation-annotated symmetric liveness. For non-`Clone` code and real `Future`s, scale `History` + std-only `Tasks` beyond shallow replay via audited state-key deduplication and audited sleep-set partial-order reduction.
- **Hardware-limit engines and continuous agent-proven UX.** Dominate every explicit-state Rust checker on throughput and bytes/state at every core count, scale past single-machine RAM (100M–1B+ states, in-RAM and out-of-core), keep dev-build runs fast for tight agent loops, keep `klaw.kixel.me` instant in WASM, and prove cold-start agent mastery with live automated agent evals on real Rust crates — not synthetic compiles alone.
- **Ship the cleanest long-term design fast.** Before 1.0, break cleanly instead of carrying compat shims or patched-over engines. Ruthlessly delete dead abstractions, unconsumed surfaces, and stale docs as better architectures emerge.

## Anti-goals

- **No separate spec DSL.** Models stay plain Rust calling shipped code directly — zero external specification languages or codegen that can drift from production code.
- **No unsound shortcuts.** No silent state/depth truncation, lossy-by-default hashing, or unaudited reductions. Every reduction (symmetry, quotient, POR/sleep sets, state-key dedup) or approximation (fingerprints) must be mechanically proved, audited, or explicitly opted into.
- **No overclaiming.** Surface exact proof boundaries — bounds, assumptions, fairness, and unchecked behavior. Never present bounded checking or sampled testing as an unbounded proof.
- **No runtime lock-in or unconsumed surface bloat.** Stay a standalone, zero-config, minimal-runtime-dependency crate; no async runtime swaps, domain log parsers, or unconsumed wrappers/viewers.
