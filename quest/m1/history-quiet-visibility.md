# [S] Surface quiet checks and terminal witnesses in history searches

## Goal

Make it impossible for a `History::quiet` rule to go silently unchecked without callers being able to observe how many terminal histories were checked or require a terminal witness.

## Plan

Dogfooding `klaw 0.6.0` on both `str0m` and `quinn-proto` independently hit silently vacuous `History::quiet` rules: when the history bound is too shallow or an event (like retransmit) is always enabled, no history is terminal shorter than `depth`, so `History::quiet` never runs — yet `Stats` reports no quiet count and a `.cover` witness can match at `len == depth` where `quiet` is skipped.

- Add `pub quiet: usize` to `Stats` (`#[non_exhaustive]` in `src/lib.rs`) counting quiet states checked in `Checker` (including parallel and liveness runs) and terminal histories checked by `History::quiet` in `Histories`.
- Depending on the API choice in `## Waiting`, also let `Histories::cover` require a witness on a terminal history checked by `quiet` (not merely a history at `len == depth`).
- Verify `Stats::quiet` against the brute-force `Oracle` in `src/history/test.rs` and `src/oracle.rs`, plus tests showing a vacuous `quiet` check reports `stats.quiet == 0`.

## Waiting

- Maintainer: Choose how `Histories` exposes terminal-history reachability beyond `Stats::quiet`:
  - Add `Stats::quiet` plus `Histories::cover_quiet(name, pred)` (additive, non-breaking) (Recommended) - lets callers require a witness checked by `History::quiet` without breaking existing `.cover(|model, obs| ...)` closures
  - Add `Stats::quiet` and change `Histories::cover` to `|model, obs, quiet|` matching `Checker::cover` - unifies both APIs at the cost of a breaking change for `0.7.0`
  - Add `Stats::quiet` only - smallest API surface; callers assert `stats.quiet > 0`
