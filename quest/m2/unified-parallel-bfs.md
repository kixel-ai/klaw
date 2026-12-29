# [M] Unify parallel BFS and drop cross-thread tie-breaking parity

## Goal

Replace the split parallel safety/find exploration paths (`src/parallel.rs` and `src/parallel/record.rs`'s safety/`find`/witness code) with one single-pass parallel BFS engine that guarantees identical reachable state counts, exact shortest-depth safety counterexamples, and identical verdicts as single-threaded search—without paying for cross-thread tie-breaking identity (`Deal`/`Place`/`Offer`/`Count` turns and `part.places` sorting).

## Plan

- ✅ **Cross-thread determinism contract** (maintainer, 2026-12-28): Keep shortest-length & verdict soundness (identical distinct reachable set, shortest-depth safety traces, shortest-stem fair lassos, deterministic verdicts), and drop strict 1-thread tie-breaking identity and array-for-array `StateGraph` numbering (rejected: canonicalize tie-breaking only on failure/witness; keep strict 1-thread tie-breaking everywhere). `on_progress` and `.quotient()` already relaxed cross-thread count identity in `0.8.0`.
- Build one unified parallel BFS engine in `src/parallel.rs` over `Crew` with optional lightweight parent-link recording (`Node` or compact per-level parent tracking) and an extensible per-worker hook for edge recording so `/quest/m2/parallel-liveness-single-pass.md` can build directly on it.
- Evaluate `invariant()` immediately on state admission during `Expand` and handle `check`, `find*`, `cover*`, and witness replay without the 6-turn `Deal`/`Place`/`Offer`/`Count` barrier sort, `part.places` hash table, or triple-`Visited` `Again` panic-resume fallback.
- Handle the `max_states` boundary deterministically: on unbounded searches and levels that stay within `max_states`, workers admit states without cross-thread ordering; only when a level crosses `max_states` (where admitting a different subset of the boundary level could flip `Error::Violation` vs `Error::Exceeded`), fall back to deterministic single-threaded expansion for that boundary level (or deterministically select the admitted prefix) so bounded verdicts remain independent of thread timing. Add a regression test for a `max_states`-crossing level containing an invariant violation.
- On panic in a parallel worker, name a shortest-depth failing path cleanly (re-running the failing level or tracing from parent links) without requiring 1-thread's exact tie-break among equal-depth panics.
- Update rustdoc, `README.md`, `llms.txt`, `skills/klaw/SKILL.md`, and parallel tests (`src/parallel/test.rs`, `tests/integration/safety.rs`, `tests/integration/coverage.rs`, `tests/integration/progress.rs`, `tests/integration/panic.rs`) to assert exact state counts, verdicts, and shortest trace lengths rather than equal-length tie-break identity across thread counts.
- Keep `src/parallel/record.rs` scoped only to what `src/liveness/threads.rs` still calls until `/quest/m2/parallel-liveness-single-pass.md` deletes it (or delete any safety-only code immediately).
- Verify with `nix develop --command quest gate just ci`, `bench/compare` on `SendCreditLive`, `SendCreditStreams`, and `abp` (confirming no 8T safety regression and improved small-model scaling), and differential checks against the brute-force oracle (`src/oracle.rs`).

## Related

- [/quest/m2/parallel-liveness-single-pass.md](/quest/m2/parallel-liveness-single-pass.md) - adopts this unified parallel BFS core for liveness and deletes `src/parallel/record.rs`
- [/quest/m3/unified-report.md](/quest/m3/unified-report.md) - uses optional parent tracking when `.cover*()` goals are registered
