# [S] Overhaul README first screen, positioning matrix, and structured rustdoc

## Goal

Make the first 30 seconds of `README.md` and `docs.rs/klaw/` immediately prove what `klaw` does, show a runnable Rust model with its shortest counterexample output, position `klaw` honestly against `stateright`, `TLC`/`TLA+`/`Quint`, `proptest`, `loom`/`shuttle`/`turmoil`, and `kani`, and eliminate broken relative links across repo docs.

Non-goals: re-running head-to-head benchmarks or regenerating charts (owned by `/quest/m1/benchmark-refresh-v07.md`); authoring `llms.txt` or `SKILL.md` gotcha docs (owned by `/quest/m1/llms-txt-and-agent-docs.md`).

## Plan

Settled design choices:

- **Run after `0.7.0` release PR**: ✅ Require `/quest/m1/v0.7/README.md` so this lands cleanly on top of PR #85's `README.md` and `src/lib.rs` edits without merge conflicts and reflects the final shipped `0.7.0` API (rejected: racing PR #85 on the same files).
- **Show code and counterexample output directly in `README.md`**: ✅ Place `cargo add --dev klaw` (noting zero feature flags and MSRV `1.88+`) plus a minimal `Machine` and its exact printed shortest counterexample trace right near the top of `README.md`, alongside a link to the interactive visualization on `https://klaw.kixel.me/#how` (rejected: keeping `README.md` code-free with only abstract bullets).

### Implementation

1. **README first screen & capability overview (`README.md`)**:
   - Add a crisp install & quick-start snippet (`cargo add --dev klaw`, zero feature flags, MSRV `1.88`) showing a minimal `Machine` (e.g., the cancelable job or bounded counter) and the exact formatted counterexample trace `klaw` prints on failure.
   - Link directly to `https://klaw.kixel.me/#how` and all standalone examples in `examples/`.
   - Expand the capability summary table so every `0.7.0` capability is visible at a glance: safety & deadlocks (`Machine`, `quiet`), witness coverage (`.cover()`, `.cover_step()`), Fair-free graph properties (`.properties()`: `recoverable`, `eventually_within`, `once`, `historically`, `since`), liveness under weak/strong/overlapping fairness (`Fair`, `.live()`), state-space reduction (`.canonical()`, `.quotient()`, `.fingerprint()`), multi-core search (`.parallel()`, `.threads()`), contract auditing (`.audit()`), panic-to-shortest-trace blame, fixed-schedule testing (`klaw::walk`), bounded histories (`klaw::history`), and real `Future` checking (`klaw::Tasks`).
2. **Developer positioning matrix (`README.md`)**:
   - Add a concise, factual comparison section/table contrasting `klaw` with:
     - **`stateright`**: exact `Eq` by default vs 64-bit hash-only visited set, weak/strong fairness liveness + Fair-free temporal/recoverability properties, `History` + `Tasks` for non-`Clone` code and real futures, `.audit()` contract checks, single minimal dependency (`hashbrown`), linking to `bench/compare/README.md`.
     - **`TLC` / `TLA+` / `Quint`**: checks shipped Rust functions directly in `cargo test` instead of a drifting spec language, with orders-of-magnitude less memory and time.
     - **`proptest` / fuzzing**: exhaustive shortest-trace BFS + deadlocks + liveness vs randomized sampling.
     - **`loom` / `shuttle` / `turmoil`**: complementary exhaustive event and `Future` poll/cancel interleaving without replacing async runtimes or atomic types.
     - **`kani` / `miri` / `verus`**: explicit-state protocol/liveness checking over arbitrary Rust collections without SMT blowup or proof annotations.
3. **Structured crate-root rustdoc (`src/lib.rs`)**:
   - Break the crate-level doc wall in `src/lib.rs` into scannable markdown sections (`## Quick start`, `## Choosing a mode`, `## Rules, witnesses, and properties`, `## Scaling and reduction`, `## Soundness and auditing`) and document clearly which types are core API vs typestate markers (`Full`, `Parallel`, `Identity`, `Symmetry`, `Quotient`, `Graph`, `Liveness`) and how `klaw::Report` differs from `klaw::history::Report`.
4. **Fix broken root-relative links (`bench/history-baseline/README.md`)**:
   - Replace root-relative `/src/history.rs` and `/src/history/threads.rs` links with relative `../../src/...` links so they resolve in local viewers as well as on GitHub.

### Verification

- Verify the inline Rust snippet in `README.md` compiles and its shown counterexample output matches `klaw`'s actual `Display` output verbatim.
- Run `just ci` (including `cargo test --doc`, `RUSTDOCFLAGS="-D warnings" cargo doc --locked --no-deps`, and `just site`).

Public API: none. Wire: none.

## Required

- [Document, polish, and release klaw 0.7.0](/quest/m1/v0.7/README.md) - avoids conflicting with PR #85 on `README.md` and `src/lib.rs` and documents the final `0.7.0` surface

## Related

- [Ship CI-verified llms.txt, raw SKILL.md, and close cold-start agent pitfalls](/quest/m1/llms-txt-and-agent-docs.md) - adds `#[cfg(doctest)]` verification of `README.md` snippets
- [Refresh 0.7.0 head-to-head benchmarks and embed charts](/quest/m1/benchmark-refresh-v07.md) - updates the benchmark numbers and charts shown in `README.md`
