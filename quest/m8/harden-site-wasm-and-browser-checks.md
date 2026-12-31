# [S] Fix WASM JS unsigned pointer coercion and harden browser verification

## Goal

Fix signed `i32` WASM pointer handling in `site/worker.js`, guard empty-witness indexing in `site/site.js`, and close the exception-shadowing, cache-busting, static-fallback, and panic-path blind spots in `site/verify_browser.py`.

## Plan

- **Fix WASM JS ABI & empty-witness guard (`site/worker.js`, `site/site.js`):**
  - Coerce WASM `i32` pointer/length values with `>>> 0` in `site/worker.js:8` (`klaw_panic`) and `site/worker.js:25-26` (`give`), matching `take()`'s unsigned conversion.
  - Guard `trace.witnesses[0]` in `site/site.js:137` so a passing model with zero witnesses cannot throw `TypeError`.
- **Harden `site/verify_browser.py`:**
  - Alias Playwright's `TimeoutError` (`TimeoutError as PlaywrightTimeoutError`) at line 33 so `fetch()` (`line 111`) catches `builtins.TimeoutError` cleanly instead of escaping uncaught, **and** update `wait_for` (`site/verify_browser.py:152-156`) to catch `PlaywrightTimeoutError` so Playwright timeouts still report cleanly instead of escaping with a raw traceback.
  - Attach `route_request`, `requestfailed`, `console`, and `pageerror` listeners in `javascript_disabled_check` (`lines 274-305`) so broken or external assets on the static fallback fail loudly.
  - Verify `index.html`, `site.js`, `worker.js`, and `klaw_playground.wasm` in `fetch_artifacts` (with `?klaw_deploy=...` on live deploy checks) and load the cache-busted page/assets in `browser_check`, ensuring post-deploy verification cannot pass against stale edge HTML/WASM.
  - Ensure `vs-tlc-dark.svg` (`site/index.html:146`, `loading="lazy"`) is scrolled into view or verified during `browser_check`.
  - Exercise a real WASM panic end-to-end in `browser_check` (e.g., sending a malformed request to trigger `klaw_panic` -> `failed()` -> `close()` -> worker respawn) in addition to or instead of synthetic `worker.onerror({message: 'forced stop'})`.
- **Verification:** Run `nix develop --command quest gate just site-check`, `just site-browser-check`, and `nix develop --command quest gate just ci`.

## Related

- [/quest/m8/harden-miri-tsan-and-memory-budgets.md](/quest/m8/harden-miri-tsan-and-memory-budgets.md) - adds Miri verification for `site/wasm/src/buffer.rs`
