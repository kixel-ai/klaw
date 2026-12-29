# [M] Close differential oracle blind spots, add exhaustive audit, and add property fuzzing

## Goal

Close hidden gaps in `klaw`'s differential test suites — replacing the no-op quotient in `tests/tlc_oracle.rs`, adding an independent `History`+`Tasks` brute-force oracle, making oracle assertion helpers un-ignorable, adding an exhaustive `Eq`/`Hash` audit mode beyond the 256+256 reservoir sample, and adding a high-iteration randomized graph/history fuzzing suite.

## Plan

- Decided 2026-12-29 (maintainer, `/quest-plan`): ✅ **Fix the no-op TLC quotient oracle, expand TLC/brute-force differential coverage (vacuity, canonical graph properties, `History`+`Tasks`), add exhaustive `Eq`/`Hash` auditing, and add a continuous randomized fuzz harness** — closes real blind spots caught during the repository audit (`tests/tlc_oracle.rs:106` merges nothing because `At`'s `Eq` already compares `node` alone; PR #208 silently discarded `Oracle::expect_coverage`; `src/audit/sample.rs` caps conflict checks at 256+256 entries) (rejected: leave current oracle coverage and fixed 256-entry sampling unchanged).
- Fix and expand `tests/tlc_oracle.rs` & `tests/common/tlc.rs`:
  - Add a state-expanding counter/history field to a quotient wrapper around `At` (included in concrete `Eq`/`Hash`, projected out by `.quotient(|s| s.node)`) that advances **only on non-stuttering steps** (`from != to`, leaving self-loops unchanged so `klaw` and TLC keep identical stutter-free fairness semantics), validating real state-merging quotients (including `audit_merges()` and multi-threaded runs) against TLC.
  - Add TLC/brute-force differential coverage for `canonical` + graph properties and non-vacuous vs `.allow_vacuous()` conditional triggers.
- Independent `History` + `Tasks` brute-force oracle:
  - Build a small independent reference schedule explorer in `tests/` that enumerates all valid `TaskStep` / mixed-event sequences (poll, cancel, stale wake, background drivers, refusal, quiet settling, `walk_history` replay) and differentially asserts exact parity against `klaw::history` (serial, audited, and parallel).
- Make test oracle helpers impossible to silently discard:
  - Audit oracle helpers in `tests/` and `src/` (`Oracle::expect_coverage`, `compare`, `validate`, etc.) so functions that return verdicts/results carry `#[must_use]` and asserting helpers perform assertions directly rather than returning ignorable values.
- Exhaustive `Eq`/`Hash` conflict auditing:
  - Add an opt-in exhaustive audit mode (e.g. `Checker::audit_exhaustive()` or removing the 256+256 sampling cap for small/medium audited instances below a high threshold while keeping a clear documented bound) so models checking `Eq`/`Hash` soundness on compute-rich runs have zero sampling blind spot.
- Randomized graph & history fuzzer (`just fuzz-smoke` in nightly CI):
  - Add a deterministic, seed-configurable property/fuzz harness generating arbitrary `Machine`, `Fair`, and `History` instances (with panics, overlapping WF/SF classes, stutters, reductions, bounds, and `on_progress` stops) checking trace/lasso replay, serial-vs-parallel parity, and brute-force agreement across large nightly seed batches (10k+ cases) without adding external runtime deps.
  - Wire `[tests.fuzz-smoke]` into `quest.toml` (`nightly`) with a dedicated matrix job in `.github/workflows/nightly.yml` and add `--skip fuzz-smoke` to the `rust` matrix arm so it does not run twice or exhaust the `rust` job timeout.
- Verify with `nix develop --command quest gate just ci` and `just tlc-oracle`.

## Related

- [/quest/m4/fix-history-engine-and-tests.md](/quest/m4/fix-history-engine-and-tests.md) - restores strict `History` differential assertions that this quest hardens further
- [/quest/m5/harden-ci-gates-and-lints.md](/quest/m5/harden-ci-gates-and-lints.md) - runs the expanded `tlc-oracle` in path-scoped gate CI
