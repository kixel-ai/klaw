# [S] Surface quiet checks and terminal witnesses in history searches

## Goal

Make it impossible for a `History::quiet` rule to go silently unchecked without callers being able to observe how many terminal histories were checked or require a terminal witness.

## Plan

Dogfooding `klaw 0.6.0` on both `str0m` and `quinn-proto` independently hit silently vacuous `History::quiet` rules: when the history bound is too shallow or an event (like retransmit) is always enabled, no history is terminal shorter than `depth`, so `History::quiet` never runs — yet `Stats` reports no quiet count and a `.cover` witness can match at `len == depth` where `quiet` is skipped.

- Add `pub quiet: usize` to `Stats` (`#[non_exhaustive]` in `src/lib.rs`) counting quiet states checked in `Checker` (including parallel and liveness runs) and terminal histories checked by `History::quiet` in `Histories`.
- Change `Histories::cover` so its predicate receives `(model: &H, observation: &H::Observation, quiet: bool)` matching `Checker::cover`'s `quiet: bool` parameter (evaluating goals once `quiet` is settled, or recording terminal hits without double-replaying where possible, while keeping broken rules taking precedence over missing goals). Update doctests, tests, examples, and `skills/klaw/SKILL.md`.
- Verify `Stats::quiet` and `quiet: bool` goal predicates against the brute-force `Oracle` in `src/history/test.rs` and `src/oracle.rs`, plus tests showing a vacuous `quiet` check reports `stats.quiet == 0` and fails a `quiet`-requiring `.cover` goal.

Decided 2026-12-16 (maintainer, `/quest-run`): ✅ add `Stats::quiet` and change `Histories::cover` to `|model, obs, quiet|` matching `Checker::cover` for the best long-term API (breaking for `0.7.0`) (rejected: `Histories::cover_quiet` shim, `Stats::quiet` only).
