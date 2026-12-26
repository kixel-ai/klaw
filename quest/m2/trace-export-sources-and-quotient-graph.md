# [S] Complete klaw-trace Source impls and add quotient graph export

## Goal

Fix two concrete `klaw-trace` export gaps hit on real protocols:
1. Implement `klaw_trace::Source` (`Verdict`) for `klaw::Walk<M>` and `Box<Exceeded<P>>` (and clarify or truthfully support `find*` results per `## Waiting`) so `crates/klaw-trace/src/source.rs:13` matches what compiles without ever misreporting an unreached `find` as `"Every rule holds"`.
2. Add reduced-key graph export (`Exporter::with_graph_by`) so `.quotient(key)` and `.canonical(key)` models export their reduced state graph and close quotient lasso cycles instead of exploding over concrete states and silently omitting `"graph"`.

Non-goals: duplicating graph depth-poisoning or duplicate-edge fixes tracked in [Fix klaw-trace graph exploration, schema validation, and viewer rendering bugs](/quest/m0/trace-graph-and-viewer-integrity.md).

## Plan

### Verified gaps & minimal triggers

1. **`Source` (`Verdict`) mismatch for `Walk` and `find*` (`crates/klaw-trace/src/source.rs:13, 334-450`)**
   - `source.rs:13` documents: *"A result to export: what a check, `live`, `properties`, `find`, or `klaw::walk()` returns..."*, yet calling `klaw_trace::to_json(&walk)`, `klaw_trace::to_json(&find_err)` (`Box<Exceeded<P>>`), or `klaw_trace::to_json(&checker(init).find(...))` fails to compile.
   - Critically, `find` / `find_quiet` / `find_step` check **no rules**, and `klaw-trace` (`crates/klaw-trace/src/text.rs:227` and `crates/klaw-trace/assets/viewer.js:440`) renders `outcome: "passed"` with `path.kind: "none"` as `"Every rule holds"`. Exporting `find` returning `Ok(None)` as `"passed"` would falsely claim `"Every rule holds"` even on a machine with a broken invariant.
   - **Fix**:
     - Implement `Verdict` for `Box<Exceeded<P>>` (delegating to `(**self).read()`) so `find*`'s `Err(exceeded)` exports directly (including through `Observed::new` for `Histories::find*`).
     - Implement `Verdict` for `klaw::Walk<M>` (`where M: Machine + fmt::Debug`) using `Walk::as_trace(&self) -> &Trace<M>` (from [Complete Trace, TraceStep, Error, WalkError, Walk, and Progress traits and accessors](/quest/m2/result-and-trace-ergonomics.md)), returning `found(self.as_trace())`.
     - Handle `find*`'s `Ok(None)` case per the first `## Waiting` choice below (default: keep `klaw.trace.v1` unchanged and document on `Source` that `find` exports its `Some(witness)` path or `Err(exceeded)` bound rather than an unreached `None`).

2. **`Exporter::with_graph` breaks on `.quotient()` / `.canonical()` models (`crates/klaw-trace/src/export.rs:172-181`, `crates/klaw-trace/src/graph.rs:26-130`)**
   - `Found<M>` indexes states in `HashMap<M, usize>` by exact concrete state `M`. On any model with an unbounded field reduced by `.quotient(key)` (like `examples/liveness_fairness.rs`'s `Sender` with `seq: u64`), `with_graph(&init, 200)` visits concrete states `seq = 0..200`, exceeds `max_states`, and silently omits `"graph"`. Even on finite reduced models (like `site/wasm/src/models/raft.rs`), it draws the unreduced graph and fails to close quotient lasso cycles back onto the entry node.
   - **Fix** (per the second `## Waiting` choice below):
     - Refactor `graph::explore` into `explore_by<M, K, F>(init: &M, max: usize, key: F, path: Option<...>) -> Option<Graph>` where `Found<K>` indexes `HashMap<K, usize>` by `key(state)`.
     - Keep `Exporter::with_graph(&init, max_states)` delegating to `explore_by(init, max_states, Clone::clone, path)`.
     - Add `Exporter::with_graph_by<F, K>(mut self, init: &R::State, max_states: usize, key: F) -> Self` where `R::State: Machine<Event = R::Event> + 'a`, `R::Event: PartialEq`, `F: Fn(&R::State) -> K + 'a`, `K: Eq + Hash`. Document both in `crates/klaw-trace/README.md` (alongside a usage snippet for `save_if_env`, which the README currently names without showing its `var` argument).

### Verification

- Add tests in `crates/klaw-trace/src/test.rs` covering:
  - Exporting `klaw::Walk<M>`, `Box<Exceeded<Trace<M>>>`, and `Observed::new(&model, &exceeded_box)` from `Histories::find`, validating every document with `klaw_trace::validate`.
  - If the `"unreached"` schema option is chosen under `## Waiting`, exporting `Checker::find` / `Histories::find` returning `Ok(None)` on a machine with a broken invariant and asserting `Summary`, `format_diff`, and `render_html` never report `"Every rule holds"`.
  - Exporting a quotient model with an unbounded counter (like `Sender { seq: u64, in_flight, acked }`) via `Exporter::with_graph_by(&init, 16, key)`: assert `graph.nodes.len() == 3`, `graph.path` closes the quotient lasso back to the entry node, and `klaw_trace::validate` passes.

## Waiting

- Maintainer: How should `klaw_trace::Source` handle `find*` results (`Result<Option<P>, Box<Exceeded<P>>>` / `Option<P>`) when the goal is unreached (`None`), given `find` checks no rules?
  - Keep `klaw.trace.v1` unchanged: implement `Verdict` only for `Box<Exceeded<P>>` and `Walk<M>`, and update `source.rs:13`'s doc comment to say `find` exports its `Some(witness)` or `Err(exceeded)` (Recommended) - avoids changing the `klaw.trace.v1` schema and guarantees no `find` result can ever be misreported as `"Every rule holds"`.
  - Add an explicit `"unreached"` outcome to `klaw.trace.v1` (rendered as `"Goal not reached"` in `text.rs`, `summary.rs`, and `viewer.js`) and implement `Verdict` for `Result<Option<P>, Box<Exceeded<P>>>` and `Option<P>` - allows passing `&checker(init).find(...)` directly to `to_json`, at the cost of extending the `klaw.trace.v1` outcome enum.

- Maintainer: What API shape should reduced-key graph export use on `Exporter`?
  - Add `Exporter::with_graph_by(&init, max_states, key)` alongside `with_graph(&init, max_states)` (Recommended) - keeps the common exact-state call concise while allowing `.quotient()`/`.canonical()` callers to pass the same key closure directly without changing `klaw`'s result types.
  - Add a separate `.graph_key(key)` setting on `Exporter` that `with_graph` reads - avoids a second `with_graph*` method, at the cost of order/unused-setting ambiguity when `with_graph` is not called.
  - Have `klaw`'s `Report`/`Error` carry the reduction key - avoids passing `key` twice, at the cost of entangling `klaw`'s result types with key closure lifetimes and bounds.

## Required

- [Complete Trace, TraceStep, Error, WalkError, Walk, and Progress traits and accessors](/quest/m2/result-and-trace-ergonomics.md) - provides `Walk::as_trace` for zero-clone `Source` export of `klaw::Walk<M>`

## Related

- [Fix klaw-trace graph exploration, schema validation, and viewer rendering bugs](/quest/m0/trace-graph-and-viewer-integrity.md) - fixes broken-step depth poisoning and duplicate edges in `crates/klaw-trace/src/graph.rs`
