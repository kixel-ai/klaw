# [S] Clean up examples and cover full 0.7.0 API surface

## Goal

Make every file in `examples/` a clean, copy-pasteable showcase of idiomatic `klaw 0.7.0` usage across the entire public API (state machines, `klaw::walk`, liveness under weak/strong/overlapping fairness, Fair-free graph properties, symmetry/quotient/parallel checks, bounded histories, and async `Tasks`), while keeping `site/build.py` grounded in the same single-source-of-truth `job_cancel` model without polluting the example file.

Non-goals: redesigning `klaw.kixel.me`'s visual layout or adding WASM demos (owned by `/quest/m2/wasm-interactive-demos.md`); rewriting `README.md` or `SKILL.md`.

## Plan

Settled design choices:

- **Extracting site JSON/graph scaffolding from `examples/job_cancel.rs`**: ✅ Keep `examples/job_cancel.rs` at its existing path (preserving live links from `klaw.kixel.me` and docs) as pure, idiomatic `klaw` code, and move the custom BFS graph builder + JSON exporter into `tests/site_graph.rs`, which loads `examples/job_cancel.rs` via `#[path = "../examples/job_cancel.rs"] mod job_cancel;` as a single source of truth and writes JSON to a path passed via `KLAW_SITE_GRAPH_OUT` when invoked by `site/build.py` (rejected: duplicating `Job` in a separate `site/` file, which risks drift; creating a separate Cargo workspace member outside `Cargo.lock`, which complicates offline `--locked` CI in `quest.toml`).
- **API coverage split**: ✅ Add three focused standalone examples (`liveness_fairness.rs`, `graph_properties.rs`, `parallel_symmetry.rs`) and tighten `job_cancel.rs`, `history.rs`, and `async_tasks.rs`, running all six examples in `quest.toml`'s `[tests.test]` gate (rejected: cramming every feature into one monolithic example).

### Implementation

1. **Clean up `examples/job_cancel.rs` + extract `tests/site_graph.rs` (`examples/job_cancel.rs`, `tests/site_graph.rs`, `site/build.py`)**:
   - Remove the duplicate hand-written `Graph` BFS and `--json` CLI plumbing from `examples/job_cancel.rs`, leaving a minimal, idiomatic `Machine` showing `cx.mutate()`/`cx.replace()`, `cx.require()`, `cx.emit()`, `invariant()`, `quiet()`, `.audit()`, `.cover_step()`, `Report::witness()`, and a fixed-schedule regression replay via `klaw::walk`.
   - Keep `// site:start` and `// site:end` markers around the core model so `site/build.py` still extracts highlighted code verbatim.
   - Move `Graph` and the JSON/parity checks into `tests/site_graph.rs` importing `examples/job_cancel.rs` via `#[path = "../examples/job_cancel.rs"]` (making `Job`, `Event`, `check`, and `ended` visible to the module), with a normal `#[test]` verifying graph parity against `klaw`'s counts and trace, plus an `#[ignore]`d `export_json` test writing JSON to `KLAW_SITE_GRAPH_OUT` for `site/build.py`.
   - Update `site/build.py` to invoke `cargo test --locked --quiet --test site_graph -- export_json --ignored --exact` with `KLAW_SITE_GRAPH_OUT` pointing into `.tmp/`, verifying identical generated HTML/SVG output.
2. **Add three new standalone examples**:
   - `examples/liveness_fairness.rs`: models a retrying sender with an unbounded sequence/clock over a lossy link using `Fair` (with the `0.7.0` sink `Fair::fairness` signature, demonstrating both `Weak` vs `Strong` and overlapping fairness), `.quotient()`, `.audit_limit()`, inspecting `Violation::is_lasso()` and `Violation::cycle()`, and verifying that dropping a required fairness class breaks liveness.
   - `examples/graph_properties.rs`: models a connection lifecycle (`Open -> Draining -> Closed` / `Abort` with retry budget) *without* `Fair` and *without* ghost state, demonstrating `Checker::properties` with `Property::once`, `Property::historically` or `Property::since`, `Property::eventually_within` / `Property::leads_to_within`, and `Property::recoverable` / `Property::can_reach`.
   - `examples/parallel_symmetry.rs`: models interchangeable workers/peers demonstrating `.canonical()`, `.parallel()` / `.threads(NonZeroUsize::new(...))` **before** `.cover()`/`.cover_step()`, `.fingerprint()`, and witness replay, printing exact vs reduced state counts.
3. **Tighten existing history & async examples (`examples/history.rs`, `examples/async_tasks.rs`)**:
   - In `examples/history.rs`, also demonstrate mid-history `ReplayCx::require` and contrast `.max_depth(d)` + `.cover_quiet()` vs `.up_to(d)`.
   - In `examples/async_tasks.rs`, keep the 1-permit semaphore clean and include a concise check demonstrating `spawn_background` + `orphaned()` (or a second small model in the same example showing mixed external events via `tasks.apply()`).
4. **Gate all examples in CI (`quest.toml`)**:
   - Add `cargo run --locked --example` invocations for `liveness_fairness`, `graph_properties`, and `parallel_symmetry` to `[tests.test]` and include `tests/site_graph.rs` in `[tests.site]`'s `paths`.

### Verification

- Run `just ci` (`nextest`, `cargo test --doc`, all six `cargo run --locked --example ...` commands, `just site`, `clippy`, `lint`).
- Confirm `just site` produces valid broken and fixed graphs matching `klaw`'s counts and counterexample trace.

Public API: none. Wire: none.

## Required

- [Support overlapping and next-state fairness in Fair::fairness](/quest/m1/v0.7/overlapping-fairness.md) - `examples/liveness_fairness.rs` uses the `0.7.0` sink `Fair::fairness` signature
- [Walk a Machine through a fixed schedule](/quest/m1/v0.7/fixed-schedule-step.md) - `examples/job_cancel.rs` demonstrates turning a counterexample into a `klaw::walk` regression check
