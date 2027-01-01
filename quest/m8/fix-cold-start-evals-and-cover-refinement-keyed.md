# [S] Fix cold-start eval runner bugs and add Refinement and keyed History tasks

## Goal

Fix the concrete offline/iterative runner bugs in `eval/cold-start/run.py`, trim unused live-runner complexity, and add two reference-verified cold-start tasks exercising `klaw`'s `0.10` headline features (`Refinement` and `Histories::key`) wired into gate `eval-check`.

## Plan

- Decided 2027-01-01 (maintainer, `/quest-plan`): ✅ **Keep reference `eval-check`, fix `eval/cold-start/run.py` bugs, add `Refinement` and `Histories::key` tasks, and trim/freeze unused live-runner extras** — `eval/cold-start/` currently has 0 of 7 tasks covering `Refinement` or `Histories::key` while carrying unfixed bugs in `--local --cargo-home` and `--mode iterative` (rejected: pruning the entire live `--runner` path; leaving `eval/cold-start/` untouched).
- **Fix `eval/cold-start/run.py` and task prompt bugs:**
  - Remove the dead tautology `if args.local and args.cargo_home is not cargo_home:` and fix `--local --cargo-home` offline seeding so a fresh Cargo home works with `--offline` without leaking `klaw` sources or copying the full `registry/` 7 times.
  - Use `replace_once(...)` in `--mode iterative` so preamble edits cannot silently produce contradictory instructions.
  - Fix or remove the brittle `turns` scraper regex (`^\s*(?:turn|iteration)\s+(\d+)`) and trim unnecessary custom lexing/live-runner extras not needed by reference grading or clean live runs.
  - Document `{root}`, `{cargo_home}`, and `{resolver}` placeholders in `eval/cold-start/README.md`, and add `delayed_ack` to the `pub fn check()` summary in `eval/cold-start/tasks/06-quic-stream-reset/prompt.md` so it matches `grade.rs`.
- **Add `Refinement` and `Histories::key` cold-start tasks:**
  - Add a realistic, compact `Refinement` task (concrete implementation vs abstract spec with a seeded bug caught by `refinement(...)`, verified on both buggy and fixed trees via `eval-check`).
  - Add a realistic, compact `Histories::key` task (non-`Clone` state/driver where audited key deduplication `.key(...).audit()` / `.audit_merges()` scales past shallow depth and catches a seeded bug, verified on both trees via `eval-check`).
  - Keep both tasks aligned with `manifests.py`'s `klaw = "0.10"` starter check and expand `eval/cold-start/test_run.py` for every `run.py` fix.
- **Verification:** Run `just fix`, `nix develop --command quest gate just ci` (including `eval-check` and `manifest-check`), and `python3 -m unittest eval/cold-start/test_run.py`.
