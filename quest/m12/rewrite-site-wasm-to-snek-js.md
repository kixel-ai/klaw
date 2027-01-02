# [M] Rewrite site/wasm onto pure Rattle + snek js and delete site/wasm

## Hosts

- linux - runs `snek js` (`mir2llvm` → `wasm32-unknown-unknown` + `wasm-opt` + `snek-ts`), `just site-check`, and `just site-browser-check` (Playwright headless Chromium)

## Goal

Rewrite `site/wasm/` (all 12 `.rs` files: `moq`, `ring`, `semaphore`, `catalog`, `driver`, `trace`, `abi`, `buffer`) and `tests/site_graph.rs`'s static graph export into a pure-Rattle crate (`rattle/klaw_playground/`, depending on `rattle/klaw/`) compiled directly to `wasm32` via `snek js`, switch `site/worker.js` and `site/build.py` onto the `snek js` bundle within the `< 500 KiB` size and zero-host-path budgets, and delete `site/wasm/` completely.

Non-goals: degrading the `klaw.kixel.me` homepage `semaphore` snippet from real `async fn` tasks into hand-desugared `impl Future` boilerplate (this quest waits on [`kixel-ai/snek#950`](https://github.com/kixel-ai/snek/issues/950) so real `async fn` tasks compile cleanly via `snek js`); adding arbitrary user-supplied playground code execution.

## Plan

- Decided 2027-01-01 (orchestrator, `/quest-plan`): ✅ **Measure `elapsed_ms` in JS `site/worker.js` around synchronous `run_model` calls with deterministic `MAX_STATES`/`MAX_HISTORIES` backstops (zero WASM host imports) and gate `site/wasm/` migration on 32-bit stdlib proofs (`kixel-ai/rattle#11`) plus `rattle-ir` `Coroutine` lowering (`kixel-ai/snek#950`)** — `site/wasm` only runs 6 static millisecond cases (`{moq, ring, semaphore} × {buggy, fixed}`), so inventing resumable chunked BFS across `Checker`/`liveness`/`Histories` solely to replace `env.klaw_now_ms` is unnecessary complexity, while hand-desugaring `semaphore.rs` would degrade the homepage snippet rendered directly by `site/build.py` (rejected: adding resumable step-chunking solely for static models; replacing `async fn work` with manual `impl Future` boilerplate; blocking indefinitely on custom `snek js` host-clock imports).
- **1. Time-boxed `snek js` feasibility & size check first:**
  - Verify `rattle/klaw` compiles cleanly for 32-bit `wasm32` under `snek js` (removing any remaining `#![targets("x86_64-linux")]` / 64-bit-only assumptions), including `History` + `Tasks` (`PinBoxDyn`, `Waker`, `Rc<RefCell<_>>`, `async fn` coroutines from [`kixel-ai/snek#950`](https://github.com/kixel-ai/snek/issues/950)) and keeping total optimized `.wasm` size strictly under `site/build.py`'s `500 KiB` budget (`MAX_WASM`).
  - If `snek js` exceeds `500 KiB` or surfaces an unfiled `wasm32` lowering blocker, stop and file the verified blocker on `kixel-ai/snek` rather than weakening `MAX_WASM` or splitting the playground back into Rust.
- **2. Port `site/wasm/` → `rattle/klaw_playground/` (`deps = ["klaw"]`, `[js]`):**
  - Port `models/{moq,ring,semaphore}.rt` (preserving `// site:start..// site:end` markers for `site/build.py` with clean `async fn` tasks in `semaphore.rt`), `catalog.rt`, `driver.rt` (`MAX_STATES = 500_000`, `MAX_HISTORIES = 50_000`), and `trace.rt` (JSON serialization + field diffs), exporting `list_models() -> String` and `run_model(request: &str) -> String`.
  - Port `tests/site_graph.rs`'s `job_cancel` static fallback graph JSON export into `rattle/klaw_playground/` (or `rattle/klaw_examples/`).
  - Return structured error JSON for expected failures (`#![never_panics]` eliminates model/engine panics; `worker.js` retains its trap/respawn fallback if an unexpected WASM trap/OOM occurs).
- **3. Wire `snek js` into `site/` and delete `site/wasm/` (`site/worker.js`, `site/build.py`, `quest.toml`, `justfile`, `.github/scripts/manifests.py`, `CONTRIBUTING.md`):**
  - Update `site/worker.js` to load the `snek js` bundle (`index.mjs`/`index.wasm`/`shared.mjs`), measure `elapsed_ms = Math.round(performance.now() - t0)` in JS around `run_model`, and free linear handles cleanly via `api.arena(...)` / `[Symbol.dispose]()`.
  - Update `site/build.py` to build `rattle/klaw_playground/` via `snek js` instead of `cargo rustc --target wasm32-unknown-unknown`, keeping the `< 500 KiB` budget and zero-host-path assertion intact.
  - Delete `site/wasm/` (all 12 `.rs` files, `Cargo.toml`, `Cargo.lock`), remove `/site/wasm` from `.github/dependabot.yml:37`, and remove `site/wasm` exclusions/checks from root `Cargo.toml`, `quest.toml`, `justfile`, and `.github/scripts/manifests.py`.
- **4. Verification:**
  - Run `just site-check`, `just site-browser-check` (Playwright headless Chromium verifying every buggy/fixed model, panic/trap recovery, JS-disabled fallback, layout, and exact byte readback), `just fix`, and `nix develop --command quest gate just ci`.

## Waiting

- Maintainer: `site/build.py:96-119` currently renders `// site:start..// site:end` from `site/wasm/src/models/{moq,ring,semaphore}.rs` directly as the public Rust code snippets on `klaw.kixel.me`; deleting `site/wasm/` and pointing `site/build.py` at `.rt` files would either display Rattle syntax as Rust on the crates.io crate's homepage or sever the displayed-code == compiled-playground link. How should `klaw.kixel.me` handle homepage snippets once `rattle#11` and `snek#950` land?
  - Keep verified Rust snippets (compiled and checked by `cargo test` in `examples/` or `tests/`) for the crates.io homepage while running the equivalent `rattle/klaw_playground/` models via `snek js` (Recommended) - preserves valid Rust examples for crates.io users while retiring `site/wasm/` onto `snek js`
  - Display Rattle snippets on `klaw.kixel.me` directly from `rattle/klaw_playground/` - keeps single-source-of-truth playground snippets, but changes the homepage from Rust to Rattle
  - Keep `site/wasm/` in Rust as a consumer-side `wasm32` contract test (dropping this quest) - matches PR `#306`'s decision to keep consumer-facing Rust suites, but keeps maintaining a 12-file Rust WASM crate
- kixel-ai/rattle: unblock 32-bit `core`/`alloc`/`std` proofs ([kixel-ai/rattle#11](https://github.com/kixel-ai/rattle/issues/11)) and adopt them in `snek` (`quest/m21/adopt-32bit-stdlib-proofs.md`); verify `gh issue view 11 --repo kixel-ai/rattle --json state` is `CLOSED` and `snek` has adopted the 32-bit stdlib bundle
- kixel-ai/snek: lower Rattle `Coroutine` (`async fn`) MIR in `rattle-ir` and `mir2llvm` ([kixel-ai/snek#950](https://github.com/kixel-ai/snek/issues/950)) so `semaphore`'s `async fn` tasks compile under `snek js`; verify `gh issue view 950 --repo kixel-ai/snek --json state` is `CLOSED`

## Required

- [rattle-klaw-history-and-async-tasks.md](/quest/m10/rattle-klaw-history-and-async-tasks.md) - provides native-Rattle `History` and `Tasks` used by `semaphore`
