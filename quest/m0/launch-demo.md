# [S] Lead site and README with MoQ's 3-step bug and tighten benchmark copy

## Goal

Update [README.md](/README.md) and [site/index.html](/site/index.html) (plus `site/style.css` if needed) to lead with a concrete static 3-step counterexample caught against real MoQ production code (`StartOutsideSpans`), move the TLC benchmark below it, and tighten the benchmark headline so it claims matching state counts rather than equivalent graphs.

Non-goals: building an interactive JavaScript replay widget, re-running benchmarks, or fixing MoQ's producer bug here (tracked in `moq-dev/moq`'s `quest/0.22.0/group-span-overlap.md`).

## Plan

Decided 2026-12-12 (maintainer, `/quest-plan`):
- ✅ Static 3-step MoQ `StartOutsideSpans` counterexample on site and README (rejected: interactive JS replay widget; keeping the abstract lead).

Implementation:
- Verify the exact 3-step counterexample from [bench/history-baseline/README.md](/bench/history-baseline/README.md) (`Append(1)` → `Append(2)` → `Finish(0, 3)` breaking `StartOutsideSpans`) and present it clearly above the fold / near the top of `README.md` and `site/index.html`, with a minimal readable sketch showing how `klaw` calls the production Rust directly and returns the shortest trace.
- State the current status of the MoQ bug accurately (do not claim a fix landed unless verified on `moq-dev/moq`'s `main`).
- Keep the TLC benchmark section further down the page and tighten `"100x faster than TLC, same results"` to reflect matching state counts (e.g. `"matching state count"`) while keeping the existing JVM-startup and 128-bit fingerprint methodology note prominent.
- Run `just site` and `quest check` to verify the built site and links.
