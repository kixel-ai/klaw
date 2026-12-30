`klaw` is an exhaustive model checker for shipped Rust: pure state machines (`Machine`, `Fair`), bounded non-`Clone` histories (`History`), std-only async futures (`Tasks`), safety/deadlock/witnesses, graph properties (recoverability, deadlines, past-time), and weak/strong fairness liveness, targeting native and `wasm32-unknown-unknown`. See [VISION.md](VISION.md), [README.md](README.md), [CONTRIBUTING.md](CONTRIBUTING.md), and [quest/README.md](quest/README.md).

# Core Invariants

- **Soundness and anti-misuse ergonomics first.** Make invalid model/builder states unrepresentable at compile time and loud at runtime. Never silently skip states, drop fairness obligations, accept a broken model, or overclaim proof boundaries.
- **Prove semantics and concurrency, never inspect.** Back every engine or semantic change with differential oracles (brute-force graph checks, trace/lasso replay, and `just tlc-oracle`). Never weaken, skip, or discard existing oracle or differential assertions to make a refactor pass.
- **No unverified `unsafe`.** Keep `src/` safe Rust except isolated SIMD intrinsics (`src/hash/aes.rs`); any `unsafe` or lock-free concurrency change requires unwind-safety analysis and the native concurrency stress and differential tests.
- **Rewrite and prune ruthlessly (pre-1.0).** Prefer the cleanest long-term architecture shipped in a clean breaking minor release over compat shims, duplicate engines, or incremental patchwork. Delete dead code, unconsumed surfaces, and version-archaeology prose (`"In 0.9..."`).
- **Lean runtime crate, heavy verification.** Keep published `[dependencies]` minimal (`hashbrown` only, no feature flags); spend compute freely on formal proofs, oracles, fuzzers, benchmarks, and live cold-start agent evals.

# Development

- PRs target `main` (PRs run no CI; `queue.yml` gates merges via `just ci --fail-fast`).
- Run `just fix` to format/sort/shear, and `just ci` (`nix develop --command quest gate just ci` where Nix is) before pushing.
- Also run nightly/perf checks whenever touching their blast radius:
  - Search, matching, audit, or property/liveness semantics: `just tlc-oracle`
  - Public API, `llms.txt`, `SKILL.md`, or `eval/cold-start/`: `just eval-check` and `just site-check`
  - Hot-path search, liveness, or matching code: paired `bench/compare` throughput + peak RSS check
  - Unsafe or lock-free concurrency: `just miri` and `just tsan`

Quests: before any work, run `quest context` and follow it, or read https://github.com/kixel-ai/quest/blob/main/docs/context.md where `quest` is not installed, unless this session already holds its rules.
