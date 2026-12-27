# klaw-cli

A `klaw` command that reads the `klaw.trace.v1` files [klaw-trace](https://github.com/kixel-ai/klaw/tree/main/crates/klaw-trace) exports. It is not on crates.io, so install it from this repository, or run it in a checkout:

```sh
cargo install --git https://github.com/kixel-ai/klaw klaw-cli
cargo run -p klaw-cli -- trace summary failure.klaw-trace.json
```

Save a trace from a test with `klaw_trace::write_json("failure.klaw-trace.json", &result)`, then:

| Command | Does |
| :--- | :--- |
| `klaw trace diff <file.json> [--format ansi\|markdown\|compact] [--witness <name>]` | Prints what each step changed and emitted, and where a lasso repeats. The default is `ansi` in a terminal and `compact` elsewhere. |
| `klaw trace summary <file.json> [--json]` | Prints the verdict, broken rule, bounds, counts, and the shortest list of events that gets there. Replay them with `klaw::walk` for a `Machine`, or `History::replay` for a `History`. |
| `klaw trace view <file.json> [--out <report.html>] [--open]` | Writes one HTML page that works offline, and prints its path. |
| `klaw trace validate <file.json>` | Checks that the file is a whole trace whose parts agree, and says where it is not. |
| `klaw trace step <file.json> <index\|last> [--witness <name>] [--format ansi\|markdown\|compact] [--json]` | Prints one step's event, diff, outputs, tasks, flow, and complete state tree. `--json` overrides `--format` and prints the step object. |

Use `-` as the file to read JSON from standard input. For example, `cat trace.json | klaw trace diff -`. `view -` requires `--out <file>` or `--open`. After `--`, an argument that starts with `-` is a file: `klaw trace diff -- -trace.json`. Long options also accept `--flag=value`, including `--format=markdown` and `--out=report.html`. `klaw --version` and `klaw -V` print the version.

`view` writes to `--out`, replacing any file there. Without it, `view trace.json` writes `trace.html` beside the trace, and `view trace.json --open` a new temporary file. `--open` shows the page with `open`, `xdg-open`, or `start`. Without a desktop environment, `xdg-open` may run the browser itself, and `klaw` then waits until it closes.

`summary --json` prints one object of the trace's own `model`, `outcome`, `rule`, `violation_kind`, `bound`, `levels`, `missing`, `reached`, `matching`, `elapsed_ms`, `stats`, and `path`, each where it has one, with a one-line `verdict`, the `initial` state, the `events`, and the `witnesses` as `{ name, initial, events }`. The last `path.cycle` events repeat forever.

Every command exits with 0 on success whatever the trace's verdict, 1 for an I/O error, an invalid trace, or a missing witness or step, and 2 for incorrect arguments. Errors go to standard error.
