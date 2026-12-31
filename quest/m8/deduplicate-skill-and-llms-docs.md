# [S] Deduplicate skills/klaw/SKILL.md and llms.txt and fix stale implementation details

## Goal

Remove stale internal implementation claims from `llms.txt` and `skills/klaw/SKILL.md` and eliminate the ~35–40% cross-file duplication across their combined 42.3 KB (~10.5k token) consumer agent context — giving each file one clear role while preserving `eval/cold-start/` pass rates and all doctests.

## Plan

- Decided 2026-12-31 (maintainer, `/quest-plan`): ✅ **Deduplicate `skills/klaw/SKILL.md` and `llms.txt` into complementary roles (target ~25–29 KB combined) and remove internal layout/BFS details, verified by `just eval-check`, `just site-check`, and a paired cold-start eval check** — external coding agents load both files together (`42.3 KB`), where duplicated explanations of `Refinement`, `Tasks`, reductions, audits, and parallelism waste context and cause silent drift such as `llms.txt:120` still claiming `Option<&'static str>` after PR #240 switched `Refinement` to `init_mismatch: bool` (rejected: only patch the two stale lines; drop consumer doc cleanup).
- **Remove stale / fragile implementation details:**
  - In `llms.txt:120-124`, delete the stale per-state struct-layout sentence (`Option<&'static str>` initialization marker and pointer counts, drifted in PR #240 / `src/refine.rs:91`); keep only observable behavior (equality/hashing/debug ignore projection/mapping, predicates read `state.concrete()`, no inherited abstract fairness).
  - In `skills/klaw/SKILL.md:162`, replace the internal BFS single-parent carry detail with the public contract only (`History::init` and `step` may be replayed from scratch for every prefix; keep them pure and fast). Coordinate with `/quest/m7/history-one-step-lookahead.md`, which also touches that line.
- **Give each file one non-overlapping job while keeping `SKILL.md` self-contained for `SKILL.md`-only readers (target ~14–16 KB for `SKILL.md`, ~11–13 KB for `llms.txt`):**
  - `skills/klaw/SKILL.md`: workflow, mode selection, modeling judgment, pitfalls/anti-slop checks (non-vacuous witnesses, overlapping fairness, `Tasks` blind spots, small finite domains, counterexample classification), one concise template, concise `Report`/`Error` handling and core builder rules needed by `SKILL.md`-only readers (since `README.md:156-163`'s copy-paste prompt links only `SKILL.md`), and reporting format. Point to `llms.txt` for the exhaustive compile/panic builder table and extra templates instead of repeating prose paragraphs verbatim.
  - `llms.txt`: concise API reference, runnable templates (`Machine` and `History` + `Tasks`), `Refinement` contract, `Report`/`Error` summary, and the compile/panic builder table as the single source of truth.
- **Preserve every doctest and cold-start guarantee:**
  - Keep all runnable Rust blocks valid under `cargo test --doc` (`[tests.doctest]` compiles both `skills/klaw/SKILL.md` and `llms.txt`).
  - Run `nix develop --command quest gate just ci` (including `doctest` and `eval-check`), `just site-check`, and paired live cold-start eval comparisons (`eval/cold-start/run.py --local --mode one-shot --runner '<agent command>' --cargo-home .tmp/eval-cargo-home` against `main` vs the branch on all 7 tasks — both the default two-file workspace and a `SKILL.md`-only workspace where `llms.txt` is omitted) before landing to confirm no regression in `first_try_compile`, `audit`, `witnesses`, `catches_bug`, or `uses_api`.

## Related

- [/quest/m7/history-one-step-lookahead.md](/quest/m7/history-one-step-lookahead.md) - also updates `skills/klaw/SKILL.md:162` for `History` replay behavior
- [/quest/m9/tighten-history-and-refinement-typestates.md](/quest/m9/tighten-history-and-refinement-typestates.md) - updates `llms.txt` and `skills/klaw/SKILL.md` for `0.11.0` typestate changes
