# klaw-trace

Exports what [klaw](https://klaw.kixel.me) returns as `klaw.trace.v1`, a JSON format that holds each step's state, what it changed, and what it emitted, and shows it as text or in an interactive page. It depends on nothing but klaw. It is not on crates.io yet, so take both from this repository: it cannot read the types of another copy of klaw. To read a saved file from the command line, use [klaw-cli](https://github.com/kixel-ai/klaw/tree/main/crates/klaw-cli).

```toml
[dev-dependencies]
klaw = { git = "https://github.com/kixel-ai/klaw" }
klaw-trace = { git = "https://github.com/kixel-ai/klaw" }
```

```rust
use klaw::{Disabled, Machine, Step};
use klaw_trace::Format;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Counter {
    n: u8,
}

impl Machine for Counter {
    type Event = &'static str;

    fn events(&self, out: &mut Vec<&'static str>) {
        out.push("inc");
    }

    fn step(&self, _: &'static str, cx: &mut Step<'_, Self>) -> Result<(), Disabled> {
        cx.mutate().n += 1;
        Ok(())
    }

    fn invariant(&self) -> Result<(), &'static str> {
        if self.n < 2 { Ok(()) } else { Err("Small") }
    }
}

let result = klaw::checker(Counter { n: 0 }).check();
let json = klaw_trace::to_json(&result);
klaw_trace::validate(&json)?;
assert_eq!(
    klaw_trace::format_diff(&json, Format::Compact)?,
    "Small broken after 2 steps (3 distinct)\n\
     0: Counter { n: 0 }\n\
     1: \"inc\" | n: 0 → 1\n\
     2: \"inc\" | n: 1 → 2\n",
);
let page = klaw_trace::render_html(&json)?;
assert!(page.starts_with("<!doctype html>"));
# Ok::<(), klaw_trace::Invalid>(())
```

- `to_json`, `write_json`, and `save_if_env` export the `Result` of `check`, `live`, or `properties`, or the report, error, violation, or trace in it. They also export a `klaw::Walk`, and the witness or passed bound of a `find`, but not a `find` that reached nothing, which checks no rules.
- `Exporter` adds what klaw cannot know: the model's name, the messages a step sends, each task of a `klaw::Tasks`, or a small state graph.
- `Exporter::with_graph(&init, max_states)` includes the graph of states reachable from `init`, unless there are more than `max_states`. For a search with `.quotient(key)` or `.canonical(key)`, `Exporter::with_graph_by(&init, max_states, key)` draws its reduced graph, one node for each key, so a lasso that returns only to its key still closes.
- `Observed` replays a history search's result against its model, for the states its events alone do not have.
- `validate` checks a document from anywhere, `format_diff` prints one, `Summary` says its verdict and events in brief, and `render_html` turns one into a page that works offline.
- `format_diff_witness` can limit the diff to a named witness. On the main path or a named witness, `last_step` returns the final index, `format_step` prints a step and its full state, and `step_json` returns the step object as JSON.

In a test, `save_if_env` takes the name of an environment variable, and writes the trace to the file it names only where it is set:

```rust
# use klaw::{Disabled, Machine, Step};
# #[derive(Clone, Debug, PartialEq, Eq, Hash)]
# struct Light(bool);
# impl Machine for Light {
#     type Event = ();
#     fn events(&self, out: &mut Vec<()>) { out.push(()); }
#     fn step(&self, (): (), cx: &mut Step<'_, Self>) -> Result<(), Disabled> {
#         cx.mutate().0 = !self.0;
#         Ok(())
#     }
# }
let result = klaw::checker(Light(false)).check();
// `KLAW_TRACE_OUT=light.json cargo test` writes `light.json`.
if let Some(path) = klaw_trace::save_if_env("KLAW_TRACE_OUT", &result)? {
    eprintln!("trace saved to {}", path.display());
}
result.unwrap();
# Ok::<(), std::io::Error>(())
```

## klaw.trace.v1

A document is one JSON object. A member marked `?` is left out where it does not apply, and no other member may appear. As in any JSON, an object's members may come in any order, so tools that sort them are fine. Counts take up to 64 bits.

| Member | Value |
| :--- | :--- |
| `format` | `"klaw.trace.v1"` |
| `model`? | The model's name |
| `outcome` | `"passed"`, `"violation"`, `"exceeded"`, or `"uncovered"` |
| `rule`?, `violation_kind`? | Of a violation: the broken rule's name, and `"invariant"`, `"step_rule"`, `"transition"`, `"quiet"`, `"liveness"`, `"recoverability"`, `"deadline"`, or `"past"` |
| `bound`?, `levels`? | Of an exceeded search: `{ kind, limit? }`, where `kind` is `"states"`, `"depth"`, `"histories"`, or `"stopped"`, which has no limit, and the states admitted at each depth |
| `missing`?, `reached`? | Of an uncovered search: the goals' names, and `{ name, depth }` for each goal reached. Names are unique across both members. |
| `matching`?, `elapsed_ms`? | How states were told apart, and how long the search took |
| `stats`? | `{ distinct, generated, depth, queue, refused, quiet }`, as `klaw::Stats` |
| `path` | `{ kind, stem?, cycle?, cycle_entry_step? }`: see below |
| `steps` | The steps of the path, or `[]` |
| `witnesses`? | `{ name, steps }` for each goal a passing search reached. Names are unique. |
| `actors`? | The names that steps' `flow` joins, in order |
| `graph`? | `{ nodes: [{ debug, depth }], edges: [{ from, to, event }], path }`, where `path` is the node at each of `steps`. It has at least the initial node, and its depths include every level from 0 through the deepest node. |

A path's `kind` is `"trace"`, `"lasso"`, `"witness"` for a path that breaks nothing, or `"none"`. It takes `stem` steps, and then a lasso repeats `cycle` more forever, from the state at step `cycle_entry_step`. A cycle of 0 steps stays in that state.

Step 0 is the initial state, whose `event` is `null`. Each step has:

| Member | Value |
| :--- | :--- |
| `index`, `segment` | Its place in `steps`, and `"stem"` or `"cycle"` |
| `event` | Its event's `Debug` text |
| `state` | `{ debug, fields }` of the state it reaches, or `null` where only events are known |
| `diff` | `{ path, op, before?, after? }` for each field that is `"added"`, `"removed"`, or `"changed"` since the previous step |
| `outputs` | The `Debug` text of each output it emits |
| `tasks`? | `{ id, role, state, orphaned }` of each task, whose `id` is its own within the step, `role` is `"foreground"` or `"background"` and `state` is `"ready"`, `"parked"`, `"done"`, or `"cancelled"` |
| `flow`? | `{ from, to, label, dropped }` for each message it sends |

### Fields

`state.debug` is the state's exact `Debug` text, and `fields` the same text read as a tree:

| Rust | `fields` |
| :--- | :--- |
| `true`, `42`, `1.5`, `"text"`, `[1, 2]` | The same in JSON |
| `Open` | `{ "$type": "Open" }` |
| `Point { x: 1, .. }` | `{ "$type": "Point", "x": 1, "$rest": true }` |
| `Some(1)`, `(1, 2)` | `{ "$type": "Some", "0": 1 }`, `{ "$type": "()", "0": 1, "1": 2 }` |
| `{"a": 1}`, `{1, 2}` | `{ "$entries": { "\"a\"": 1 } }`, `{ "$entries": { "1": null, "2": null } }` |
| `10ms`, `18446744073709551615` | `{ "$raw": "10ms" }`: any other text, and integers past 2^53 |

Any text a custom `Debug` prints is accepted, and what does not parse is `$raw`, at worst the whole state. A custom `Debug` that prints commas or colons may be split in the wrong place, but never loses text.

A `diff`'s `path` names a field as Rust would, such as `peers["\"a\""].slots[0].0`: `.name` or `.0` for a field, `[0]` for an item, `["key"]` for a map's or set's entry by its key in `fields`, and `""` for the whole state. Applied in order, a step's changes turn the previous step's `fields` into its own. The order of a map's or set's entries does not count as a change.

## Viewer

`assets/viewer.js` and `assets/viewer.css` are what `render_html` puts in its page. On another page, load both and call `KlawTrace.mount(element, trace)` with the parsed document. It returns `{ seek(step), destroy() }`, lays itself out by the width of the element, and calls the option `opened(trace, name)` when the reader opens a file. An element `<script type="application/json" id="klaw-trace">` is mounted by itself, in `#klaw-trace-root` if there is one. `KlawTrace.mount(element)` asks for a file. The arrow keys, <kbd>Space</kbd>, <kbd>Home</kbd>, and <kbd>End</kbd> step through a trace that has the focus.
