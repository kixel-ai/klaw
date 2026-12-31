# [S] Prune unrun scheduled agent-eval workflow and credential proxy

## Goal

Remove the unrun `.github/workflows/agent-eval.yml` workflow, its `alert.yml` trigger, and `eval/cold-start/anthropic_proxy.py` (along with proxy-only plumbing in `eval/cold-start/run.py` and stale docs in `eval/cold-start/README.md`) while keeping `just eval-check` in the CI gate, preserving manual local `eval/cold-start/run.py` execution, and keeping unrelated credentials out of both agent and grader subprocesses.

## Plan

- Decided 2026-12-30 (maintainer, `/quest-plan`): ✅ **Prune `.github/workflows/agent-eval.yml`, its `alert.yml` hook, and `eval/cold-start/anthropic_proxy.py`, keeping `eval-check` in the gate and manual local eval runs** — avoids maintaining unrun CI sandbox/proxy plumbing and missing-secret alert noise over synthetic starter crates until real production-crate eval tasks exist (rejected: harden `agent-eval.yml` as `workflow_dispatch`-only or scheduled with a provisioned `ANTHROPIC_API_KEY` environment).
- Delete `.github/workflows/agent-eval.yml` and `eval/cold-start/anthropic_proxy.py`.
- Remove `"Agent eval"` from `workflows` in `.github/workflows/alert.yml`.
- Strip `--credential-proxy`, `--credential-proxy-url`, `--credential-proxy-pid`, `start_proxy`, and `stop_external_proxy` from `eval/cold-start/run.py`, keeping `--runner`, `--mode`, `--local`, `--sandbox`, `--cargo-home`, and `--verify-reference` clean and working.
- Preserve credential hygiene without the proxy: keep `build_env()` stripping all `*_API_KEY` and `*_TOKEN` variables before Cargo/grading subprocesses, and update `agent_env()` so manual agent runs strip unrelated `*_API_KEY` / `*_TOKEN` variables (e.g., `GH_TOKEN`) instead of leaking them to the agent, passing through only an explicit allowlist or the provider key the runner needs.
- Update `eval/cold-start/README.md` to drop references to `agent-eval.yml` and `--credential-proxy`, state explicitly that live agent evals are manual on-demand until real production-crate tasks exist (matching `VISION.md`'s "on real Rust crates — not synthetic compiles alone"), and correct "`quest.toml` runs it nightly" to reflect that `eval-check` runs in the `gate` tier.
- Keep all 7 tasks under `eval/cold-start/tasks/` intact and verify with `nix develop --command quest gate just ci` (covering `lint`, `actionlint`, `manifest-check`, and `eval-check`).
