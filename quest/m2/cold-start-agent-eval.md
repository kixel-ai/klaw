# [M] Build 5-task cold-start coding-agent eval harness

## Goal

Empirically measure and prevent regressions in one-shot coding-agent usability of `klaw`'s `llms.txt` and `skills/klaw/SKILL.md` through a reproducible 5-task cold-start eval suite (`eval/cold-start/`) that grades first-try compilation, `.audit()` contract cleanliness, non-vacuity witnesses, and shortest-trace detection of planted bugs without leaking `klaw`'s repository source to the agent.

Non-goals: running paid LLM API calls in `tier = "gate"` CI; testing social-media prompts or non-Rust languages; mutating `klaw`'s public API inside this quest (any recurring agent failure discovered by running the eval is filed as a targeted follow-up issue).

## Plan

Settled design choices:

- **Offline reference-verification mode**: ✅ Ship every task with a reference solution and an offline `--verify-reference` mode in `eval/cold-start/run.py` wired into `quest.toml` under `tier = "nightly"` (`[tests.eval-check]`), alongside a pluggable `--runner <cmd>` mode for live coding-agent runs (rejected: a manual-only script with no automated schedule, which silently bit-rots when `klaw` evolves).
- **Cold-start dependency isolation**: ✅ Use a local path dependency only for `--verify-reference` (where the trusted reference solution tests the local checkout), while `--runner <cmd>` runs in a clean temp crate outside this repository depending on published `klaw = "0.7"` from crates.io (never pointing `Cargo.toml` at this checkout or exposing `examples/`/`tests/`), with an optional `--sandbox` / container wrapper hook when strict blocking of `~/.cargo/registry` source inspection is required (rejected: passing `klaw = { path = "/.../klaw" }` to the agent under test, which lets it grep the repo checkout and defeats cold-start doc measurement).

### Implementation

1. **Five task fixtures (`eval/cold-start/tasks/<name>/`)**:
   - Each task directory holds `prompt.md`, `starter/` (a minimal Cargo crate with a production module containing a subtle planted bug toggleable via a `const FIXED: bool` or patch, plus empty test stub), `reference/` (reference passing test file), and `grade.rs` / grading manifest:
     1. `01-safety-walk`: bounded lease/job state machine with a subtle ordering bug; requires catching the shortest counterexample, proving the fixed version passes `.audit().cover_step(...)` with a non-empty witness (no ghost state), and replaying the counterexample via `klaw::walk`. Exercises `#[derive(Debug)]`, refusing before `cx.mutate()`, `quiet()` override, `Report::witness()`, and `klaw::walk`.
     2. `02-fairness-quotient`: retrying sender with an unbounded monotonic sequence/clock over a lossy link; requires failing with a lasso (`is_lasso()` + `cycle()`) under `Weak` fairness, passing under `Strong` (or overlapping) fairness, and staying finite via `.quotient()` + `.audit_limit()`. Exercises `Fair`, `Sync` `Property` closures, and `.quotient()` vs `.canonical()`, which `.live()` rejects on any number of threads.
     3. `03-graph-properties`: connection lifecycle (`Open -> Draining -> Closed` / `Abort` with retry budget) checked *without* `Fair` and *without* ghost booleans, proving `Property::once`, `Property::eventually_within`, and `Property::recoverable` via `.properties()`. Exercises `Property` scope inference and `.properties()` vs `.live()`.
     4. `04-history-replay`: non-`Clone` stateful Rust ledger/channel checked via `History`, catching a mid-history transient violation via `ReplayCx::require`, distinguishing `.max_depth(d)` vs `.up_to(d)`, proving `quiet()` ran via `.cover_quiet()`, and running a parallel `.threads(NonZeroUsize::new(4).unwrap())` check. Exercises 1-arg `klaw::history(model)`, `History::Event: Eq`, `DepthPolicy`, `NonZeroUsize`, and not combining `.cover()` with `Histories::threads()`.
     5. `05-async-tasks`: custom `Future` with 2 foreground tasks, 1 `spawn_background` driver, and an external wake event wrapped around `TaskStep`; catches a cancel-triggered lost wakeup via `tasks.orphaned()` / `tasks.check_stuck()`, proves the fixed version settles via `tasks.check_settled()`. Exercises heterogeneous wrapper events + `tasks.apply()`, `spawn_background`, `orphaned()`, and uniform `Tasks` output type.
2. **Grader & runner (`eval/cold-start/run.py`, `eval/cold-start/README.md`)**:
   - `--verify-reference`: builds each task into `.tmp/klaw-eval/` with a path dependency pointing at this checkout's `klaw` (kept out of `Cargo.toml`'s `include` and root workspace), running every task's reference solution against both the buggy starter (asserting the test catches the exact planted bug) and the fixed target (asserting `.audit()` passes with zero panics and all required witnesses pass).
   - `--runner <cmd>`: copies `llms.txt`, `skills/klaw/SKILL.md`, `prompt.md`, and `starter/` into a clean temp dir outside the `klaw` repository with `starter/Cargo.toml` depending on published `klaw = "0.7"` (never a path to the checkout; supports an optional `--cargo-home` / read-only sandbox wrapper for strict registry-source isolation), invokes `<cmd>`, and grades whether the agent's first submission compiles (`first_try_compile`), passes `.audit()` cleanly, verifies non-vacuity witnesses, and catches the planted bug, writing a structured JSON + markdown summary table.
   - Document reproduction steps, isolation scope, and scorecard interpretation in `eval/cold-start/README.md`.
3. **Automate reference checks (`justfile`, `quest.toml`)**:
   - Add `just eval-check` running `python3 eval/cold-start/run.py --verify-reference`.
   - Add `[tests.eval-check]` in `quest.toml` with `tier = "nightly"`, `paths = ["src/", "Cargo.toml", "Cargo.lock", "eval/cold-start/"]`, and `caches = ["mbx"]` so API or contract changes cannot silently break the reference eval suite (while keeping `tier = "gate"` fast and ensuring `[tests.lint]` still checks `eval/cold-start/`).

### Verification

- Run `just eval-check` (`python3 eval/cold-start/run.py --verify-reference`) and confirm all 5 reference solutions pass on fixed targets and catch all 5 planted bugs with zero false passes.
- Verify `cargo package --locked --list` excludes `eval/`.
- Run `just ci` (`lint`, `clippy`, `test`, `site`, `quest-check`).

Public API: none. Wire: none.

## Required

- [Ship CI-verified llms.txt, raw SKILL.md, and close cold-start agent pitfalls](/quest/m1/llms-txt-and-agent-docs.md) - eval supplies `llms.txt` and `skills/klaw/SKILL.md` as the agent's sole documentation
