# [M] Fix klaw-trace graph exploration, schema validation, and viewer rendering bugs

## Goal

Fix state-graph depth poisoning and duplicate edges in `Exporter::with_graph`, prevent `viewer.js` crashes and `NaN`/negative SVGs on edge-case `klaw.trace.v1` documents, fix Markdown/viewer rendering bugs for sets, tuples, and parallel edges, and resolve witness node mis-attribution in the Graph view.

## Plan

### Verified bugs & minimal triggers

1. **Broken-step depth poisoning & duplicate edges in `Exporter::with_graph` (`crates/klaw-trace/src/graph.rs:52-71`)**
   - **Depth poisoning**: When a step `from -> next` breaks `Step::rule` or `Machine::transition` (`holds = false`), `found.node(&next, depth)` permanently stamps `next` with `depth` without queueing it. If a longer valid path later reaches `next` (`holds = true`), `found.node` returns the existing index keeping the poisoned smaller depth, queues `next`, and stamps all of `next`'s valid children from the poisoned depth.
     - **Trigger**: 4-state machine `S0 --BadJump (breaks transition)--> S2`, `S0 --A--> S1 --B--> S2 --C--> S3` (`S2.invariant()` is `Ok`). `S2` is stamped `depth = 1` instead of `2`, `S3` is stamped `depth = 2` instead of `3`, and valid edge `S1 -> S2` renders horizontally (or upward when the valid path is longer) in `viewer.js`.
   - **Duplicate edges**: `graph.rs:61` pushes `Edge { from, to, event: text }` unconditionally in the BFS loop (unlike the `path` loop on line 84 which deduplicates). Any machine whose `events()` yields duplicate events (or distinct events with identical `Debug` text) emits duplicate identical edges into `graph.edges`.
   - **Fix**: Record broken-step `(from, event, next)` transitions during the valid BFS without inserting `next` into `Found` yet; after the valid BFS finishes, resolve each recorded broken step against `Found` (adding any broken-only target at `from.depth + 1` only if no valid path reached it), and deduplicate all edges via a `HashSet<(usize, usize, String)>`.

2. **Viewer crashes and `NaN`/negative SVG dimensions (`crates/klaw-trace/src/validate.rs:191-208, 245-257, 340-351, 375-386` & `crates/klaw-trace/assets/viewer.js:189-193, 327-340, 685`)**
   - **Empty `flow: []` crash / `NaN`**: `validate.rs:340-351` accepts a step with `"flow": []` when `"actors"` is absent or `"actors": []`. `viewer.js:685` checks `steps.some((step) => step.flow)` (`[]` is truthy in JS, unlike line 684 which checks `step.tasks?.length`) and calls `sequence()`, throwing `TypeError: Cannot read properties of undefined (reading 'length')` (`viewer.js:191`) when `actors` is absent, or computing `432 / 0 = Infinity` and `width = NaN` when `actors` is `[]`.
   - **Empty `graph.nodes: []` negative SVG**: `validate.rs:377` accepts `"graph": {"nodes": [], "edges": [], "path": []}` when `steps` is empty (`passed`/`uncovered`). `viewer.js:327, 340` computes `wide = Math.max(...[]) = -Infinity` and `height = 52 + (0 - 1) * 74 = -22`, producing invalid `viewBox="0 0 300 -22"`.
   - **Sparse `graph.nodes` depths produce `NaN` layout**: `validate.rs:381-385` only checks `depth < nodes`, accepting skipped depths (e.g., `nodes: [{debug: "a", depth: 0}, {debug: "b", depth: 0}, {debug: "c", depth: 2}]`). In JS, `levels` becomes a sparse array with a hole at index `1`; `levels.map((level) => level?.length ?? 0)` (`viewer.js:327`) skips sparse holes while `Math.max(...mapped)` spreads the hole as `undefined`, yielding `Math.max(2, undefined, 1) === NaN`. `gap`, `width`, and every `x[i]` become `NaN`, vanishing the entire graph.
   - **Duplicate goal names**: `validate.rs:191-200, 245-257` accepts duplicate names in `witnesses`, `missing`, and `reached`, and goals listed in both `missing` and `reached`.
   - **Fix**:
     - Always harden `viewer.js`: change line 685 to `steps.some((step) => step.flow?.length)` and guard `actors?.length` inside `sequence()`; guard `!nodes.length` in `graph()` and replace `levels.map(...)` with `Array.from(levels, (level) => level?.length ?? 0)` (with `Math.max(1, ...)` and `Math.max(0, levels.length - 1)`).
     - Tighten `validate.rs` and update `crates/klaw-trace/README.md` according to the second `## Waiting` decision below.

3. **Parallel edge overlap & witness node mis-attribution in `viewer.js` (`crates/klaw-trace/assets/viewer.js:316-318, 343-365`)**
   - **Parallel edges**: `route(from, to)` (`viewer.js:343-364`) computes identical SVG paths and label coordinates `(lx, ly)` for multiple edges sharing the same `(from, to)` pair (including multiple self-loops), rendering arrows and event labels directly on top of each other.
     - **Fix**: Group edges by `(from, to)` and fan out `bow` (and self-loop arc size/offset) by edge index within the parallel bundle so each parallel edge and label is legible.
   - **Witness graph node mis-attribution**: `viewer.js:317-318` looks up witness nodes solely via `new Map(nodes.map((node, i) => [node.debug, i]))`. When unequal states share `Debug` text (e.g., `finish_non_exhaustive()`), `byText` maps earlier states to the last matching node; when equal states print differently (e.g., `Lamp` in `crates/klaw-trace/src/test.rs:514`, whose `Eq` ignores a field printed by `Debug`, as `validate.rs:403` explicitly permits), `byText.get` returns `-1` and drops highlights from the Graph view. Fix according to the first `## Waiting` decision below.

4. **Tuple, set-diff, and Markdown formatting bugs (`crates/klaw-trace/assets/viewer.js:69, 79, 97, 109, 132` & `crates/klaw-trace/src/text.rs:128-142`)**
   - `viewer.js:69` formats 1-tuples `{"$type": "()", "0": 1}` as `(1)` instead of `(1,)`.
   - `viewer.js:79` uses `{ }` instead of `( )` when an expanded tuple `{"$type": "()"}` has removed field `"0"` (`type === ""` check missing alongside `"0" in value`).
   - `viewer.js:97, 109` omits a separator for added `BTreeSet` entries (`value === null`), rendering `1added` instead of `1: added` (matching line 132's `1: removed` for removals).
   - `text.rs:128-142` passes `render(&Json::Null)` (`""`) to `self.code(Tone::Good, "")` / `self.code(Tone::Bad, "")` for `BTreeSet` additions and removals; under `Format::Markdown`, `Printer::code` pads empty strings with spaces and emits ``+`  ` `` / ``-`  ` `` (and under `Format::Ansi`, emits an empty escape sequence). Skip calling `self.code` when `before`/`after` is empty (i.e. `Json::Null`).

### Verification

- Add Rust tests in `crates/klaw-trace/src/test.rs` covering:
  - Broken-step depth poisoning (4-state model asserting exact `graph.nodes` depths) and duplicate-event edge deduplication.
  - Validator behavior for empty `graph.nodes`, skipped `graph.nodes` depths, duplicate `witnesses`/`missing`/`reached` names, and `missing`/`reached` overlap (per the `## Waiting` pick).
  - `format_diff` with `Format::Markdown` and `Format::Ansi` on `BTreeSet` additions and removals (no ``+`  ` `` or empty escapes).
  - `render_html` succeeding on edge-case traces (empty `flow: []`, 1-tuples, parallel edges, non-injective `Debug` witnesses).
- Manually verify the updated `viewer.js` in a browser via `klaw trace view --open` on fixtures exercising empty `flow: []`, sparse/empty graphs, 1-tuples, `BTreeSet` diffs, parallel edges, and non-injective `Debug` witnesses (no new JS test toolchain or gate test is added).

## Waiting

- Maintainer: How should `viewer.js` resolve witness steps to `graph.nodes` when `Debug` text is non-injective or ignores fields compared by `Eq` (`crates/klaw-trace/assets/viewer.js:317-318`)?
  - Keep `klaw.trace.v1` unchanged and infer witness node indices in `viewer.js` by walking `graph.edges` from node `0` matching `(from, step.event)` (disambiguating multiple same-event edges by `node.debug`, falling back to `byText`) (Recommended) - needs no schema change and keeps full compatibility with existing `klaw.trace.v1` validators (`graph_matches` at `crates/klaw-trace/src/validate.rs:376` rejects unknown members).
  - Add `witness_paths` under `graph` in the trace schema - gives exact node indices even when distinct events from one state share `Debug` text and reach different nodes, but every already-built `klaw.trace.v1` validator (`validate`, `diff`, `summary`, `view`) rejects unknown members, so this requires either bumping to `klaw.trace.v2` or accepting a breaking v1 change.

- Maintainer: Should `klaw_trace::validate` reject degenerate `graph.nodes: []`, skipped `graph.nodes` depths, and duplicate/overlapping `witnesses`/`missing`/`reached` names within `klaw.trace.v1`?
  - Reject them in `validate.rs`, document the invariants in `crates/klaw-trace/README.md`, and keep defensive guards in `viewer.js` (Recommended) - `klaw-trace`'s own exporter never emits these malformed shapes and the crate is not yet published on crates.io.
  - Harden only `viewer.js` and keep `validate.rs` accepting them - avoids tightening `klaw.trace.v1` validation without a version bump, at the cost of allowing synthetic documents with empty/sparse graphs or contradictory goal lists to pass `klaw trace validate`.

## Related

- `/quest/m0/trace-json-key-order-and-width.md` - companion JSON key-order and 64-bit count fixes in `klaw-trace`
