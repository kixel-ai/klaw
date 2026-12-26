# [M] Surface tasks/flow in format_diff and levels/reached/sequence layout in viewer.js

## Goal

Make both terminal/Markdown trace diffs (`klaw_trace::format_diff`) and the offline HTML viewer (`viewer.js`) surface all diagnostic metadata present in `klaw.trace.v1` documents without visual clipping:
1. Render `step.tasks` transitions/orphans and `step.flow` messages in `format_diff` (`Ansi`, `Markdown`, `Compact`).
2. Render `trace.levels` (depth growth) for `exceeded` traces and `trace.missing` / `trace.reached` for `uncovered` traces in `viewer.js`.
3. Fix `viewer.js` SVG layout bugs in `sequence()` (rightmost self-loop label clipping and narrow dropped-arrow overlap), `timeline()` (fixed left gutter overflowing on wide task labels), and 0-step `play` button state.

Non-goals: changing the `klaw.trace.v1` JSON schema, or duplicating the graph/validator/tuple/set-diff fixes tracked in `/quest/m0/trace-graph-and-viewer-integrity.md`.

## Plan

### Verified gaps & triggers

1. **`format_diff` ignores `step.tasks` and `step.flow` (`crates/klaw-trace/src/text.rs:101-165`)**
   - A trace exported with `.with_tasks(...)` (async `Tasks` debugging a `LostWakeup` or `Orphaned` future) or `.with_flow(...)` (protocol messages and drops) shows zero task states and zero message arrows in `format_diff` / `klaw trace diff` — leaving terminal users and coding agents blind to the exact information the user attached.
   - **Fix**:
     - Track previous step's task map `(id -> (role, state, orphaned))` across `Printer::steps`:
       - On step 0 (when `step.tasks` is present), show initial task summary (e.g., `tasks: task 0 ready, task 1 ready (bg)`).
       - On step `i > 0`, print each task that appeared, changed `state`, or changed `orphaned` (e.g., `task 1: ready → parked (orphaned)` using `Tone::Bad` for orphaned, `Tone::Good` for `done`, `Tone::Dim` for unchanged/bg). Keep steps whose `state` is unchanged still showing task/flow updates instead of only `unchanged`.
     - On any step with non-empty `step.flow`, emit each message (`sender → receiver: label`, or `sender ✕ receiver: label (dropped)` in `Tone::Bad` when `dropped` is `true`, and `actor ↻ label` for self-loops).
     - All text passes through `safe()` / `escape()` so untrusted actor names or labels never inject ANSI escapes or break Markdown.
     - Existing traces without `tasks` or `flow` produce byte-identical output.

2. **`viewer.js` hides `trace.levels` on `exceeded` and `trace.reached` on `uncovered` (`crates/klaw-trace/assets/viewer.js:405-417, 505-527`)**
   - When `outcome === "exceeded"`, `trace.levels` is completely ignored in `viewer.js` even though it diagnoses where the state graph exploded.
   - When `outcome === "uncovered"`, `viewer.js` shows only `"There is no path to step through."` and never lists `trace.reached` goals and their depths.
   - **Fix**:
     - For `exceeded` traces with non-empty `trace.levels`: render a compact depth-growth bar/table (`depth 0: 1`, `depth 1: 4`, ...) beside or above the trace controls (styled cleanly in `viewer.css` using existing `--kt-*` tokens).
     - For `uncovered` traces: render a clean two-section goal panel listing every `missing` goal (bad/warn badge) and every `reached` goal with its `depth` (good badge), alongside `trace.graph` if present.

3. **SVG clipping and 0-step Play bug in `viewer.js` (`crates/klaw-trace/assets/viewer.js:186-240, 249, 711-715`)**
   - **`sequence()` rightmost self-loop clipping (`viewer.js:189, 211-230`)**: With 4 actors (`lane = 120`), the rightmost actor's lifeline sits 60px from the SVG's right edge. A self-loop draws `from + 26` and places text at `from + 32` (only 28px remaining) while `clip(..., Math.max(12, ...))` keeps at least 12 characters (~86px), clipping labels like `"cancelled"` / `"crash"` off the SVG edge — and crossing adjacent lifelines for inner actors. Similarly, a dropped arrow spanning 1 lane has only `lane / 2 = 60px` of span, so a 12-char label overflows its arrow.
     - **Fix**: Place self-loop labels neatly above/beside the loop with sufficient lane padding (or flip self-loops on the rightmost actor leftward, and reserve right margin / widen `lane` when self-loop or dropped labels require it, clipping to actual available width instead of a hardcoded 12-char minimum that exceeds the geometry).
   - **`timeline()` fixed gutter (`viewer.js:249`)**: Hardcoded `left = 92` overflows onto column 0 once task IDs reach 3 digits with ` (bg)`. Compute `left` dynamically from the longest formatted task label (minimum `92`).
   - **0-step `play` button (`viewer.js:711-715`)**: Disable `buttons.play` when `last === 0 && !cycle` (0-step violation or 0-step stutter lasso) so clicking Play does not spin a no-op 900ms timer.

### Verification

- Add unit tests in `crates/klaw-trace/src/test.rs` verifying `format_diff` across `Format::Ansi`, `Format::Markdown`, and `Format::Compact` on traces with `with_tasks` (including `orphaned` and background tasks) and `with_flow` (delivered, dropped, self-loop, and hostile ANSI/Markdown characters), while confirming existing `formats` tests remain unchanged.
- Verify `viewer.js` manually in a browser via `klaw trace view --open` on:
  - `exceeded` trace with multi-depth `levels`
  - `uncovered` trace with both `missing` and `reached` goals
  - 4-actor `sequence` trace with self-loops on the rightmost actor and 1-lane dropped messages
  - `timeline` trace with `task 100 (bg)`
  - 0-step violation and 0-step stutter lasso (verifying Play is disabled).

## Waiting

- Maintainer: In `format_diff`, should `step.tasks` print only tasks that appeared or changed since the previous step (plus all initial tasks on step 0), or every task on every step?
  - Initial tasks on step 0, then only changed/new/orphaned tasks on later steps (Recommended) - matches `format_diff`'s diff-first design and keeps pools with 5+ tasks scannable in terminals and PR comments.
  - Print every task's state on every step - gives a self-contained snapshot per line, at the cost of noisy repetition on every step.

## Related

- [Fix klaw-trace graph exploration, schema validation, and viewer rendering bugs](/quest/m0/trace-graph-and-viewer-integrity.md) - fixes empty `flow: []`, empty/sparse `graph.nodes`, parallel edge overlap, witness attribution, and 1-tuple/set-diff rendering in `viewer.js` and `text.rs`
