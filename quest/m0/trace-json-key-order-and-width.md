# [S] Make klaw-trace JSON parsing order-independent and 64-bit safe

## Goal

Ensure `klaw-trace` accepts and accurately processes any RFC 8259-equivalent `klaw.trace.v1` JSON regardless of object key order, preserves `$rest` integrity across `diff::apply`, and validates/formats 64-bit count fields cleanly on 32-bit targets such as `wasm32-unknown-unknown`.

## Plan

### Root causes & minimal triggers

1. **Positional `$type` / `$rest` / `$entries` assumptions break RFC 8259 round-trips (`crates/klaw-trace/src/debug.rs:345-415` & `crates/klaw-trace/src/diff.rs:239-250`)**
   - `debug::check` (`debug.rs:401`) requires `"$type"` to be at index `0` of `fields`, `debug::members` (`debug.rs:378-385`) strips `"$rest"` only when it is the last element, and `diff::named` (`diff.rs:241`) checks `fields.first()` for `"$type"`.
   - Worse, `debug::write` (`debug.rs:346`) matches `[(_, Json::Object(entries)), ..]` without verifying that the key is `"$entries"`, so a struct whose first reordered field happens to be an object (e.g., `{"a": {"$entries": {}}, "$type": "S"}`) is misrendered as a map `{ $entries: {} }` instead of a struct.
   - **Trigger**: Export any struct using `DebugStruct::finish_non_exhaustive()` (e.g., `S { a: 1, .. }` -> `{"$type":"S","a":1,"$rest":true}`) and round-trip it through any standard JSON tool that sorts object keys (`jq -S`, `serde_json::Value` with default `BTreeMap`, Python `json.dumps(..., sort_keys=True)`, Go `map[string]any`). Because `"$rest" < "$type"`, the output is `{"$rest":true,"$type":"S","a":1}`. `klaw_trace::validate`, `format_diff`, `render_html`, and `Summary::new` all reject this valid RFC 8259 JSON (`"an object must start with $type, or be only $entries or $raw"`), and `debug::render` silently emits `""`. Even with `"$type"` kept first (`{"$type":"S","$rest":true,"a":1}`), `debug::members` fails to strip `"$rest"` and `debug::check` rejects it (`"a field name is no Rust identifier or number"`).

2. **In-crate `diff::apply` leaves `$rest` mid-object when a non-exhaustive struct gains a field (`crates/klaw-trace/src/diff.rs:212`)**
   - **Trigger**: A custom `Debug` struct using `finish_non_exhaustive()` transitions from `S { a: 1, .. }` to `S { a: 1, b: 2, .. }`. `diff::diff` emits `{ path: "b", op: "added", after: 2 }`. `diff::apply` (`diff.rs:212`) pushes `("b", 2)` after `"$rest"`, mutating `fields` into `[("$type", "S"), ("a", 1), ("$rest", true), ("b", 2)]`. Calling `debug::members`, `debug::render`, or `debug::check` on the resulting `Json` treats `"$rest"` as a regular field (`S { a: 1, $rest: true, b: 2, .. }`).

3. **32-bit target validation and formatting bugs on 64-bit counts (`crates/klaw-trace/src/json.rs:77-82`, `crates/klaw-trace/src/export.rs:105, 135`, `crates/klaw-trace/src/validate.rs:92, 178-199, 330`, `crates/klaw-trace/src/summary.rs:80-125`, `crates/klaw-trace/src/text.rs:194-255`)**
   - `Exporter::elapsed_ms(u64)` emits 64-bit unsigned integers, and 64-bit checks routinely emit `stats.generated > u32::MAX` or `bound.limit > u32::MAX`.
   - `Json::uint` (`json.rs:77-82`) parses into `usize`. On 32-bit targets (including `wasm32-unknown-unknown`), `validate()`, `Summary::new()`, `format_diff()`, and `render_html()` reject valid `klaw.trace.v1` JSON with any count exceeding `u32::MAX` (`expected a count`).
   - Crucially, `text::verdict` (`text.rs:217`) also reads `bound.limit` via `Json::uint` and treats `None` as `"No verdict: the caller stopped the search"`, and `text::format_diff` (`text.rs:250`) reads `stats.distinct` via `Json::uint`. If `validate` is updated without updating `text.rs`, a `wasm32` reader would misreport a `bound.limit` of `5_000_000_000` as a caller-stopped search.

### Concrete fix

1. In `crates/klaw-trace/src/debug.rs`:
   - Make `members(value)` yield all `(name, value)` pairs excluding `"$type"` and `"$rest"` rather than slicing index `0` and `len - 1`.
   - In `debug::check` (`debug.rs:388-415`): classify objects by key presence and length rather than slice position:
     - `len == 1` with `("$raw", Json::String(_))` -> `Ok(())`.
     - `len == 1` with `("$entries", Json::Object(entries))` -> validate map/set entries.
     - Otherwise require `value.get("$type")` to be `Some(Json::String(_))`, validate optional `"$rest"` is `Json::Bool(true)`, verify every remaining member's key is non-empty and contains none of `['$', '.', '[', ']']` (which also rejects mixed `$raw`/`$entries` keys beside `$type`), and recursively `check` each value.
   - In `debug::write` (`debug.rs:345-373`): dispatch on exact key lookup (`fields.len() == 1` with `"$entries"` or `"$raw"`, else `value.get("$type")`) instead of positional pattern matches, and detect tuple structs via any member named `"0"` (sorting numeric tuple members `"0", "1", ...` by integer index so reordered tuples render in tuple order).
2. In `crates/klaw-trace/src/diff.rs`:
   - In `diff::named` (`diff.rs:239-250`): inspect `fields` by key (`fields.iter().any(|(k, _)| k == "$type")` for `Segment::Field`, `fields.iter_mut().find_map(|(k, v)| (k == "$entries").then_some(v))` for `Segment::Entry`), and in `diff::apply` (`diff.rs:212`) insert added struct fields before `"$rest"` if present (keeping canonical export order in addition to order-independent reads).
   - Update `diff::compare_fields` to iterate `members()` cleanly.
3. In `crates/klaw-trace/src/json.rs`, `validate.rs`, `summary.rs`, and `text.rs`:
   - Add `Json::u64(&self) -> Option<u64>` (and `Object::u64` / `Object::u64s` in `validate.rs`), keeping `Json::uint()` strictly for in-memory slice lengths/indices (`step.index`, `stem`, `cycle`, `cycle_entry_step`, `graph` node indices and depths).
   - Switch all wire counts (`elapsed_ms`, `stats.*`, `bound.limit`, `levels.*`, `reached[*].depth`, `tasks[*].id`) to `u64` across `validate.rs`, `summary.rs`, and `text.rs` (`verdict` at line 217 and `format_diff` at line 250).
4. Add unit tests in `crates/klaw-trace/src/debug/test.rs`, `diff/test.rs`, and `test.rs`:
   - Round-trip tests that reverse and lexicographically sort every JSON object's keys in exported documents (covering `finish_non_exhaustive()`, structs with map/nested-struct fields, tuples, and multi-step diffs): assert `validate`, `format_diff`, `render_html`, and `Summary::new` all succeed and that `debug::parse(&debug::render(&reordered)) == reordered` (equal parsed `Json` trees); assert identical rendered text for tuples (since numeric tuple fields `"0", "1", ...` sort back into tuple order) and `$raw` values.
   - Multi-step diff test where a non-exhaustive struct adds and removes fields across steps, verifying `debug::check` and `debug::render` on intermediate `diff::apply` states.
   - Tests exercising `elapsed_ms`, `stats.distinct`, `stats.generated`, `bound.limit`, `levels`, `reached[*].depth`, and `tasks[*].id` with values above `u32::MAX` (e.g., `5_000_000_000` and `u64::MAX`) through `validate`, `Summary::new`, `format_diff`, and `render_html`, asserting `verdict` reports the exact limit (never `"the caller stopped the search"`). Because CI only runs `cargo check` for `wasm32-unknown-unknown`, ensure every wire-count code path compiles against `u64` directly (and optionally verify a helper parsing test against `u64::MAX` that cannot silently regress to `usize` on 32-bit targets).

## Related

- `/quest/m0/trace-graph-and-viewer-integrity.md` - graph explorer, validator, and viewer fixes in `klaw-trace`
