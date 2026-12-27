# Vision

AI writes Rust faster than humans can review it; unit tests only check the orders someone thought to write. `klaw` makes TLA+-grade exhaustive model checking as routine as `cargo test` — on shipped Rust, orders of magnitude faster than TLC, written and audited cold-start by coding agents.

## North star

- **Kill drifting specs for Rust.** Dogfood first on `moq-dev`/`kixel-ai` protocols and work cold-start on any gnarly Rust crate — QUIC, HTTP/2, relays, async drivers, storage — wiring `klaw` into shipped code to prove safety, deadlocks, recoverability, and fair liveness across millions of interleavings, or return a shortest safety trace or a replayable shortest-stem lasso.
- **Anti-slop verification by construction.** When agents write models, the real threat is vacuous passes, hidden mutations, hash collisions, silent depth cuts, and broken reductions. Make lying models fail loud: exact `Eq` default, refusal-before-acting, explicit depth claims, reachability witnesses, auditing, and brute-force + TLC oracles.
- **Meet Rust where it lives.** Pull protocols toward pure sans-IO state machines (`Machine` + `Fair`) where reductions and `WF`/`SF` liveness shine. Where code isn't `Clone` or hides in `Future`/`Waker` state, bounded histories and std-only `Tasks` catch ordering, stale-waker, and cancel-safety bugs with no runtime swap.
- **Bridge bounded checking to unbounded proofs.** Lean (`kixel-ai/rind`) and Rattle (`kixel-ai/rattle2`) prove component contracts for all inputs; `klaw` proves multi-actor interleavings and fair liveness where provers stall. Keep `klaw` standalone with a minimal `#![never_panics]` pure-Rattle safety + `Fair` liveness core (`rattle/klaw/`, memory/panic-freedom proved, semantics checked by nightly parity) so `.rt` protocols check natively without a DSL and lock witnesses into unbounded suites.
- **10× CPU/RAM engines and agent-first UX.** Push CPU BFS, liveness, and dev-build speed to hardware limits, keep `klaw.kixel.me` instant in WASM, keep trace JSON/CLI diffs lean (`publish = false` until external usage earns crates.io semver), and prove cold-start agent usability via `eval/cold-start/`.

## Anti-goals

- **No spec DSL.** No TLA+/Quint/Spock language or codegen DSL; models stay plain Rust (or Rattle in `rattle/klaw/`) calling shipped code.
- **No GPU checker.** GPU kernels require fixed-layout languages and abandon real Rust. Steal CPU/memory tricks; leave the GPU.
- **No unsound shortcuts.** No POR whose independence can't be proved on arbitrary Rust, no lossy-by-default hashing, no silent truncation.
- **No temporal-logic kitchen sink.** Skip full LTL/Büchi, MDPs, SMT, AnTT temporal mechanization, and speculative refinement/assumption layers unless real models deform without them.
- **No runtime or log parsers in core.** Don't merge with runtimes (`kio`), replace `loom`/`shuttle`/`turmoil`, or parse domain logs (qlog, NDJSON) in core.
- **No GUI sprawl or monorepo absorption.** Keep `kixel-ai/klaw` standalone (never fold into `rattle2` or `moq`) and avoid unconsumed offline HTML viewers or dashboard bloat.
- **No overclaiming.** State exact proof boundaries — bounds, assumptions, fairness, and what stays unchecked. Never call bounded checking unbounded, or tested glue proven.
