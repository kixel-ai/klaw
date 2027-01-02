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
| `08-refinement-ring` | `klaw::refinement` of a two-step ring buffer against the queue it promises, with a projection and steps its readers cannot see |
| `09-keyed-link` | `Histories::key` with `.audit()` and `.audit_merges()` on a link whose bug is 18 events deep, and ghost counts that must stay out of the key |
| `10-mapped-escrow` | `Refinement::map_event` on a bounded escrow where existential matching excuses a buggy `settle` as a credit, plus rejecting duplicate `.map_event` overrides |
| `11-hash-cache` | Sound `Hash` and `.audit()` under always-128-bit matching on a write-back cache whose handwritten `Hash` skips a field `Eq` compares |

## Check the eval itself

```sh
just eval-check
```

This grades each task's `reference/model.rs` with this checkout's klaw and runs no agent. It fails unless every
reference gets full marks, each solution in a task's `wrong/` fails the scores it should, the grade for catching the bug
fails on the fixed code, and the audit and witness grades fail on the buggy code. Nightly runs `eval-check`, and the release workflow
requires it before publishing. `just verify` selects it for changes under `eval/cold-start/` or to the root `Cargo.toml`.

Reference verification reuses a single Cargo target directory across tasks and runs the compiled test binaries directly.
Two verifications in one checkout take turns. Live agent attempts and their grades keep separate per-task builds.

## Evaluate an agent

```sh
python3 eval/cold-start/run.py --runner 'claude -p --permission-mode acceptEdits' \
  --mode one-shot --cargo-home /tmp/empty-cargo-home
```

`--runner` is any shell command that reads a prompt on stdin and edits files in its working directory. `--task` picks one
task, `--timeout` bounds each attempt, and `--out` moves the results. The exit code is 1 unless every task passes the
selected mode's required scores.

`--mode one-shot` is the strict benchmark. The agent may not run Cargo before writing its first model, and
`first_try_compile` is required. `--mode iterative` allows `cargo test` inside the isolated workspace and records wall
time, every grading score, and the turns a runner reports as `"num_turns": N`, as `claude -p --output-format json`
does. Iterative runs omit `first_try_compile` from the pass gate. Use `--local` to replace each starter's crates.io
dependency with this checkout's `klaw` and, once its dependencies are fetched, run offline. This is the mode used when
checking this checkout; omit it when checking a published release. `--min-pass-rate` can set a lower live-run
threshold, for example `--min-pass-rate 0.8`.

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
  [`VISION.md`](../../VISION.md). Both Cargo/grader subprocesses (`build_env`) and agent subprocesses (`agent_env`) use a
  fail-closed environment allowlist: they pass only core POSIX/locale/temp/XDG variables, TLS CA bundle paths, and
  Rust/Cargo/C-linker/Nix toolchain variables (plus `CARGO_HOME` in `build_env`, and only the supported
  `AGENT_CREDENTIALS` in `agent_env`). Unlisted host variables and secrets (`*_SECRET`, `*_PASSWORD`, `AWS_*`,
  `CLOUDFLARE_*`, `DISCORD_*`, `GH_*`, `GITHUB_*`, etc.) are dropped by default.
- klaw's published source includes its examples and tests, so a used `~/.cargo/registry` can leak them. Each attempt always
  gets its own isolated `CARGO_HOME`:
  - With `--cargo-home DIR`, each attempt uses a subdirectory of `DIR`, and `DIR` is refused if klaw's source, crate
    archive, or git clone is already present. With `--local`, the runner fetches this checkout's dependencies (which leave
    klaw out) into `DIR` and hard-links each attempt's home to them (falling back to file copies across filesystems).
  - Without `--cargo-home`, the runner creates a fresh `cargo-home` subdirectory inside its temporary directory. Published
    runs leave it empty so every attempt starts clean. `--local` runs seed only `registry/cache` and `registry/index` from
    the host Cargo home while skipping every `klaw-*` entry and falling back from hard links to copies across filesystems,
    then verify no `klaw` sources remain.
- The agent inherits no `CARGO_TARGET_DIR` (nor `CARGO_BUILD_TARGET_DIR` or `CARGO_BUILD_BUILD_DIR`). One that sets its
  own still counts as having run Cargo, since building the starter changes its `Cargo.lock`.
- For a strict run, `--sandbox CMD` wraps the runner in a command such as `bwrap` or `docker run` that hides the rest of the
  disk. It replaces these in `CMD`:

  | Placeholder | Becomes |
  | :--- | :--- |
  | `{workspace}` | The attempt's directory, where the runner starts |
  | `{cargo_home}` | The attempt's isolated `CARGO_HOME` directory (inside `--cargo-home`, or the run's temporary directory when omitted) |
  | `{root}` | This checkout, or with `--local` a copy of klaw's source and docs without its examples, tests, or evals. Mount it at `/opt/klaw`, where a sandboxed `--local` starter looks for klaw |
  | `{resolver}` | A copy of `/etc/resolv.conf`, which is often a link to somewhere the sandbox hides |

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
  A `[wrong]` table lists the required scores that each file in `wrong/` fails.
- `grade.rs`: tests of the submission's public items. `buggy::catches`, `fixed::audit`, and `fixed::witnesses` are required.
  Everything in `buggy` must pass before the fix, and everything in `fixed` after it.

`wrong/` is optional, and holds submissions with a plausible mistake, which `just eval-check` requires the grader to reject.
