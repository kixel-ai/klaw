# [M] Add trace field-path filtering and klaw trace compare CI regression diffing

## Goal

Make `klaw-trace` and `klaw-cli` practical for debugging large multi-field protocol states and tracking model-checking changes across pull requests in CI:
1. **Field-path filtering in `klaw-trace` and `klaw trace diff`**: filter step diffs by field-path prefix (`--only <prefix>`, `--hide <prefix>`) so noisy diagnostic/accounting fields do not swamp terminal or Markdown diffs on large `World` states.
2. **Two-trace CI regression comparison (`klaw_trace::Comparison` and `klaw trace compare`)**: compare two `klaw.trace.v1` documents (`before` vs `after`) and render a structured ANSI, Markdown (PR-ready), Compact, or JSON report covering outcome changes, signed/percentage state-space stat deltas, witness additions/removals/depth changes, and first diverging step — with `--fail-on-regression` exiting with a dedicated non-input-error status code (`3`) for CI gates.

Non-goals: changing the `klaw.trace.v1` JSON schema, adding external CLI/JSON dependencies, or duplicating single-step inspection (`klaw trace step`) tracked in [Add stdin piping, --flag=value, --version, --witness, and trace step to klaw-cli](/quest/m2/cli-stdin-flags-and-step-inspect.md).

## Plan

### Friction observed in real downstream models

1. **Noisy multi-field traces**: Production models carry large state structs with diagnostic, accounting, or history fields (`kixel-ai/rattle2` `generated/moq_session/tests/model/mod.rs:270-310` and `generated/qmux/tests/endpoints.rs:60-72`; `moq-dev/moq` `rs/moq-net/src/model/resume/test/stale_model.rs:195-210` and `reader_model.rs:245-252`; downstream lease/control-plane models). Today `format_diff` (`crates/klaw-trace/src/text.rs:101-165`) prints every changed path on every step with no way to focus on one peer (`peers[0]`) or hide noisy bookkeeping fields (`--hide events --hide told`).
2. **Brittle hardcoded state-count assertions & manual `eprintln!("{stats:?}")` in CI**: Over two dozen downstream tests across `moq-dev/moq` (`rs/moq-net/src/transport/open/model.rs:432`, `rs/moq-net/tests/integration/publisher_accounting.rs:1545-1600`), `kixel-ai/rattle2` (`generated/moq_session/tests/model/mod.rs:1275`, `generated/qmux/tests/endpoints.rs:638-639`), and downstream production test suites print `stats` to stderr or hardcode brittle `assert!(stats.distinct > ...)` / `assert_eq!(stats.distinct, ...)` bounds because `klaw` has no built-in way to diff a baseline `klaw.trace.v1` artifact against a PR's trace artifact and report regressions or state-space shifts.

### Concrete design

1. **Field-path filtering (`crates/klaw-trace/src/text.rs`, `crates/klaw-trace/src/lib.rs`, `crates/klaw-cli/src/{args,main}.rs`)**
   - Add a `DiffFilter` struct (or `DiffOptions`) in `klaw-trace` with `.only(prefix)` and `.hide(prefix)` builders, plus `klaw_trace::format_diff_filtered(json, format, &filter)` (leaving `klaw_trace::format_diff` unchanged and zero-overhead).
   - **Segment-aware prefix & ancestor matching**: define `within(path, prefix)` as `path == prefix` or `path` begins with `prefix` followed by `.` or `[` (so `told` matches `told`, `told[0]`, and `told.count`, while NEVER matching `told_other`).
     - **`--only <prefix>`**: keep a change at `path` iff `within(path, prefix)` **OR** `path` is an ancestor of `prefix` (either `path.is_empty()` or `within(prefix, path)`). Because `crates/klaw-trace/src/diff.rs` records enum-variant or type replacements at the parent path (e.g., `conn: Open { seq: 3 } -> Closed` is recorded at `conn`, and whole-state replacement at `""`), keeping ancestor paths ensures `--only conn.seq` still surfaces the step where `conn` changed variant and replaced `seq`!
     - **`--hide <prefix>`**: exclude a change at `path` iff `within(path, prefix)` (descendants and exact match only; never hides an ancestor path).
   - Precedence: if `only` is non-empty, keep only changes matching at least one `only` filter; then exclude any change matching any `hide` filter. When a step had real changes that were all filtered out, label it cleanly (e.g., `(N hidden)` in `Tone::Dim`) rather than falsely claiming `unchanged`.
   - Expose repeatable `--only <prefix>` and `--hide <prefix>` flags on `klaw trace diff` in `klaw-cli` (composing cleanly with `--witness` once landed).

2. **Two-trace comparison (`crates/klaw-trace/src/compare.rs`, `crates/klaw-trace/src/lib.rs`, `crates/klaw-cli/src/{args,main}.rs`)**
   - Add `klaw_trace::Comparison::new(before_json: &str, after_json: &str) -> Result<Comparison, CompareError>` validating both inputs with `validate::read`.
   - Compute structured deltas:
     - **Outcome classification (`Delta`)**:
       - `Unchanged`: same outcome (and if `violation`, same `kind` and `rule`), with no lost witnesses.
       - `Regression`:
         - any transition from a non-violation outcome (`passed`, `exceeded`, `uncovered`) into `violation` (e.g., `exceeded -> violation` MUST fail CI, never pass as benign `Changed`),
         - a newly broken violation rule or kind (`violation(RuleA) -> violation(RuleB)`),
         - `passed -> exceeded` or `passed -> uncovered`, or
         - any witness present in `before` missing/removed in `after`.
       - `Fixed`: `violation`/`exceeded`/`uncovered` -> `passed` (with no lost witnesses), or `violation` -> non-violation (`exceeded`/`uncovered`).
       - `Changed`: remaining non-regression transitions (e.g., `exceeded -> uncovered` or `uncovered -> exceeded`, or `passed -> passed` with added witnesses / shifted stats).
     - **Stats deltas**: exact signed delta (`i64` / `i128`) and percentage delta for `distinct`, `generated`, `depth`, `queue`, `refused`, `quiet`, and `elapsed_ms` (handling zero baselines cleanly without `NaN`/`Inf`).
     - **Witness diff**: added witnesses, removed witnesses, and depth/event changes for shared witness names.
     - **Path divergence**: when both traces carry a primary path (`trace` / `lasso`), compute the index of the first diverging step (first step where `event` or `state.debug` differs) and both path lengths / cycle lengths.
   - Provide:
     - `Comparison::format(&self, format: Format) -> String` supporting `Format::Ansi`, `Format::Markdown` (clean GitHub PR summary table with outcome badge, stat deltas, witness diffs, and first divergence), and `Format::Compact`.
     - `Comparison::is_regression(&self) -> bool`.
     - Machine-readable JSON output (`Comparison::to_json(&self) -> String`) per `## Waiting`.
   - Add `klaw trace compare <before.json> <after.json> [--format ansi|markdown|compact] [--json] [--fail-on-regression]` to `klaw-cli`:
     - **Distinct exit codes** (documented in `--help` and `crates/klaw-cli/README.md`):
       - `0`: success (and no regression when `--fail-on-regression` is set),
       - `1`: unreadable or invalid input trace file (existing `klaw-cli` convention in `crates/klaw-cli/src/main.rs:26`),
       - `2`: CLI usage error (existing `klaw-cli` convention),
       - `3`: regression detected with `--fail-on-regression` — so a missing or truncated baseline file (`1`) is never confused with a model-checking regression (`3`) in CI!
     - Supports `-` for at most one of `<before.json>` or `<after.json>` if stdin piping is present (rejecting `- -` cleanly with exit `2`).
     - Update `crates/klaw-cli/README.md` and `crates/klaw-trace/README.md`.

### Verification

- Add unit tests in `crates/klaw-trace/src/test.rs`:
  - Segment-boundary and ancestor tests: `told` matches `told`, `told[0]`, `told.a`, does NOT match `told_other`; `--only conn.seq` keeps a parent replacement at `conn` (`Open { seq: 3 } -> Closed`) and whole-state replacement at `""`; `--hide conn.seq` does NOT hide a parent replacement at `conn`; combined `--only` + `--hide`; step with all changes filtered prints `(N hidden)` instead of `unchanged`; hostile characters escaped safely across `Ansi`, `Markdown`, and `Compact`.
  - `Comparison::new` across all outcome pairs (`passed -> passed`, `passed -> violation`, `exceeded -> violation`, `uncovered -> violation`, `violation(A) -> violation(B)`, `violation -> passed`, `passed -> uncovered`, `passed -> exceeded`, `exceeded -> uncovered`), witness added/removed/depth-shifted, zero-baseline stats, diverging trace/lasso steps, invalid `before` vs invalid `after` error attribution, and round-trip JSON parsing if `to_json` is selected.
- Add CLI integration tests in `crates/klaw-cli/tests/cli.rs`:
  - `klaw trace diff --only ... --hide ...` (repeatable flags and `--flag=value`).
  - `klaw trace compare before.json after.json` in `ansi`, `markdown`, `compact`, and `--json`, verifying exit `0` on unchanged/fixed, exit `1` on missing/corrupt baseline file, exit `2` on usage error, and exit `3` on `--fail-on-regression` regression (including `exceeded -> violation`).

## Waiting

- Maintainer: What should `klaw trace compare --fail-on-regression` treat as a regression?
  - Verdict and witness regressions (`non-violation -> violation`, `violation(A) -> violation(B)`, `passed -> exceeded/uncovered`, or any witness present in `before` lost in `after`) (Recommended) - catches every newly introduced bug (even when baseline ended `exceeded`), stays deterministic across machines, and never flakes on benign model refactors that legitimately shift state counts.
  - Also add opt-in numeric threshold flags (`--max-state-growth-pct <n>`, `--max-state-drop-pct <n>`) alongside verdict regressions - catches accidental state-space explosions or accidental pruning regressions in CI, at the cost of extra CLI surface area.

- Maintainer: Should `klaw trace compare` expose a machine-readable JSON output (`Comparison::to_json` / `--json`), and if so, should it carry a versioned schema?
  - Expose `Comparison::to_json` / `--json` with an explicit versioned format tag (`"format": "klaw.compare.v1"`) documented in `crates/klaw-trace/README.md` (Recommended) - gives CI bots and coding agents a stable, versioned schema without ambiguity.
  - Expose an unversioned JSON object matching `Summary::to_json` (`crates/klaw-trace/src/summary.rs`) - lighter footprint and consistent with `klaw trace summary --json`, at the cost of no explicit schema version tag.
  - Omit `--json` / `to_json` and ship only ANSI/Markdown/Compact text output plus exit code `3` - smallest API surface, at the cost of forcing CI scripts to parse text if they want structured stat deltas.

## Related

- [Add stdin piping, --flag=value, --version, --witness, and trace step to klaw-cli](/quest/m2/cli-stdin-flags-and-step-inspect.md) - `--only`/`--hide` and `compare` share CLI flag-parsing and stdin handling conventions
- [Surface tasks/flow in format_diff and levels/reached/sequence layout in viewer.js](/quest/m2/trace-diff-lanes-and-viewer-diagnostics.md) - touches `crates/klaw-trace/src/text.rs` (`Printer::step`)
