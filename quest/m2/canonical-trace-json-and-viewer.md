# [M] Canonical klaw.trace.v1 JSON exporter and shared trace viewer

## Goal

Ship a zero-extra-dependency workspace crate `crates/klaw-trace/` defining the canonical `klaw.trace.v1` JSON trace format, Rust `Debug`-tree parser, structural field diff engine, and shared zero-framework interactive HTML/JS trace viewer (`crates/klaw-trace/assets/viewer.{js,css}`), plus minimal read-only per-task inspection accessors on `klaw::Tasks`, so local tests, the companion CLI, coding agents, and `klaw.kixel.me` all share one schema and trace renderer without bloating core `klaw`.

Non-goals: adding JSON, `Debug`-parser, or `serde` code into core `klaw`; adding any JS build toolchain (`npm`/React/Vite); building the companion CLI subcommands (split into [Ship klaw trace CLI for terminal diffs and offline HTML reports](/quest/m2/klaw-trace-cli.md) so the web playground does not wait on CLI work); building the WASM playground crate or its 5 live models (owned by [Build live WASM playground and trace explorer on klaw.kixel.me](/quest/m2/wasm-interactive-demos.md)).

## Plan

Settled design choices:

- **Dedicated workspace library `crates/klaw-trace/` instead of `src/export.rs` in core `klaw`**: ✅ Keep core `klaw` small and `hashbrown`-only by putting the `klaw.trace.v1` JSON writer, `Debug`-tree parser, structural diff engine, and viewer assets in a workspace member `crates/klaw-trace/` depending only on `klaw = { path = "../.." }` + `std`, adding only lightweight read-only per-task inspection accessors on `klaw::Tasks` (`src/tasks.rs`) (rejected: putting JSON serialization and a `Debug` parser in core `klaw`, which bloats the published checker crate and couples `klaw.trace.v1` schema evolution to core releases).
- **Zero-boilerplate `Debug` parsing + optional structured flow metadata**: ✅ Derive structured `fields` and per-step `diff[]` automatically from `M: fmt::Debug` (always preserving raw `debug` text and falling back cleanly to leaf strings for custom `Debug` formats), while offering optional `Exporter::with_flow` actor/message metadata and a `klaw_trace::tasks::snapshot(&Tasks)` helper for `Tasks` timelines (rejected: requiring every production `Machine` to implement a custom serialization trait before traces can be visualized).
- **Keep `crates/klaw-trace/` `publish = false` initially, with self-contained viewer assets**: ✅ Keep `crates/klaw-trace/` `publish = false` (avoiding premature multi-crate release-workflow coupling while `klaw.trace.v1` stabilizes), while storing `viewer.js` and `viewer.css` inside `crates/klaw-trace/assets/` so `klaw_trace::render_html(&trace_json)` embeds them cleanly via `include_str!("../assets/viewer.js")` (ready for future crates.io publishing in a dedicated follow-up) and `site/build.py` copies those exact files into `.tmp/klaw-site/` (rejected: committing to multi-crate crates.io releases inside this quest, or keeping viewer files under `site/` with cross-directory `include_str!("../../site/viewer.js")`).

### Implementation

1. **Minimal `Tasks` read-only inspection accessors in core `klaw` (`src/tasks.rs`)**:
   - Expose read-only per-task metadata needed by `klaw-trace` without breaking encapsulation: `TaskSnapshot` / `is_background(id: TaskId) -> bool` and `is_orphaned(id: TaskId) -> bool` (alongside existing `len`, `state`, and `orphaned`) so callers can snapshot every task's `{ id, role, state, orphaned }` cleanly.
2. **Zero-extra-dependency `crates/klaw-trace/` workspace crate (`crates/klaw-trace/`, `Cargo.toml`, `quest.toml`)**:
   - Add `"crates/klaw-trace"` to workspace `members` in root `Cargo.toml` (keeping root `include` unchanged so `crates/` stays out of the published `klaw` library tarball and `Cargo.lock` stays `hashbrown`-only).
   - Define the `klaw.trace.v1` JSON schema covering every outcome (`passed`, `violation`, `exceeded`, `uncovered`), path kind (`trace`, `lasso` with explicit `stem` / `cycle` / `cycle_entry_step`, `witness`, `none`), `violation_kind`, `stats` + `levels[]`, optional `actors[]`, per-step `{ index, segment, event, state: { debug, fields }, diff: [{ path, op, before, after }], outputs, tasks, flow }`, optional `witnesses[]`, and optional small `graph` (`nodes`/`edges`, omitted above a small cap so large traces stay bounded).
   - Implement a hand-written streaming RFC 8259 JSON emitter, a deterministic recursive-descent parser for standard Rust `Debug` trees (structs, tuple structs, enums, lists, maps, options, strings, numbers, bools) with graceful raw-string fallback, structural field diffing (`added` / `removed` / `changed` by dotted/indexed path), and a strict schema validator (`klaw_trace::validate(&str)`).
   - Expose clean entry points: `klaw_trace::to_json(...)` for `Violation<Trace<M>>`, `Exceeded<Trace<M>>`, `Trace<M>`, `Report<'_, M>`, and history results; an `Exporter` builder adding optional `model_name`, `elapsed_ms`, `matching`, `actors`, `with_flow`, `with_tasks`, and `with_graph`; `klaw_trace::render_html(&str)` emitting a standalone offline HTML document; `klaw_trace::format_diff(&str, Format)` (`Ansi | Markdown | Compact`); and explicit native helpers `write_json(path, ...)` / `save_if_env(env_var, ...)`.
3. **Shared zero-framework trace explorer (`crates/klaw-trace/assets/viewer.js`, `crates/klaw-trace/assets/viewer.css`, `site/build.py`)**:
   - Author a self-contained vanilla JS/CSS explorer mounting onto any container given a `klaw.trace.v1` JSON object (or loading from `<script type="application/json" id="klaw-trace">` or a client-side file drop/picker):
     - **Step scrubber**: `|<`, `<`, `Play/Pause`, `>`, `>|`, keyboard shortcuts (`ArrowLeft`/`ArrowRight`/`Space`/`Home`/`End`), clickable step list with lasso cycle bracket highlighting (`stem` vs repeating `cycle`).
     - **State Diff pane**: structured field tree with inline `before → after` delta highlights, `cx.emit()` outputs, and red violation-rule callout at the failing step/edge.
     - **Synchronized Visual Pane** (auto-selected with view switcher):
       - **Sequence / Swimlane SVG**: vertical actor lanes when `actors` + `flow` are present (message arrows, dropped `×` markers, active step highlight).
       - **Async `Tasks` Timeline SVG**: horizontal task lanes (`Ready`/`Parked`/`Done`/`Cancelled`, orphaned markers) when `tasks` is present.
       - **BFS Graph / Lasso SVG**: level-ordered DAG + counterexample path / orange cycle loop when `graph` is present.
     - Respects `prefers-reduced-motion`, mobile viewports, and `site/style.css` dark theme tokens with standalone fallback variables for offline HTML reports.
   - Update `site/build.py` to copy `crates/klaw-trace/assets/viewer.{js,css}` into `.tmp/klaw-site/`, and update `quest.toml` `[tests.clippy]`, `[tests.test]`, and `[tests.site]` to cover `crates/klaw-trace/`.

### Verification

- Differential round-trip tests in `crates/klaw-trace/` across safety (`Invariant`, `StepRule`, `Transition`, `Quiet`), `Checker::properties` (`Recoverability`, `Deadline`, `Past`), `Checker::live` (cyclic and stuttering lassos), `Exceeded` (`States`, `Depth`, `Stopped`), `Report::witness`, and `klaw::history` + `klaw::Tasks`:
  - Assert `klaw_trace::validate` accepts every exported JSON and rejects mutated/corrupted fixtures.
  - Assert every exported step's `state.debug` and `outputs` match `Trace::replay()` / `klaw::walk()` verbatim.
  - Assert forward-applying `steps[i].diff` onto `steps[i-1].state.fields` reconstructs `steps[i].state.fields` identically.
- Property/fuzz-style unit tests on the `Debug`-tree parser covering nested structs, enums, maps, escaped strings, empty collections, and arbitrary custom `Debug` fallback strings.
- Verify root `cargo package --locked --list` still ships `hashbrown`-only core `klaw` excluding `crates/` and `site/`, and `crates/klaw-trace/` builds cleanly with `publish = false` and zero external crates beyond `klaw`.
- Verify `klaw_trace::render_html` output renders cleanly in a headless browser with zero console errors, and run `just ci`.

Public API: additive (adds read-only `Tasks` task-role/orphan accessors in `klaw`, plus new workspace library crate `crates/klaw-trace`). Wire: introduces versioned `klaw.trace.v1` JSON schema.

## Required

- [Engine progress telemetry, cooperative budgets, and violation metadata](/quest/m2/progress-budgets-and-violation-metadata.md) - `klaw.trace.v1` exports `ViolationKind`, violation `Stats`, and `Bound::Stopped`

## Related

- [Ship klaw trace CLI for terminal diffs and offline HTML reports](/quest/m2/klaw-trace-cli.md) - wraps `klaw-trace` into the `klaw trace` command-line tool
- [Build live WASM playground and trace explorer on klaw.kixel.me](/quest/m2/wasm-interactive-demos.md) - emits `klaw.trace.v1` via `klaw-trace` and mounts `crates/klaw-trace/assets/viewer.js`
