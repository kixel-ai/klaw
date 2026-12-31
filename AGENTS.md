`klaw` is an exhaustive model checker for shipped Rust (`Machine`/`Fair`, `Refinement`, `History`, `Tasks`), targeting native and `wasm32-unknown-unknown`. See [VISION.md](VISION.md), [CONTRIBUTING.md](CONTRIBUTING.md), and [quest/README.md](quest/README.md).

# Core Invariants

- **Soundness and anti-misuse ergonomics first.** Make invalid model/builder states unrepresentable at compile time and loud at runtime. Never silently skip states, drop fairness obligations, accept a broken model, or overclaim proof boundaries.
- **Prove semantics and concurrency, never weaken or fake checks.** Back engine/semantic changes with differential oracles (brute-force, trace/lasso replay, TLC). Never weaken, skip, or discard existing assertions. Verify new tests fail without the fix and execute their target path (`.threads(n)` keeps levels below `2 * SPREAD` = `256` on one worker even in unit tests, and `flood::BLOCK` is `4096` outside `cfg!(test)`; unit tests must pass `Parallel { threads, spread: 1 }` as in `src/parallel/test.rs:70`, or integration tests must reach level width ≥ `256` and > `4096` states).
- **Unwind-safe concurrency.** Any `unsafe`, lock-free, or shared-mutex change requires unwind/poison-safety analysis (no partial mutation before fallible user `Clone`/`Hash`/`Eq`).
- **Rewrite and prune ruthlessly.** Prefer clean architectures over compat shims or duplicate engines; delete dead code, unconsumed surfaces, and version-archaeology prose.

# Development

- Before pushing, run `just fix` and `just ci` (`nix develop --command quest gate just ci` where Nix is).
- Also run nightly/perf checks matching your blast radius:
  - Public API, `README.md`, `llms.txt`, `skills/klaw/SKILL.md`, or `site/`: `just site-check` (plus `just site-browser-check` when touching `site/`)
  - Search, liveness, `History`, or `Tasks` semantics: `just fuzz-smoke`
  - Hot-path search, liveness, matching, or `History`: paired `bench/compare` throughput + Linux `VmHWM` peak RSS check
  - `unsafe` or lock-free/parallel concurrency: `just miri` and `just tsan` (`just tsan` requires Linux `x86_64`)

Quests: before any work, run `quest context` and follow it, or read https://github.com/kixel-ai/quest/blob/main/docs/context.md where `quest` is not installed, unless this session already holds its rules.
