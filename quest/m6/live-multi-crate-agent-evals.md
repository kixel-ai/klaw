# [M] Upgrade cold-start agent evals to scheduled live multi-crate runs

## Goal

Turn `eval/cold-start/` from a reference-compile smoke test into a real continuous cold-start agent benchmark: support both strict one-shot and iterative (`cargo test`-enabled) agent runs, add 2–3 real-world gnarly Rust subsystem tasks (protocol/async/storage), and schedule a weekly + manual-dispatch live-agent workflow that tracks pass rates and surfaces recurring doc/API friction.

## Plan

- Decided 2026-12-29 (maintainer, `/quest-plan`): ✅ **Upgrade `eval/cold-start/` with iterative + one-shot modes, real-world Rust crate tasks, and a scheduled weekly/dispatch live-agent workflow (not blocking PR merges)** — fulfills `VISION.md`'s cold-start agent usability promise with real multi-model evidence rather than reference-only compiles (rejected: keep `eval/cold-start/` manual-only and synthetic-only).
- Runner & grading upgrades (`eval/cold-start/run.py`, `eval/cold-start/preamble.md`):
  - Keep strict one-shot mode (`--mode one-shot`, preserving `first_try_compile`) and add `--mode iterative` where the agent may run `cargo test` inside the isolated sandboxed workspace to iterate until green (recording turns, wall time, audit pass, bug catch, witness quality, and contract scores).
  - Add a `--local` option for live agent runs (building starter crates against this checkout's `klaw` rather than crates.io) so weekly runs on `main` never break when `main` carries unreleased API changes ahead of crates.io, while retaining published-crate mode for release-tag verification.
  - Keep `--verify-reference` fast and deterministic for `just eval-check` (gate CI).
- Real-world subsystem eval tasks (`eval/cold-start/tasks/`):
  - Add 2–3 gnarly multi-file Rust subsystem tasks modeled on real production bugs (e.g. a QUIC/HTTP2 stream credit + reset state machine, a cancel-safe async channel/driver using `Tasks`, and a crash-recoverable WAL/storage state machine) with realistic planted ordering/liveness/waker bugs, reference models, and strict graders.
  - Ensure `just eval-check` verifies every new task's reference model against buggy and fixed trees.
- Scheduled live-agent workflow (`.github/workflows/agent-eval.yml`):
  - **Recurring schedule & lifecycle:** runs weekly (cron) on `main` (using `--local` against the checkout's `klaw` so unreleased APIs on `main` never fail pre-flight) plus `workflow_dispatch` (configurable model/mode/task/published-vs-local), gated on `just eval-check` passing first; uploads structured JSON + Markdown scorecards as workflow artifacts and alerts via `alert.yml` / files a regression issue when any model's pass rate drops below threshold. Remains active continuously across `0.x` → `1.0` releases (review/prune tasks when APIs change).
  - Document exact invocation and sandbox isolation in `eval/cold-start/README.md` (removing token-cost timidity framing).
- Verify with `nix develop --command quest gate just ci` and `just eval-check`.

## Related

- [/quest/m5/harden-ci-gates-and-lints.md](/quest/m5/harden-ci-gates-and-lints.md) - promotes `eval-check` to path-scoped gate CI
- [/quest/m6/refinement-checking.md](/quest/m6/refinement-checking.md) - can add a refinement task once shipped
