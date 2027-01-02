# [M] Rewrite site/wasm onto pure Rattle + snek js and delete site/wasm

## Hosts

- linux - runs `snek js` (`mir2llvm` → `wasm32-unknown-unknown` + `wasm-opt` + `snek-ts`), `just site-check`, and `just site-browser-check` (Playwright headless Chromium)

## Goal

Rewrite `site/wasm/` (all 12 `.rs` files: `moq`, `ring`, `semaphore`, `catalog`, `driver`, `trace`, `abi`, `buffer`) into a pure-Rattle crate (`rattle/klaw_playground/`, depending on `rattle/klaw/`) compiled directly to `wasm32` via `snek js`, switch `site/worker.js` and `site/build.py` onto the `snek js` bundle within the `< 500 KiB` size and zero-host-path budgets, and delete `site/wasm/` completely.

Non-goals: hand-desugaring the Rattle `semaphore` model into `impl Future` boilerplate (this quest waits on [`kixel-ai/snek#950`](https://github.com/kixel-ai/snek/issues/950) so the model runs real `async fn` tasks like the Rust snippet it stands for); adding arbitrary user-supplied playground code execution.

## Plan

- Decided 2027-01-01 (orchestrator, `/quest-plan`): ✅ **Measure `elapsed_ms` in JS `site/worker.js` around synchronous `run_model` calls with deterministic `MAX_STATES`/`MAX_HISTORIES` backstops (zero WASM host imports) and gate `site/wasm/` migration on 32-bit stdlib proofs (`kixel-ai/rattle#11`) plus `rattle-ir` `Coroutine` lowering (`kixel-ai/snek#950`)** — `site/wasm` only runs 6 static millisecond cases (`{moq, ring, semaphore} × {buggy, fixed}`), so inventing resumable chunked BFS across `Checker`/`liveness`/`Histories` solely to replace `env.klaw_now_ms` is unnecessary complexity, while a hand-desugared `semaphore` would no longer exercise the real coroutines its Rust snippet shows (rejected: adding resumable step-chunking solely for static models; replacing `async fn work` with manual `impl Future` boilerplate; blocking indefinitely on custom `snek js` host-clock imports).
- Decided 2027-01-02 (maintainer, `/quest-run`): ✅ **Keep verified Rust snippets on the `klaw.kixel.me` homepage and run equivalent `rattle/klaw_playground/` models in the playground** — the crate's users write Rust, so the homepage shows Rust that Cargo compiles and tests (rejected: showing Rattle snippets for a Rust crate; keeping `site/wasm/` in Rust by dropping this quest).
- **1. Time-boxed `snek js` feasibility & size check first:**
  - Verify `rattle/klaw` compiles cleanly for 32-bit `wasm32` under `snek js` (removing any remaining `#![targets("x86_64-linux")]` / 64-bit-only assumptions), including `History` + `Tasks` (`PinBoxDyn`, `Waker`, `Rc<RefCell<_>>`, `async fn` coroutines from [`kixel-ai/snek#950`](https://github.com/kixel-ai/snek/issues/950)) and keeping total optimized `.wasm` size strictly under `site/build.py`'s `500 KiB` budget (`MAX_WASM`).
  - If `snek js` exceeds `500 KiB` or surfaces an unfiled `wasm32` lowering blocker, stop and file the verified blocker on `kixel-ai/snek` rather than weakening `MAX_WASM` or splitting the playground back into Rust.
- **2. Port `site/wasm/` → `rattle/klaw_playground/` (`deps = ["klaw"]`, `[js]`):**
  - Port `models/{moq,ring,semaphore}.rt` (with clean `async fn` tasks in `semaphore.rt`), `catalog.rt`, `driver.rt` (`MAX_STATES = 500_000`, `MAX_HISTORIES = 50_000`), and `trace.rt` (JSON serialization + field diffs), exporting `list_models() -> String` and `run_model(request: &str) -> String`.
  - Keep `tests/site_graph.rs`'s `job_cancel` static graph export in Rust. It reads the displayed `examples/job_cancel.rs` and checks the graph against klaw, so the two cannot drift.
  - Move the displayed Rust `moq`, `ring` and `semaphore` models with their `// site:start..// site:end` markers into `tests/`, where `cargo test` runs the buggy and fixed variants and writes each verdict, state or history count and shortest trace as JSON, as `tests/site_graph.rs` does. Keep them out of `examples/`, which `cargo test` only builds and `site/build.py` copies into `llms-full.txt`.
  - In the `site` task, run each Rattle model through the staged `snek js` bundle and compare its result with that JSON, so the snippet and the playground cannot drift. Add the moved files to `tests.site.paths`.
  - Return structured error JSON for expected failures (`#![never_panics]` eliminates model/engine panics; `worker.js` retains its trap/respawn fallback if an unexpected WASM trap/OOM occurs).
- **3. Wire `snek js` into `site/` and delete `site/wasm/` (`site/worker.js`, `site/build.py`, `quest.toml`, `justfile`, `.github/scripts/manifests.py`, `CONTRIBUTING.md`):**
  - Update `site/worker.js` to load the `snek js` bundle (`index.mjs`/`index.wasm`/`shared.mjs`), measure `elapsed_ms = Math.round(performance.now() - t0)` in JS around `run_model`, and free linear handles cleanly via `api.arena(...)` / `[Symbol.dispose]()`.
  - Update `site/build.py` to build `rattle/klaw_playground/` via `snek js` instead of `cargo rustc --target wasm32-unknown-unknown`, rendering the homepage snippets from the tested Rust models, and keeping the `< 500 KiB` budget and zero-host-path assertion intact.
  - Delete `site/wasm/` (all 12 `.rs` files, `Cargo.toml`, `Cargo.lock`), remove `/site/wasm` from `.github/dependabot.yml:37`, and remove `site/wasm` exclusions/checks from root `Cargo.toml`, `quest.toml`, `justfile`, and `.github/scripts/manifests.py`.
  - Say beside each playground model (`site/index.html`, `site/site.js`) that the browser runs an equivalent Rattle model, and link its source. Never imply that the run checked the Rust file on screen.
- **4. Verification:**
  - Run `just site-check`, `just site-browser-check` (Playwright headless Chromium verifying every buggy/fixed model, panic/trap recovery, JS-disabled fallback, layout, and exact byte readback), `just fix`, and `nix develop --command quest gate just ci`.

## Waiting

- kixel-ai/rattle: unblock 32-bit `core`/`alloc`/`std` proofs ([kixel-ai/rattle#11](https://github.com/kixel-ai/rattle/issues/11)) and adopt them in `snek` (`quest/m21/adopt-32bit-stdlib-proofs.md`); verify `gh issue view 11 --repo kixel-ai/rattle --json state` is `CLOSED` and `snek` has adopted the 32-bit stdlib bundle
- kixel-ai/snek: lower Rattle `Coroutine` (`async fn`) MIR in `rattle-ir` and `mir2llvm` ([kixel-ai/snek#950](https://github.com/kixel-ai/snek/issues/950)) so `semaphore`'s `async fn` tasks compile under `snek js`; verify `gh issue view 950 --repo kixel-ai/snek --json state` is `CLOSED`

## Required

- [rattle-klaw-history-and-async-tasks.md](/quest/m10/rattle-klaw-history-and-async-tasks.md) - provides native-Rattle `History` and `Tasks` used by `semaphore`
