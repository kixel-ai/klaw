# [L] Build live WASM playground and trace explorer on klaw.kixel.me

## Goal

Upgrade `https://klaw.kixel.me/` with a zero-install Web Worker WASM interactive playground running real `klaw` across 5 real-world distributed and concurrency models with one-line bug-vs-fix toggles, live `states/sec` exploration telemetry, cooperative tab-safe budgets, interactive counterexample/lasso/task stepping via the shared `klaw.trace.v1` viewer, and client-side local `.klaw-trace.json` loading — all at zero server cost while preserving the existing no-JS static fallback.

Non-goals: adding WASM, JS, or `wasm-bindgen` dependencies to root `Cargo.toml` or `site/wasm/`; publishing an npm package (if ever published later, it must use a scoped name such as `@kixel/klaw-wasm` because `klaw` on npm is an unrelated package); building an arbitrary online Rust compiler; requiring COOP/COEP headers (`SharedArrayBuffer`) on static hosting.

## Plan

Settled design choices:

- **Zero-`wasm-bindgen` raw `cdylib` ABI in isolated `site/wasm/`**: ✅ Build `site/wasm/` as an isolated `cdylib` crate (own `[workspace]` and `Cargo.lock`, `exclude = ["site/wasm"]` in root `Cargo.toml`, excluded from root `Cargo.toml`'s `include`) depending *only* on `klaw` and `klaw-trace` via path dependencies, communicating with `site/worker.js` via packed `(ptr, len)` UTF-8 `klaw.trace.v1` JSON over `extern "C"` exports (`alloc`, `dealloc`, `list_models`, `run_model`) and 3 tiny host imports (`klaw_now_ms`, `klaw_progress`, `klaw_panic`) with safety comments and native round-trip ABI tests (rejected: `wasm-bindgen` + `wasm-bindgen-cli`, which adds proc-macro dependencies and fragile patch-version coupling with `nixpkgs`).
- **Sync WASM in a Web Worker with cooperative + hard cancellation**: ✅ Run sync `klaw` inside `site/worker.js`, streaming 30 Hz `states/sec` + BFS frontier bars through `on_progress` → `klaw_progress` → `postMessage`, enforcing a soft `budget_ms` cutoff (`5000 ms` default) via `ControlFlow::Break(())`, and handling user **Stop** / model switches via instant `worker.terminate()` + fresh `Worker` respawn (also recovering cleanly on `panic = "abort"` WASM traps via `klaw_panic`) (rejected: main-thread execution, async BFS rewriting, or `SharedArrayBuffer` which requires COOP/COEP headers).
- **Five real-world distributed/concurrency models + single-source viewer**: ✅ Ship 5 real-world models (MoQ Stream-Reset & Credit with Fairness Lasso + 41k/296k Speed Meter presets, Two-Phase Commit Recovery, Lock-Free MPMC Ring Buffer, Raft Leader Lease with `.quotient()`, and Async Rust Semaphore via `klaw::Tasks`), extract displayed Rust snippets and `// site:fix` line highlights directly from `site/wasm/src/models/*.rs` in `site/build.py`, mount the shared `crates/klaw-trace/assets/viewer.{js,css}` for both live WASM traces and client-side `.klaw-trace.json` loading, and preserve the build-time static `job_cancel` SVG fallback when JS or WASM is unavailable (rejected: keeping only toy demos, duplicating model code in HTML/JS, or building a site-only trace renderer).

### Implementation

1. **Isolated WASM playground crate (`site/wasm/`)**:
   - Create `site/wasm/Cargo.toml` (`publish = false`, `[lib] crate-type = ["cdylib", "rlib"]`, release profile `opt-level = "s"`, `lto = true`, `codegen-units = 1`, `strip = "symbols"`) depending only on `klaw = { path = "../.." }` and `klaw-trace = { path = "../../crates/klaw-trace" }`, and add `exclude = ["site/wasm"]` to root `Cargo.toml`.
   - Gate `extern "C"` host imports/exports behind `#[cfg(target_arch = "wasm32")] mod abi;` (keeping pure buffer packing/unpacking testable natively) so `cargo test --manifest-path site/wasm/Cargo.toml --locked` tests all 5 models natively without unresolved imports.
   - Install a `std::panic::set_hook` in `abi` forwarding panic messages through `klaw_panic` before WASM traps.
   - Implement 5 real-world models in `site/wasm/src/models/` (each with `// site:start`, `// site:end`, `// site:fix` markers, actor/flow metadata for sequence diagrams, `.cover*()` non-vacuity witnesses on fixed runs, and `klaw.trace.v1` JSON output via `klaw-trace`):
     1. **MoQ Stream-Reset & Credit Accounting**: models `moq-dev/moq`-style send-credit streams across `Publisher` / `QUIC` / `Subscriber`; 1-line bug toggle (double credit release on `ResetStream` + delayed `StopSending` or credit leak causing quiet `Deadlock` vs idempotent per-stream release); exposes Safety / Liveness (`WF` vs `SF` producing a live `Counterexample::Lasso`) and a Scale preset (`Small ~200`, `SendCreditLive 41,622`, `SendCreditStreams 296,373` with Exact `Eq` vs 128-bit `.fingerprint()` speed meter).
     2. **Two-Phase Commit (2PC) Crash Recovery**: models `Coordinator`, `WAL`, and `2..=3` participants; 1-line bug toggle (sending `Commit` before flushing `Committed` to WAL vs WAL-first write); exercises `invariant` (`AtomicCommit`) plus `Checker::properties` (`Property::once("CommitAfterAllPrepared")`, `Property::recoverable("AllDecided")`) with zero ghost state.
     3. **Lock-Free MPMC Ring Buffer Race**: models split-phase atomic ops (`LoadTail` → `WriteSlot` → `StoreTail`) across concurrent producers and a consumer (`cap = 2 | 4`); 1-line bug toggle (non-atomic reserve/overwrite or masked-index wraparound drop vs CAS slot reservation); exercises `Step::require` and `Step::emit`.
     4. **Raft Leader Lease Stale-Read Violation**: models a 3-node cluster (`max_term = 2 | 3`) with network partitions; 1-line bug toggle (local leader lease serving stale read after partition vs `ReadIndex` quorum heartbeat); exercises `.quotient()` with a live toggle comparing exact vs quotient state counts.
     5. **Async Rust Semaphore Cancel-Safety**: runs real Rust `async fn` semaphore futures (aligned with `examples/async_tasks.rs`) through `klaw::history` + `klaw::Tasks` + `max_histories` cap; toggles `forward_on_drop`, `waiters` (`2..=4`), `max_cancels` (`1..=2`), and spurious polls; emits per-step task snapshots via `klaw-trace` to render the task swimlane timeline and 5-step `LostWakeup` counterexample.
2. **Web Worker runtime (`site/worker.js`)**:
   - Load `klaw_playground.wasm` with `WebAssembly.instantiateStreaming` (with `ArrayBuffer` fallback for hosts without `application/wasm` streaming), wire `klaw_now_ms` (`performance.now()`), `klaw_progress` (throttled to ~30 Hz `postMessage`, returning `1` when elapsed time reaches `budget_ms`), and `klaw_panic`.
   - Enforce safe default limits (`max_states = 500_000`, `max_histories = 50_000`, `budget_ms = 5_000`) with explicit override for the `296,373`-state benchmark preset.
   - Surface clean error/recovery events to the UI if WASM traps, letting the page terminate and respawn the Worker transparently.
3. **Interactive playground UI & staging (`site/index.html`, `site/site.js`, `site/style.css`, `site/build.py`, `quest.toml`)**:
   - Upgrade `#how` in `site/index.html` (preserving the pre-rendered static `job_cancel` SVG/trace fallback when JS or WASM is disabled) into the 5-model interactive lab with:
     - Model selector pills, 1-line `[ Buggy | Fixed ]` toggle, per-model parameter knobs, `Run` / `Stop`, and `"Load .klaw-trace.json"` client-side dropzone/file picker.
     - Live exploration HUD (`distinct states`, `transitions`, `states/sec`, `depth`, and frontier-width bar chart) streaming during Worker runs.
     - Synchronized code pane (highlighting the toggled fix line) beside the shared `viewer.js` trace/diff/sequence/task/lasso explorer and clickable `.cover()` witness buttons on passing runs.
   - Update `site/build.py` to compile `site/wasm/` for `wasm32-unknown-unknown --release` (running `wasm-opt -Os` if available on `PATH`), verify the staged `.wasm` stays under `500 KiB`, extract syntax-highlighted snippets from `site/wasm/src/models/*.rs`, and stage `klaw_playground.wasm`, `worker.js`, `viewer.js`, and `viewer.css` into `.tmp/klaw-site/`.
   - Update `[tests.site]` in `quest.toml` to watch `site/wasm/` and `crates/klaw-trace/` and run `cargo test --manifest-path site/wasm/Cargo.toml --locked` alongside `just site`.

### Verification

- Run `cargo test --manifest-path site/wasm/Cargo.toml --locked` verifying all 5 models natively (exact broken rules, shortest counterexample lengths, fixed exhaustive counts, `.cover()` witnesses, and valid `klaw.trace.v1` JSON via `klaw_trace::validate`).
- Run `just site` and verify the staged `.wasm` size stays under `500 KiB` and `cargo package --locked --list` still excludes `site/`.
- Verify in a real headless/desktop browser against a local static server (zero console errors):
  - All 5 models run in the Web Worker, stream live `states/sec`, toggle Buggy ↔ Fixed cleanly, render synchronized state diffs + sequence/task/lasso diagrams, and allow stepping through `.cover()` witnesses.
  - Clicking **Stop** mid-run on the large preset terminates and respawns the Worker cleanly without freezing the UI.
  - Loading a local `.klaw-trace.json` file exported from `klaw-trace` opens cleanly client-side.
  - Disabling JS renders the static `job_cancel` SVG fallback cleanly on desktop and mobile viewports.
- Run `just ci`.
- On merge, file a GitHub issue asking the maintainer to deploy (`just deploy-site`) and try the live WASM playground.

Public API: none. Wire: none.

## Required

- [Gate wasm32-unknown-unknown target in CI and docs.rs](/quest/m2/wasm32-target-support.md) - provides verified `wasm32-unknown-unknown` target support, fail-loud WASM thread guards, and toolchain/CI wiring
- [Canonical klaw.trace.v1 JSON exporter and shared trace viewer](/quest/m2/canonical-trace-json-and-viewer.md) - provides `klaw-trace` JSON export and the shared `viewer.js` explorer mounted by the playground

## Related

- [Engine progress telemetry, cooperative budgets, and violation metadata](/quest/m2/progress-budgets-and-violation-metadata.md) - supplies `on_progress`, `Bound::Stopped`, and `Histories::max_histories` used by the Web Worker runtime
- [Ship klaw trace CLI for terminal diffs and offline HTML reports](/quest/m2/klaw-trace-cli.md) - parallel CLI consumer of `klaw-trace`
- [Try and share klaw.kixel.me](/quest/m1/try-site.md) - deploys and exercises `klaw.kixel.me`
- [Ship CI-verified llms.txt, raw SKILL.md, and close cold-start agent pitfalls](/quest/m1/llms-txt-and-agent-docs.md) - also stages files on `klaw.kixel.me` via `site/build.py`
