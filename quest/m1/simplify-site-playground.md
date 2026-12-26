# [M] Simplify the live playground on klaw.kixel.me

## Goal

Radically simplify the "How it works" section (`#how`) on `klaw.kixel.me` (`site/` and `site/wasm/`) so a first-time Rust developer immediately understands what `klaw` does and can flip one obvious `Buggy` / `Fixed` switch in seconds, matching the visual restraint of the rest of the landing page.

Remove the control, telemetry, and workbench clutter introduced in [#143](https://github.com/kixel-ai/klaw/pull/143):
- Zero per-model dropdown knobs (`Scale`, `Check`, `Delivery fairness`, `Matching`, `Participants`, `Crashes`, `Producers`, `Slots`, `Terms`, `Waiters`, `Cancellations`, `Spurious polls`) and zero conditional `when`/`shows` logic.
- Zero live telemetry HUD (`Distinct states`, `Transitions`, `States/sec`, `Depth`) or depth-growth bar chart (`.frontier`).
- Zero `Run` / `Stop` button, `"Your last runs"` history table (`.log`), or local `.klaw-trace.json` file upload / dropzone (`.foreign` mode).
- Zero `94vw` 4-column IDE breakout — keep `#how` inside `.wrap` as a clean, balanced 2-column layout.

Non-goals:
- Deploying to production `klaw.kixel.me` (tracked in `/quest/m1/try-site.md` via `just deploy-site` after merge).
- Changing `crates/klaw-trace`'s `klaw.trace.v1` JSON schema or regressing the standalone offline HTML viewer (`klaw trace view`).
- Removing the JS-disabled static `examples/job_cancel.rs` fallback (`.static` + `tests/site_graph.rs`) or changing the `#benchmarks` section.

## Plan

Maintainer feedback (2026-12-26, responding to the deployed 5-model playground from [#143](https://github.com/kixel-ai/klaw/pull/143)): *"it's way too complicated it needs to be simplified"*.

### Target design

1. **Three curated, zero-knob live models (`site/wasm/`)**
   - Keep three fast, distinct Rust-native models in `site/wasm/src/models/`, each with fixed parameters so every search finishes in milliseconds (<15 ms in WASM):
     - **`MoQ stream credit`** (`moq.rs`, exact state matching, safety check): Buggy breaks `WithinCredit` in 6 steps; Fixed checks all 208 states and produces witnesses (`every group arrives`, `a late STOP_SENDING`). Drop the `bench/compare/models/send_credit.rs` presets (`SendCreditLive`, `SendCreditStreams`), the `Scale`/`Check`/`Delivery fairness`/`Matching` knobs, and `Fair`/`all_delivered()` so the displayed snippet stays short and focused.
     - **`Lock-free ring`** (`ring.rs`, exact state matching, fixed 2 producers, 2 slots): Buggy breaks `SlotOverwritten` in 6 steps; Fixed checks all 704 states and produces its cover witnesses (`a compare-and-swap fails`, `the ring fills up`, `a push wraps around`, `every item is popped`). Drop the `Producers` and `Slots` knobs.
     - **`Async semaphore`** (`semaphore.rs`, exhaustive history search via `klaw::history` + `klaw::Tasks`, fixed 2 waiters, 1 cancellation, 0 spurious polls): real Rust `Future` + `Drop` cancel-safety model. Buggy breaks `LostWakeup` in 5 steps; Fixed checks all 985 histories and produces its witnesses (`every task finishes`, `a cancelled waiter passes its wakeup on`). Drop the `Waiters`, `Cancellations`, and `Spurious polls` knobs.
   - Delete `site/wasm/src/models/two_phase.rs` and `site/wasm/src/models/raft.rs` (and remove them from `site/wasm/src/models/mod.rs` and `catalog::MODELS`).
   - Simplify `site/wasm/src/catalog.rs` and `site/wasm/src/lib.rs`: delete `Knob`, `Choice`, `Shown`, and `when`; `Request::parse` accepts only `model=<id>&variant=buggy|fixed`; update the crate doc example in `site/wasm/src/lib.rs` so it does not cite the removed `check=safety` parameter.
   - Delete the unused `flow` functions and `.actors(...)`/`.with_flow(...)` calls in `site/wasm/src/models/moq.rs`, `ring.rs`, and `semaphore.rs`, along with the `"flow"` assertion in `site/wasm/src/test.rs`, so the WASM module does not build or serialize flow data nothing on the page renders.
   - Simplify `site/wasm/src/driver.rs`, `site/wasm/src/abi.rs`, and `site/worker.js`: keep `now_ms`, the 5-second safety timeout (`BUDGET_MS` in `site/site.js:77`, or move the constant into `site/worker.js` so `worker.js` does not rely on a dropped `budgetMs` field), and panic reporting, but drop per-depth `levels` streaming at 30 Hz (no frontier chart).
   - Remove the `// site:start make_room`, `// site:start leave`, `// site:fix`, and `// site:end` markers from `bench/compare/models/send_credit.rs`, delete the `#[path]` attributes and explanatory comment added for `site/wasm` (`bench/compare/models/send_credit.rs:22-23` and `bench/compare/models/send_credit/world.rs:384`, verifying via `bench-check`), update `bench/compare/README.md`, stop scanning `send_credit.rs` in `site/build.py`, and remove `"bench/compare/models/"` from `[tests.site].paths` in `quest.toml:140`.
   - Measure `klaw_playground.wasm` built without `--cfg klaw_without_audit` and re-evaluate `site/wasm/Cargo.toml`'s `[profile.dev]` (`opt-level = 1` comment citing 296,373 states) and `[profile.release]` (`opt-level = "s"` vs `"z"`). Because dropping `two_phase`, `raft`, `send_credit`, `fingerprint`, `quotient`, and `properties` monomorphizations removes the bulk of the module, remove the private `--cfg klaw_without_audit` build switch from `site/build.py`, `src/audit.rs`, and `Cargo.toml` once verified that the resulting WASM stays well under `MAX_WASM` (`500 KiB` in `site/build.py:243`).

2. **Minimal, two-column `#how` layout (`site/index.html`, `site/style.css`, `site/build.py`)**
   - Keep `#how` inside `.wrap` (delete `.stage`'s `94vw` / `92rem` breakout in `site/style.css:195`), using a balanced 2-column grid on desktop (matching `.demo`'s clean rhythm) and stacking cleanly below 900 px.
   - Replace the multi-row controls + HUD + log table (`site/index.html`) with:
     - One compact toolbar row: 3 quiet model pills on the left (`MoQ stream credit`, `Lock-free ring`, `Async semaphore`) and one prominent `Buggy` / `Fixed` segmented toggle on the right.
     - One short sentence below the toolbar explaining the example's rule (and keeping the 1-line red/mint bug-vs-fix caption on the code card).
     - **Left column (`.code`)**: the model's Rust source scrolled to the single highlighted `.fix` line (red when Buggy, mint when Fixed).
     - **Right column (`.result`)**: a focused, single-column live trace card (see step 3 below).
     - A concise 2-sentence `.method` footnote explaining bounded exhaustive checking, local in-browser WASM execution, and that klaw also checks liveness under weak and strong fairness.
   - Stop copying and loading `viewer.js` and `viewer.css` for the landing page (`site/build.py`, `site/index.html`), keeping `crates/klaw-trace/assets/viewer.js` and `viewer.css` functional for `klaw trace view` (updating stale site-specific comments in `viewer.css` if needed, while keeping `viewer.js`'s embedding API intact).
   - Keep the pre-rendered `.static` fallback (`examples/job_cancel.rs` + `tests/site_graph.rs`) working when JavaScript or WebAssembly is disabled or fails to load.

3. **Purpose-built inline trace & witness card (`site/site.js`, `site/style.css`)**
   - Render directly from the `klaw.trace.v1` JSON returned by `worker.js` using safe DOM text nodes (`textContent`, never `innerHTML`):
     - **Verdict header**: tone-colored badge + headline (`WithinCredit broken in 6 steps` in red for Buggy; `Every rule holds` in mint for Fixed) + compact right-aligned stats (`N states · 1 ms` or `208 states · 2 ms`, using the model's `unit`, `states` or `histories`).
     - **On violation (`Buggy`)**: show **all steps of the shortest counterexample immediately** (`0` through `N`) in a clean, read-only numbered vertical list inside a `.result` card capped to the same max-height/scroll rhythm as `.code` (so switching models/witnesses never causes page layout shift) — no media scrubber hiding the failing step behind step 0, and no click-to-expand full-state disclosure chrome. Each step shows its index, `step.event`, any `step.outputs` badge, and compact inline diffs from `step.diff` (formatting `klaw.trace.v1` structured values including `$type`/`$rest`/`$entries`/`$raw`, e.g. `credit: 1 → 0`, `groups[0].phase: Waiting → Streaming`) plus changed `step.tasks` badges for `Async semaphore` (omitting redundant `tasks[n]` field diffs where badges show the same change). On the final failing step, show **every** task's badge and highlight the failing step in red with the broken rule callout — on `LostWakeup`, this marks the stuck task still in `state === "parked"` in red even though it parked on an earlier step (because the semaphore's waiter queue retains the stuck task's waker, `orphaned` is `false` per `site/wasm/src/test.rs:172`; also mark `orphaned: true` if any trace has one).
     - **On pass (`Fixed`)**: show a one-line pass summary (`Checked all 208 states — every order satisfies the rules.`) followed by a compact `"Verified reachable"` section displaying the primary witness trace inline in the same clean step-list format, with compact switcher pills to view the model's other witnesses.
     - **On worker error / timeout**: display a concise inline error message and fall back cleanly if WASM fails before initial load (leaving `.static` visible).

### Verification

- Update `site/wasm/src/test.rs` to test the remaining models (buggy shortest step count, fixed exhaustive state/history count, witnesses, `klaw_trace::validate`, stop/cancel handling, request validation, and catalog JSON) and ensure native tests still run `.audit()` on every remaining model except buggy MoQ (whose unbounded credit intentionally skips audit per `site/wasm/src/models/moq.rs:272-275`).
- Run `just ci` (`quest test --tier gate --all`) and verify `site` and `bench-check` pass, `klaw_playground.wasm` is well under 500 KiB with zero host path leaks, and `cargo package --locked --list` still excludes `site/`.
- Visually inspect the staged site (`.tmp/klaw-site/`) in headless Chrome against a local HTTP server at desktop (`1440 px`) and mobile (`390 px`) widths with zero console errors:
  - Default load shows `MoQ stream credit` (`Buggy`) with the entire 6-step `WithinCredit` counterexample readable at a glance (no dropdowns, no HUD/bars, no run log, no file-upload footer, no 4-column overflow).
  - Clicking `Fixed` immediately shows `Every rule holds` (208 states) and clickable witness traces.
  - Switching between `MoQ stream credit`, `Lock-free ring`, and `Async semaphore` (`Buggy` and `Fixed`) works cleanly, highlights the stuck `parked` task on `Async semaphore`'s `LostWakeup` final step, and has no layout shift or horizontal clipping.
  - Disabling JavaScript (or blocking `klaw_playground.wasm`) keeps the `.static` `job_cancel` fallback visible and readable.

Public API: none (removing internal `--cfg klaw_without_audit` if WASM fits under 500 KiB removes only an undocumented build switch). Wire: none (`klaw.trace.v1` is unchanged).

### Settled decisions

- Decided 2026-12-26 (settled): ✅ Offer three curated, zero-knob live WASM models (`MoQ stream credit`, `Lock-free ring`, `Async semaphore`) inline in `#how` with 3 quiet model pills and one `Buggy` / `Fixed` toggle — preserves real in-browser execution across protocol state machines, lock-free concurrency, and real Rust `async` futures (`klaw::Tasks`) while deleting all dropdown knobs, scale presets, HUD/frontier chart, run log, file uploader, and 3-pane debugger chrome (rejected: single live model only, which hides `klaw::Tasks`; reverting to static-only `job_cancel` SVG on `/`).
- Decided 2026-12-26 (settled): ✅ Drop live liveness/fairness checking from the landing page, keeping safety invariants and async `Tasks` only and mentioning liveness under weak/strong fairness in the `.method` footnote — keeps all three examples short, zero-knob, and immediately intelligible without introducing WF/SF jargon or cycle rendering on the homepage (rejected: adding a fixed liveness/lasso example on `/`).
- Decided 2026-12-26 (settled): ✅ Render traces with a purpose-built, read-only single-column result card in `site/site.js` consuming `klaw.trace.v1` directly (deliberately reversing [#143](https://github.com/kixel-ai/klaw/pull/143)'s reuse of `viewer.js` on `/`) — shows the verdict and all 5–6 counterexample steps with inline diffs immediately on load without scrubber chrome or click-to-expand state disclosure, keeps `#how` inside `.wrap`, and drops `viewer.js`/`viewer.css` and unused `flow`/`actors` serialization from the landing page (rejected: adding a compact embedded mode to `crates/klaw-trace/assets/viewer.js`).
- Decided 2026-12-26 (settled): ✅ Remove the undocumented `--cfg klaw_without_audit` build switch (`site/build.py`, `src/audit.rs`, `Cargo.toml`) once verified that the 3-model WASM stays well under `MAX_WASM` (500 KiB) — deletes a private cfg hack from core `src/audit.rs` when the trimmed module already fits comfortably (rejected: keeping `--cfg klaw_without_audit` solely to shave extra bytes below the 500 KiB budget).

## Related

- [#144](https://github.com/kixel-ai/klaw/issues/144) - cross-browser trial and sharing of the live playground (closed by `quest/m1/try-site.md`)
- [Try and share klaw.kixel.me](/quest/m1/try-site.md) - waits on this simplification before re-deploying and sharing
