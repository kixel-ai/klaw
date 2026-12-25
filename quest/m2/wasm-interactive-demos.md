# [L] Build live WASM interactive demos on klaw.kixel.me

## Goal

Compile the real `klaw` engine to `wasm32-unknown-unknown`, gate WASM compilation in CI and `docs.rs`, and upgrade `https://klaw.kixel.me/` with a zero-install Web Worker interactive lab running real `klaw` safety, fairness-lasso, async-`Tasks`, and browser-scale speed demos live in the visitor's tab with zero server cost.

Non-goals: adding WASM or JS dependencies to the published `klaw` crate; publishing an npm package (if ever published later, it must use a scoped name such as `@kixel/klaw-wasm` because `klaw` on npm is an unrelated package); building an arbitrary online Rust compiler.

## Plan

Settled design choices:

- **Zero dependencies added to `klaw`**: ✅ Keep the `wasm-bindgen` wrapper in an isolated crate under `site/wasm/` excluded from the published `klaw` crate tarball (`Cargo.toml` `include`), linking `klaw = { path = "../.." }` with zero new dependencies in root `Cargo.toml` (rejected: adding optional `wasm-bindgen` features to `klaw`, which bloats the core crate).
- **Web Worker execution + static fallback**: ✅ Run all live `klaw` WASM checks inside a Web Worker so larger models (`41k`–`296k` states) never freeze browser rendering, while preserving the existing server-free static pre-rendered SVG/HTML fallback when JS or WASM is disabled (rejected: running WASM on the UI main thread or requiring JS to render the page).
- **CI-verified `wasm32-unknown-unknown` before `docs.rs` target listing**: ✅ Audit 32-bit `usize` shifts/arithmetic in `src/` (especially `src/matching/quotient.rs`) and add `cargo check --locked --target wasm32-unknown-unknown` to `quest.toml` before adding `"wasm32-unknown-unknown"` to `[package.metadata.docs.rs]` `targets` (rejected: listing an untested target on `docs.rs`).

### Implementation

1. **`wasm32-unknown-unknown` soundness audit & CI gate (`src/`, `flake.nix`, `quest.toml`, `Cargo.toml`)**:
   - Audit `src/` for 32-bit `usize` assumptions (e.g., `1usize << slot_bits` and `Filter::position` in `src/matching/quotient.rs`) and verify single-threaded `Checker::check`, `live`, `properties`, `find`, `klaw::history`, `klaw::Tasks`, and `klaw::walk` never touch `std::thread::spawn` and use portable SipHash-1-3-128 (`src/hash.rs`).
   - Add `wasm32-unknown-unknown` target support to `flake.nix` / `rust-toolchain.toml` (only if lightweight; else wire via Nix/rustup in `flake.nix`) and add a `wasm-check` step running `cargo check --locked --target wasm32-unknown-unknown` in `quest.toml`.
   - Add `targets = ["x86_64-unknown-linux-gnu", "wasm32-unknown-unknown"]` to `[package.metadata.docs.rs]` in `Cargo.toml`.
2. **Isolated WASM wrapper crate (`site/wasm/`)**:
   - Create `site/wasm/Cargo.toml` (`publish = false`, own `[workspace]` and `Cargo.lock`) depending on `klaw = { path = "../.." }` and minimal `wasm-bindgen` + JSON output (zero bloated JS frameworks).
   - Export clean functions returning structured JSON for 4 live models executed directly by `klaw`:
     1. **Cancelable Job (Safety & Deadlock)**: toggles `fixed`, `override_quiet` (demonstrating default `"Deadlock"` catching an unhandled terminal state), and `jobs` (`1..=2`), returning live BFS graph nodes/edges, stats, and shortest trace.
     2. **Fairness Lasso Lab (`WF` vs `SF`)**: runs `klaw::checker(...).live(...)` on the retrying lossy-link model; toggles `Ack` fairness across `Unfair` / `Weak` / `Strong` (and overlapping fairness), returning either `Proved` stats or the live stem + infinite cycle lasso.
     3. **Async Future Cancel-Safety Lab (`klaw::Tasks`)**: compiles real Rust `async fn` semaphore futures to WASM and runs `klaw::history` + `klaw::Tasks`; toggles `forward_on_drop`, `waiters` (`2..=4`), and `max_cancels` (`0..=2`), returning per-step `TaskState` transitions (`Ready`/`Parked`/`Done`/`Cancelled`) and highlighting the shortest `LostWakeup` trace.
     4. **Browser Speed Meter (`SendCredit` / `ABP`)**: preset selector (`~1k`, `41,622`, `296,373` states) + Exact `Eq` vs 128-bit `.fingerprint()` toggle, returning live distinct states, generated steps, elapsed ms, and states/sec in the browser tab.
3. **Web Worker UI & site staging (`site/index.html`, `site/site.js`, `site/worker.js`, `site/style.css`, `site/build.py`)**:
   - Build `site/wasm/` in `site/build.py` (with release size optimization `opt-level = "s"` / `lto = true`, keeping the `.wasm` asset well under 500 KiB) and stage `.wasm` + JS glue + `worker.js` into `.tmp/klaw-site/`.
   - Upgrade `#how` in `site/index.html` into a 4-tab interactive lab driven by `worker.js` (progressive enhancement over the existing no-JS static SVG fallback for tab 1), rendering live graphs, lasso cycle highlights, per-task async timelines, and speed readouts cleanly on desktop and mobile.
   - Keep `just site` and `quest.toml` `[tests.site]` verifying the full site build cleanly.

### Verification

- Run `cargo check --locked --target wasm32-unknown-unknown` and unit tests covering all 4 exported demo runners in `site/wasm/`.
- Run `just site` and verify in a real headless/desktop browser (via local static server, zero console errors) that all 4 tabs run in the Web Worker, toggle between violation/lasso/pass states live, report real states/sec on the speed meter, and gracefully display the static fallback with JS disabled.
- Check staged `.wasm` size stays compact (`< 500 KiB`) and `cargo package --locked --list` still excludes `site/`.
- Run `just ci`.
- On merge, file a GitHub issue asking the maintainer to deploy (`just deploy-site`) and try the live WASM playground (per quest launch hygiene).

Public API: none (adds verified `wasm32-unknown-unknown` target support). Wire: none.

## Required

- [Clean up examples and cover full 0.7.0 API surface](/quest/m1/examples-full-api.md) - aligns the live WASM models with the cleaned `0.7.0` examples

## Related

- [Try and share klaw.kixel.me](/quest/m1/try-site.md) - deploys and exercises `klaw.kixel.me`
- [Ship CI-verified llms.txt, raw SKILL.md, and close cold-start agent pitfalls](/quest/m1/llms-txt-and-agent-docs.md) - also stages files on `klaw.kixel.me` via `site/build.py`
