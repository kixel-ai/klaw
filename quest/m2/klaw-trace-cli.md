# [S] Ship klaw trace CLI for terminal diffs and offline HTML reports

## Goal

Provide a thin, zero-extra-dependency companion CLI crate (`crates/klaw-cli/`, binary `klaw`) built on `klaw-trace` so local developers and coding agents can diff, summarize, validate, and render standalone offline HTML viewers for `klaw.trace.v1` JSON files without opening a browser or waiting on playground work.

Non-goals: adding third-party CLI parser or HTTP framework dependencies to `Cargo.lock`; reimplementing JSON parsing, diffing, or HTML rendering outside `crates/klaw-trace/`; blocking the web playground (runs in parallel with [Build live WASM playground and trace explorer on klaw.kixel.me](/quest/m2/wasm-interactive-demos.md)).

## Plan

Settled design choices:

- **Thin `publish = false` CLI over `crates/klaw-trace/` with zero new third-party crates**: ✅ Keep `crates/klaw-cli/` as a `publish = false` workspace member (`[[bin]] name = "klaw"`, runnable via `cargo run -p klaw-cli -- ...` or `cargo install --git https://github.com/kixel-ai/klaw klaw-cli`) depending only on `klaw-trace` + `std`, so `Cargo.lock` remains `hashbrown`-only and `.github/workflows/release.yml` stays untouched until a dedicated crates.io publishing follow-up (rejected: pulling `clap`/`tiny_http` into the workspace lockfile, coupling the CLI into the `klaw-trace` library quest, or promising `cargo install klaw-cli` from crates.io without release workflow support).
- **Offline HTML by default, optional `--open` browser launch**: ✅ Make `klaw trace view <file.json> --out <report.html>` write a self-contained single-file HTML report via `klaw_trace::render_html` (works over SSH and in CI artifacts), with `--open` writing to a temp HTML file and launching the platform opener (`xdg-open` / `open` / `cmd /C start`) rather than embedding an HTTP server (rejected: requiring a local web server just to open a static trace viewer).

### Implementation

1. **Workspace binary crate (`crates/klaw-cli/`, `Cargo.toml`, `quest.toml`)**:
   - Add `"crates/klaw-cli"` to root workspace `members` in `Cargo.toml` (still excluded from root `klaw`'s `include`).
   - Implement manual `std::env::args` subcommand parsing with clear `--help` and non-zero exit codes on invalid flags or malformed traces:
     - `klaw trace diff <file.json> [--format ansi|markdown|compact]`: calls `klaw_trace::format_diff`, printing minimal step-by-step field diffs, emitted outputs, and lasso boundaries for terminals and coding agents.
     - `klaw trace summary <file.json> [--json]`: prints verdict, rule, violation kind, bounds/stats, and minimal reproducer event list for `klaw::walk`.
     - `klaw trace view <file.json> [--out <report.html>] [--open]`: generates a standalone offline HTML viewer via `klaw_trace::render_html` (defaulting to `<stem>.html` or temp file with `--open`).
     - `klaw trace validate <file.json>`: runs `klaw_trace::validate` and exits non-zero with exact diagnostic on schema/diff/lasso mismatch.
   - Update `quest.toml` `[tests.clippy]` and `[tests.test]` to check and test `crates/klaw-cli` alongside the workspace, and document `cargo install --git https://github.com/kixel-ai/klaw klaw-cli` and `cargo run -p klaw-cli -- ...` usage in `crates/klaw-cli/README.md`.

### Verification

- Integration tests in `crates/klaw-cli/` exercising `diff` (`ansi`/`markdown`/`compact`), `summary`, `view --out`, `validate` (valid and malformed traces), and `--help` against real traces exported by `klaw-trace`.
- Verify root `cargo package --locked --list` still ships `hashbrown`-only core `klaw` excluding `crates/`, and `crates/klaw-cli/` builds and passes tests cleanly with `publish = false`.
- Run `just ci`.

Public API: adds companion workspace binary crate `crates/klaw-cli` (`klaw` executable). Wire: consumes `klaw.trace.v1`.

## Required

- [Canonical klaw.trace.v1 JSON exporter and shared trace viewer](/quest/m2/canonical-trace-json-and-viewer.md) - supplies `klaw_trace::{validate, format_diff, render_html}` and packaged viewer assets

## Related

- [Build live WASM playground and trace explorer on klaw.kixel.me](/quest/m2/wasm-interactive-demos.md) - shares the exact same `klaw.trace.v1` format and viewer assets
