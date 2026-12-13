# [S] Tighten the agent prompt and ship a reusable klaw skill

## Goal

Replace the overly broad `"Find all implicit invariants..."` prompt in [README.md](/README.md) and [site/index.html](/site/index.html) with a focused, repeatable verification workflow, and ship a reusable `skills/klaw/SKILL.md` in this repository (linked from both the README and site) that guides coding agents to build sound, non-vacuous `klaw` models against production Rust.

Non-goals: building a `cargo klaw` CLI or code generator, or shipping a compiler driver (MIR purity checking lives in `kixel-ai/rust2`'s `rust-pure`).

## Plan

Decided 2026-12-12 (maintainer, `/quest-plan`):
- ✅ Ship a reusable `SKILL.md` in this repo alongside tightened prompt, README, and site docs (rejected: prompt/README docs only without a skill file; building a companion CLI).

Implementation:
- Tighten the copyable agent prompt in `README.md` and `site/index.html` so agents target the most consequential implicit invariants in production code directly, choose `Machine`/`Explore` vs `klaw::history`, prove each rule's preconditions are reachable with a witness (`find`), confirm a deliberately broken variant fails (negative control), turn counterexamples into regression tests, and report bounds, assumptions, and uncovered behavior.
- Add `skills/klaw/SKILL.md` covering:
  - Choosing state-graph exploration (`Machine`/`Explore`) vs bounded replay (`klaw::history`).
  - Keeping models sound and deterministic (no clocks, OS RNG, `HashMap` iteration order, or ignored fields in `Hash`; use `.exact()` while developing).
  - Choosing small finite domains, symmetry reduction (`.canonical()`), weak/strong fairness (`Fair`), and differential checking (wrapping two implementations in one `Machine`/`History` to find the shortest divergence).
  - Avoiding vacuous passes (reachability witnesses, negative controls, checking `quiet()` / deadlocks, and reporting `max_states`/`max_depth`/fingerprint assumptions).
- Link `skills/klaw/SKILL.md` from `README.md` and `site/index.html`, and verify `just site` and `quest check`.
