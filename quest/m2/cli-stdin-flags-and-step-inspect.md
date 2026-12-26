# [S] Add stdin piping, --flag=value, --version, --witness, and trace step to klaw-cli

## Goal

Close everyday CLI and agent-first workflow gaps in `klaw-cli`:
1. Accept `-` as standard input on `diff`, `summary`, `validate`, and `view --out <file>` / `view --open`.
2. Support `--flag=value` syntax (`--format=...`, `--out=...`, `--witness=...`), `--version` / `-V`, and `klaw help trace <cmd>` / `klaw trace help <cmd>` (failing with exit 2 on unknown help targets instead of silently exiting 0).
3. Add `--witness <name>` to `klaw trace diff` and add `klaw trace step <file.json> <index|last> [--witness <name>] [--json]` so terminal users and coding agents can inspect a single step's full state tree, diff, outputs, tasks, and flow without opening a browser or writing `jq` queries.

Non-goals: adding external CLI parser crates (`klaw-cli` stays zero-external-dependency beyond `klaw-trace`).

## Plan

### Verified CLI gaps

1. **No stdin (`-`) support (`crates/klaw-cli/src/main.rs:36`, `crates/klaw-cli/src/args.rs:104-149`)**
   - Piping JSON (`cat trace.json | klaw trace diff -` or `klaw trace validate - < trace.json`) fails with `unknown flag '-'` (and after `--`, tries to open literal file `"-"`, which still fails).
   - **Fix**: Represent input as `enum Input { File(PathBuf), Stdin }`. In the existing `positional_only` loop (`args.rs:104-112`), treat bare `"-"` before `--` (`!positional_only && arg == "-"`) as `Input::Stdin`; after `--`, `"-"` still names a literal file. In `main.rs`, read `io::stdin().read_to_string(...)` with label `"<stdin>"` in errors/output. For `view -`: allow `--out <file>` or `--open` (using `"trace"` as temporary filename stem), and fail with exit 2 if neither is given (`cannot infer an output file for standard input: pass --out or --open`).

2. **`--flag=value`, `--version` / `-V`, empty `--out`, and `help <subcommand>` (`crates/klaw-cli/src/args.rs:84-157`)**
   - `klaw trace diff --format=markdown trace.json` and `klaw trace view --out=out.html trace.json` fail with `unknown flag`.
   - `klaw --version` / `-V` fails with `unknown command '--version'`.
   - `klaw trace view trace.json --out ""` passes arg parsing and fails later with `error: : No such file or directory`.
   - `klaw trace help diff` ignores `diff` and prints top-level help, and `klaw help bogus` exits 0!
   - **Fix**:
     - Handle `--version` / `-V` at top level (`klaw <CARGO_PKG_VERSION>`).
     - Split `--flag=value` cleanly on the first `=` (for `OsString`, match raw bytes prefix `--format=`, `--out=`, `--witness=` so non-UTF-8 `--out` paths stay intact on Unix!) and reject empty `--out` values with exit 2 (`--out needs a non-empty path`).
     - Dispatch `klaw help [trace [diff|summary|view|validate|step]]` and `klaw trace help [diff|summary|view|validate|step]` to the matching help text, returning exit 2 on unknown subcommands.

3. **Agent-first step & witness inspection (`crates/klaw-cli/src/args.rs`, `crates/klaw-cli/src/main.rs`, `crates/klaw-trace/src/lib.rs`, `crates/klaw-trace/src/text.rs`)**
   - Today a terminal user or agent debugging a 30-step counterexample can see field diffs (`diff`) or raw events (`summary`), but cannot view the **full state at step `k`** without opening a browser or parsing `klaw.trace.v1` with `jq`. Likewise, `diff` on a passing trace with multiple witnesses dumps all of them together.
   - Because `klaw-cli` has no JSON parser of its own and delegates all document reading/formatting to `klaw-trace`, expose the parsing/selection helpers in `klaw-trace` (reusing `validate::read`, `debug::render`, and `Printer`) and call them from `klaw-cli`:
     - Add `--witness <name>` to `klaw trace diff` (filtering output to that named witness via `klaw-trace`, or failing with exit 1 listing the available witness names — or saying the trace has no witnesses).
     - Add `klaw trace step <file.json> <index|last> [--witness <name>] [--format ansi|markdown|compact] [--json]`:
       - Selects the main path (or `--witness <name>` when given), resolves `<index>` or `"last"` against `steps.len()` (failing with exit 1 naming the valid range `0..=last` if out of bounds or empty).
       - In text mode (`ansi`/`markdown`/`compact`, default `ansi` on TTY else `compact`): prints the step header (`index`, `segment`, `event`), any diff changes, outputs, tasks, flow, and the full indented `state.fields` tree (or `"no state recorded"` for unobserved history traces).
       - In `--json` mode: prints the step's JSON object directly.
     - Update `crates/klaw-cli/README.md` and `--help` text to document `-`, `--flag=value`, `--version`, `--witness`, and `trace step`.

### Verification

- Add integration tests in `crates/klaw-cli/tests/cli.rs` covering:
  - Stdin (`-`) on `diff`, `summary`, `validate`, `step`, `view --out`, `view --open`, error on `view -` without `--out`/`--open`, and `-- -` still reading a literal file named `-`.
  - `--format=markdown`, `--out=report.html`, `--out=` rejection, `--version` / `-V`, `klaw trace help diff`, and `klaw help bogus` exiting 2.
  - `klaw trace diff --witness <name>` (present and missing witness name) and `klaw trace step <file> 0`, `<file> last`, `<file> 2 --json`, `<file> 1 --witness <name>`, and out-of-range step index exiting 1 with a clear range error.

## Waiting

- Maintainer: Should single-step inspection be a new subcommand `klaw trace step <file.json> <index|last>` or a flag `--step <index|last>` on `klaw trace diff`?
  - Dedicated `klaw trace step <file.json> <index|last> [--witness <name>] [--json]` subcommand (Recommended) - cleanly separates whole-trace diffs from single-step full-state inspection and supports `--json` naturally without overloading `diff --format`.
  - Add `--step <index|last>` to `klaw trace diff` - avoids a fifth subcommand, at the cost of mixing diff-only and full-state output modes under `diff` and lacking `--json`.

## Related

- [Surface tasks/flow in format_diff and levels/reached/sequence layout in viewer.js](/quest/m2/trace-diff-lanes-and-viewer-diagnostics.md) - renders `tasks` and `flow` in `klaw_trace::format_diff`
