# [M] Add animated "How it works" section to klaw.kixel.me

## Goal

A visitor new to model checking can see what they would write and what klaw returns, from one example whose code, graph and trace CI keeps in sync, on phones, with reduced motion and without JavaScript.

## Plan

Settled design choices:

- **Animated static-first section**: ✅ Add one CI-checked cancel-vs-complete `Machine` + `Explore` example that generates the compiling code, static state graph, state counts, and shortest failing/passing traces into the built page, with progressive-enhancement BFS animation layered on top (rejected: static-only section; closing [#56](https://github.com/kixel-ai/klaw/issues/56)).
- **Generate at site-build time (no checked-in build output)**: ✅ Have `site/build.py` invoke the real example (`cargo run --locked --quiet --example job_cancel -- --json`) and extract its marked Rust snippet directly into `.tmp/klaw-site/index.html`, matching `site/build.py`'s generated `crab.svg` and `CONTRIBUTING.md`'s rule against committed build output (rejected: committing generated JSON/SVG under `site/` and diffing it in CI).
- **Section placement & anchors**: ✅ Insert `<section class="wrap" id="how">` ("How it works") between `.hero` and "Why klaw", rename "Why klaw" from `id="how"` to `id="why"` (`site/index.html:53`), update `<nav>` links (`#how`, `#why`, `#benchmarks`), and replace `site/style.css:145`'s brittle `nav a:nth-child(-n+2)` mobile-hide selector with `nav a[href^="#"]`.
- **Short and visual**: PR #51 dropped the earlier MoQ code-and-trace wall (#28) and PR #52 removed the visible hero prompt to keep the page uncluttered. Fit the example, graph, and trace cleanly on one screen with minimal prose, matching `site/style.css`'s dark palette (`--bg`, `--text`, `--dim`, `--line`, `--orange`, `--mint`, plus an accessible error red for the broken state/path).

Implementation:

1. **Add `examples/job_cancel.rs` (zero new dependencies)**:
   - Use `Machine` + `Explore` (`klaw::checker`), not `klaw::history` (which never merges equivalent histories; `examples/history.rs:8-12`).
   - Model a tiny cancel-vs-complete `Job<const FIXED: bool>` (`Clone`, `Debug`, `PartialEq`, `Eq`, `Hash`) with four booleans — `running`, `completed`, `cancel_req`, `canceled` — starting from `(false, false, false, false)` for both broken (`FIXED = false`) and fixed (`FIXED = true`) runs under the same bounds.
   - Show the core methods concisely:
     - `Explore::events`: `[Start, RequestCancel, ConfirmCancel, Complete]`.
     - `Machine::step`: `Start` (`!running && !completed && !canceled` -> `running = true`), `RequestCancel` (`!cancel_req` -> `cancel_req = true`), `ConfirmCancel` (`cancel_req && !canceled && !completed` -> `canceled = true`), `Complete` (`running` -> `running = false`, and broken unconditionally sets `completed = true` while fixed guards it with `if !self.canceled`).
     - `Machine::invariant`: rejects `completed && canceled` with `Err("CompletedAfterCancel")`.
     - `Explore::quiet`: accepts settled terminal states (`!running && (completed || canceled)`), rejecting anything else with `Err("Deadlock")` so the fixed run passes without deadlocking.
   - Resulting graph (small enough to draw every state and edge):
     - **Broken (`FIXED = false`)**: 9 distinct states across depths 0–4 (`[1, 2, 3, 2, 1]`), 2 diamond joins (`Start, RequestCancel` and `RequestCancel, Start` merge into `running + cancel_req`; `Start, Complete, RequestCancel` and `Start, RequestCancel, Complete` merge into `completed + cancel_req`), shortest failing trace of 4 steps (`Start -> RequestCancel -> ConfirmCancel -> Complete`) breaking `CompletedAfterCancel`.
     - **Fixed (`FIXED = true`)**: 8 distinct states across depths 0–3 (`[1, 2, 3, 2]`), 10 generated transitions, 2 quiet states, 3 joining edges (the previously failing `Complete` from `running + canceled` aborts into the existing `canceled` terminal state), 0 violations.
   - Run `klaw::checker(...).audit().exact().check()` on both variants, asserting the broken `Violation` (`rule == "CompletedAfterCancel"`, exact shortest trace, and `trace.replay()` reaching the failing state) and fixed `Stats` (`distinct`, `generated`, `depth`, `quiet`).
   - Add a small BFS graph exporter over the same `Explore` impl for `--json` output (emitting nodes with BFS depths, edges with `joins: bool`, state/step counts, and shortest failing trace for both runs) and assert its counts and shortest trace match `klaw::checker`'s real `Stats` and `Violation` so the drawn graph cannot diverge from `klaw` semantics. Delimit the displayed code snippet with explicit marker comments so `site/build.py` extracts compiling code directly from `examples/job_cancel.rs`.
2. **Generate static section in `site/build.py`**:
   - Run `cargo run --locked --quiet --example job_cancel -- --json` using Python stdlib only, extract the marked Rust snippet from `examples/job_cancel.rs`, and fail loud if markers or expected JSON fields are missing.
   - Inject into `.tmp/klaw-site/index.html` (failing loud on missing placeholders):
     - The compiling Rust snippet highlighting the 1-line broken-vs-fixed difference in `step`.
     - A top-to-bottom BFS SVG state graph (max width 3 nodes, scaling cleanly via `viewBox` on both desktop two-column layout and 360 px phones) showing every level, joining edges, the red failing state, and the highlighted shortest failing path by default.
     - The shortest failing trace, state/step counts, and the fixed-run passing summary so both broken and fixed outcomes are readable without JavaScript.
     - A compact inline `<script type="application/json">` payload and `data-*` hooks on SVG nodes/edges/trace steps for the animation layer. If adding any new static file under `site/` rather than extending `site/site.js`, add it to `site/build.py`'s explicit copy list.
   - State the bounds limit plainly in 1–2 short sentences (covers every order of the listed events for this single-job model, not larger sizes, omitted events, or Rust thread timing), plus one compact line noting that klaw also checks deadlocks (`quiet`), liveness under fairness (`live`), and async futures (`klaw::history` + `klaw::tasks::Tasks`).
3. **Layer progressive-enhancement BFS animation (`site/site.js` & `site/style.css`)**:
   - Keep interactive controls (`Broken` / `Fixed` toggle and `Replay`) hidden in static HTML (`hidden`) and reveal them only when JS runs.
   - Respect `prefers-reduced-motion: reduce`: never auto-play animation; show the completed static graph and trace immediately while keeping manual `Broken` / `Fixed` switching instantaneous.
   - With motion enabled (`prefers-reduced-motion: no-preference`), animate when scrolled into view (`IntersectionObserver`) or on `Replay` / mode switch: grow the BFS level by level, highlight joining edges merging into already-visited states, turn the failing state red with the shortest path and trace highlighted in Broken mode, and turn the graph and verdict green (`--mint`) in Fixed mode.
   - Keep responsive rules aligned with `site/style.css`'s `<= 900px` and `<= 590px` breakpoints: stack code and graph vertically on phones with legible SVG labels and no horizontal page overflow.
4. **Wire CI in `quest.toml`**:
   - Add `cargo run --locked --example job_cancel` to `[tests.test]`.
   - Expand `[tests.site]`'s `paths` to `["site/", "assets/klaw.svg", "justfile", "examples/job_cancel.rs", "src/", "Cargo.toml", "Cargo.lock", ".cargo/"]` and add `caches = ["mbx"]` so `just site` shares the warm Cargo build cache and any example or site drift fails CI.
5. **Verify on the real surface & deploy ordering**:
   - Run `just ci` and confirm both `[tests.test]` and `[tests.site]` pass (and that breaking an example assertion or snippet marker fails CI).
   - Serve `.tmp/klaw-site` locally and verify in a real browser across desktop and phone viewports with JS enabled (animation, `Broken`/`Fixed`, `Replay`), JS disabled (static graph, trace, code, bounds, no broken controls), and `prefers-reduced-motion: reduce` (no auto-play, static graph + instant toggle).
   - Deployment to `klaw.kixel.me` is manual via `just deploy-site` (no deploy workflow exists under `.github/workflows/`). Update [Try and share klaw.kixel.me](/quest/m1/try-site.md) in the implementation PR when deleting this quest so the maintainer runs `just deploy-site` before sharing the updated page (no duplicate try-and-share issue needed since `try-site.md` already owns it).

Public API: none (`examples/` and `site/` only; zero changes to `src/`, `Cargo.toml` dependencies, or `moq-dev/moq`). Wire: none.

## Closes

- [#56](https://github.com/kixel-ai/klaw/issues/56)

## Related

- [Try and share klaw.kixel.me](/quest/m1/try-site.md) - shares the live site once `just deploy-site` publishes this section
