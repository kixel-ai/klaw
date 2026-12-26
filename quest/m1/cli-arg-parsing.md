# [S] Support end-of-options and single-pass flag parsing in klaw-cli

## Goal

Allow `klaw trace` subcommands to accept dash-prefixed filenames via standard POSIX `--` and stop treating `--help`/`-h` passed as a flag value (such as `--out -h`) or after `--` as a help request.

## Plan

### Root causes & minimal triggers

1. **Premature `--help`/`-h` scan (`crates/klaw-cli/src/args.rs:102-104`)**
   - `args::parse` runs `if args.iter().any(|arg| arg == "--help" || arg == "-h") { return Ok(Request::Help(help)); }` before parsing flag values or positional arguments.
   - **Trigger**: `klaw trace view trace.json --out -h` prints help and exits 0 instead of writing the HTML report to `-h`; `klaw trace diff -- -h` prints help instead of reading `-h`.

2. **End-of-options `--` rejected (`crates/klaw-cli/src/args.rs:134-140`)**
   - Any argument starting with `-` that does not match a known flag falls through to `_ if arg.as_encoded_bytes().starts_with(b"-") => return Err(...)`.
   - **Trigger**: `klaw trace diff -- -trace.json` and `klaw trace validate -- --bad.json` fail with `unknown flag '--' for 'trace diff'` / `unknown flag '--' for 'trace validate'`.

### Concrete fix

1. In `crates/klaw-cli/src/args.rs:101-149`:
   - Remove the upfront `args.iter().any(...)` scan at line 102.
   - Track a `positional_only = false` flag in the main argument loop:
     - When `!positional_only` and `arg == "--"`, set `positional_only = true` and `continue`.
     - When `!positional_only` and `arg == "--help" || arg == "-h"`, return `Ok(Request::Help(help))` (note: `--help`/`-h` passed as the value immediately consumed by `--out` or `--format` is not seen by the outer loop!).
     - When `positional_only`, treat every remaining argument (even starting with `-`) as a positional file argument, still rejecting a second positional argument as `unexpected argument`.
2. Add unit/integration tests in `crates/klaw-cli/tests/cli.rs` covering:
   - `klaw trace validate -- -trace.json` and `klaw trace diff -- --help` reading the literal dash-prefixed files.
   - `klaw trace view trace.json --out -h` writing to `-h` rather than printing help.
   - `klaw trace diff trace.json --help` still printing command help when `--help` appears as a flag outside a flag value or `--`.
