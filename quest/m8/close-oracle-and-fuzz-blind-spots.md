# [M] Close TLC oracle, multi-worker differential, and fuzzer blind spots

## Goal

Fix the false-pass depth check in `tests/tlc_oracle.rs` and expand TLC cross-checks, multi-worker (`spread` + production-threshold) differential suites, and `tests/fuzz.rs` so graph properties, `canonical`, `quotient` intra-key cycles, `Refinement`, `Histories::key`, and randomized `Tasks` schedules are mechanically verified.

## Plan

- Decided 2026-12-31 (orchestrator, `/quest-plan`): ✅ **Close the multi-worker differential gap with seeded unit suites in `src/` calling `crate::tests::spread(..., 2..=4)` plus a few cheap production-threshold public-API tests (~8192-state fan)** — `search::SPREAD` is always 128 (`cfg!(test)` only lowers `flood::BLOCK` and `POLL`), so unit suites with `spread` give broad combinatorial multi-worker coverage without adding hidden public knobs or global env vars, while ~8192-state fan tests (level width ≥ 256, graph size > 4096) prove the production `SPREAD` and `flood::BLOCK` paths directly (rejected: `#[doc(hidden)]` or env-var threshold override; only large-graph integration tests).
- **Fix `tests/tlc_oracle.rs` bugs & expand TLC cross-checks:**
  - At `tests/tlc_oracle.rs:473-479`, do not discard `steps` on multi-rule safety, and do **not** require `klaw_steps == tlc_steps` (since `klaw` checks level quiet states before reporting deeper step/invariant violations and can report a deadlock one step shorter than TLC's first-seen error). Compare `klaw`'s trace length against an independent brute-force shortest violation of the graph (and verify `klaw_steps <= tlc_steps`). Clamp `QUEST_WORKERS` with `.max(1)` at line 321.
  - Leave shared `At::step` (`tests/common/tlc.rs:81-87`) unchanged so the single-variable `s` TLA+ module stays valid; add a separate small TLC quotient generator whose TLA+ module models both the key and inner-state variable (`s` and `p`) to cross-check intra-key non-stuttering steps (`from != to && key(from) == key(to)`), and add multi-property `live()`, safety+liveness, and `Refinement` cases to `tests/tlc_oracle.rs`.
- **Close the multi-worker differential gap:**
  - Add seeded randomized differential unit suites in `src/` using `crate::tests::spread(..., 2..=4)` over the shared graph generators (including the TLC graph generator, comparing spread against serial while TLC checks serial) covering `canonical` + all 9 `properties()`, `quotient` + `live()`, `fingerprint` + `live()`, and `on_progress` mid-level stops.
  - Add targeted public-API integration tests at production thresholds (a fan with level width ≥ 256 and > 4096 states, e.g., ~8192 states) with known verdicts exercising multi-worker BFS (`SPREAD = 128`) and multi-block `flood` (`BLOCK = 4096`).
- **Expand `tests/fuzz.rs`:**
  - Add randomized fuzzing for all 9 `Graph` properties (`Checker::properties()`), `canonical()`, `Error::Vacuous` (not unconditionally `.allow_vacuous()`), `LassoFairness`, multi-property `live()`, `max_states`/`max_depth` on `live()`/`properties()`, `Histories::key` (with `max_histories`, `max_depth`, `audit`, `audit_merges`, `threads`), and `Refinement`.
  - Replace the single hardcoded 3-task `TaskProgram::new()` in `task_history_has_an_independent_schedule_oracle` (`tests/fuzz.rs:660-874`) with seeded randomized async task/waker/cancellation programs controlled by `KLAW_FUZZ_SEEDS`.
  - Expand `safety_fuzz_smoke` to branching graphs (`transition`, `commit.require`, `quiet`, `fingerprint`, `canonical`, `cover`, `find`, `max_states`) and expand `panic_fuzz_smoke` across `transition`, `quiet`, `fairness`, `Property`, `cover`, `canonical`/`quotient`, and `.live()`/`.properties()`.
- **Verification:** Add `Refinement` back to the `just fuzz-smoke` blast-radius line in `AGENTS.md` once `Refinement` fuzzing is in `tests/fuzz.rs`, and run `nix develop --command quest gate just ci`, `just tlc-oracle`, and `just fuzz-smoke`.

## Required

- [/quest/m0/fix-history-key-bounds-and-audit.md](/quest/m0/fix-history-key-bounds-and-audit.md) - fixes `Histories::key` bound and audit bugs before fuzzing them
- [/quest/m0/fix-refinement-soundness-and-stay.md](/quest/m0/fix-refinement-soundness-and-stay.md) - fixes `Refinement` soundness bugs before fuzzing them
