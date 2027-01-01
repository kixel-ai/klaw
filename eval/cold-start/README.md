# Cold-start agent eval

How well does a coding agent that has never seen klaw use it from [`llms.txt`](../../llms.txt) and
[`SKILL.md`](../../skills/klaw/SKILL.md) alone? Each task gives an agent a small crate with a planted bug and
asks for one file, `src/model.rs`, that checks it with klaw.

| Task | Exercises |
| :--- | :--- |
| `01-safety-walk` | A step rule, `quiet`, step witnesses, and `klaw::walk` on a job queue |
| `02-fairness-quotient` | Weak and strong fairness, lassos, and `.audit_limit(n).quotient(key)` on a sender that numbers its tries forever |
| `03-graph-properties` | `once`, `eventually_within`, and `recoverable` on a connection, with no `Fair` or ghost state |
| `04-history-replay` | `History::init` and consuming `History::step` over a channel, `HistoryCommit::done`, `.max_depth` against `.up_to`, and threads |
| `05-async-tasks` | Real futures in `Tasks`: a background driver, an external event, and a lost wakeup after a cancel |
| `06-quic-stream-reset` | Stream credit, delayed acknowledgements, and a reset barrier |
| `07-crash-recover-wal` | Durable WAL prefixes, transaction boundaries, and crash recovery |

## Check the eval itself

```sh
just eval-check
```

This grades each task's `reference/model.rs` with this checkout's klaw and runs no agent. It fails unless every
reference gets full marks, the grade for catching the bug fails on the fixed code, and the audit and witness grades fail
on the buggy code. The `eval-check` test runs in the CI gate tier.

## Evaluate an agent

```sh
python3 eval/cold-start/run.py --runner 'claude -p --permission-mode acceptEdits' \
  --mode one-shot --cargo-home /tmp/empty-cargo-home
```

`--runner` is any shell command that reads a prompt on stdin and edits files in its working directory. `--task` picks one
task, `--timeout` bounds each attempt, and `--out` moves the results. The exit code is 1 unless every task passes the
selected mode's required scores.

`--mode one-shot` is the strict benchmark. The agent may not run Cargo before writing its first model, and
`first_try_compile` is required. `--mode iterative` allows `cargo test` inside the isolated workspace and records the
number of visible turns, wall time, and every grading score. Iterative runs omit `first_try_compile` from the pass gate.
Use `--local` to replace each starter's crates.io dependency with this checkout's `klaw` and run offline. This is the
mode used when checking this checkout; omit it when checking a published release. `--min-pass-rate` can set a lower
live-run threshold, for example `--min-pass-rate 0.8`.

Before starting an agent, the runner compiles each selected reference with the published dependency, or with this
checkout when `--local` is set. `just eval-check` performs the same local reference and grader verification without
starting an agent.

Each attempt starts in a new directory outside this repository, holding only `llms.txt`, `skills/klaw/SKILL.md`,
`prompt.md` ([`preamble.md`](preamble.md) and the task's own), and `starter/`, which depends on the published klaw.
Grading starts once every attempt is over: it copies `src/model.rs` alone into a fresh starter, so other edits count for
nothing, and builds that with klaw from crates.io.

### Isolation

- The runner's environment names no path in this checkout, but nothing stops an agent from searching the disk or the web.
  The prompt only asks it not to.
- Live agent evaluations are manual and on demand until there are tasks from real production Rust crates, as described in
  [`VISION.md`](../../VISION.md). The runner passes through only supported provider keys and strips unrelated
  `*_API_KEY` and `*_TOKEN` variables from the agent environment.
- klaw's published source includes its examples and tests, so a used `~/.cargo/registry` can leak them. `--cargo-home DIR`
  gives each attempt its own `CARGO_HOME` inside `DIR`, which is refused if klaw's source is already in it, from a
  registry or a git dependency.
- The agent inherits no `CARGO_TARGET_DIR`. One that sets its own still counts as having run Cargo, since building the
  starter changes its `Cargo.lock`.
- For a strict run, `--sandbox CMD` wraps the runner in a command such as `bwrap` or `docker run` that hides the rest of the
  disk. It replaces `{workspace}` with the attempt's directory.
- An agent's own instruction files and memory apply unless the runner turns them off.
- Grading runs the agent's code outside the sandbox, with your permissions. Limits on time and, on Linux, memory stop a
  search that never ends, not a hostile one.

## Read the scorecard

Results go to `.tmp/klaw-eval/results/<time>/`: `summary.md`, `results.json`, and each task's submission and logs. The
JSON scorecard includes the mode, local-versus-published dependency, pass rate, turns, wall time, and the individual
scores. Each manual run writes these files to the results directory.

| Score | Yes means |
| :--- | :--- |
| `first_try_compile` | The submission compiles as written, against the buggy and the fixed code, and the agent left no sign of running Cargo, which the prompt forbids |
| `audit` | On the fixed code, the model passes an `.audit()` the grader runs itself |
| `witnesses` | On the fixed code, each required witness is reached by the trace it should be |
| `catches_bug` | On the buggy code, the check reports the planted bug by name, with a shortest trace or the right kind of lasso |
| `contract` | The task's other grader tests pass, such as adding no ghost state |
| `own_tests` | The submission's own tests pass on the fixed code, and at least one fails on the buggy code |
| `uses_api` | The submission calls each API the task exercises; `grade.log` lists the missing ones |

`passed` needs every required score for the selected mode and a runner that exited 0. One-shot requires `first_try_compile`; iterative deliberately reports that score as unavailable while it checks the remaining scores. Where the submission compiles but defines an item with another name or type, the grader cannot call it, so the four grader scores are no.

One run of one model is an anecdote. Repeat runs before comparing two versions of the docs. Manual runs report failure
when their configured pass-rate threshold is missed.

## Add a task

A directory in `tasks/` holds `prompt.md`, `starter/`, `reference/model.rs`, and two files the agent never sees:

- `task.toml`: the calls the submission must make, and the production fix as one replacement in one file.
- `grade.rs`: tests of the submission's public items. `buggy::catches`, `fixed::audit`, and `fixed::witnesses` are required.
  Everything in `buggy` must pass before the fix, and everything in `fixed` after it.
