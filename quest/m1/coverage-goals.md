# [M] Add single-pass named .cover() goals with shortest witnesses

## Goal

Allow both `Checker` and `Histories` to register named reachability goals via `.cover(name, pred)` checked during a single safety or liveness search, returning the shortest witness for every goal on pass and failing loudly with an `Uncovered` error naming all missing goals when a complete search misses any of them.

## Plan

Decided 2026-12-12 (maintainer, `/quest-plan`):
- ✅ Builder `.cover(name, pred)` that fails loudly on any unreached goal and returns reached witnesses (rejected: non-failing coverage report; trait method on `Explore`/`History`).
- ✅ Prioritize the best long-term 0.5.0 API (breaking change allowed): unify errors into `klaw::Error<M>` (adding `Error::Uncovered`) and `klaw::history::Error<E>` (`Broken` | `Uncovered`), keep `Stats: Copy` for plain `check()`, and use typestate on `.cover()` so covered `check()`/`live()` returns `Result<Coverage<...>, Error>` containing `stats` and shortest witnesses (rejected: a separate `CoverError` enum; making `Stats` generic).

Implementation:
- **Public API (`src/lib.rs`, `src/history.rs`):**
  - Keep plain `checker(m).check()` → `Result<Stats, Error<M>>` and plain `history(m, d).check()` → `Result<Stats, history::Error<E>>` (replacing `Result<Stats, Broken<E>>` with a `#[non_exhaustive]` `history::Error<E>` enum implementing `Display` and `std::error::Error`, mirroring `klaw::Error<M>`).
  - Add `.cover(name: &'static str, pred)` builder chaining on `Checker` (composing with `.exact()`, `.canonical()`, `.threads()`/`parallel()`, `.max_states()`, `.max_depth()`, and `.live()`) and `Histories` (`pred: Fn(&H, &H::Observation) -> bool`). Panic loudly on duplicate goal names at registration so silent shadowing is unrepresentable.
  - Covered searches return `Result<Coverage<Trace<M>>, Error<M>>` on `Checker` and `Result<Coverage<Vec<E>>, history::Error<E>>` on `Histories`, where `Coverage<W>` holds `pub stats: Stats`, `pub witnesses: Vec<Witness<W>>` (in registration order), and a lookup helper (`witness(&str) -> Option<&W>`).
  - Add `Error::Uncovered(Uncovered<W>)` to `klaw::Error<M>` and `history::Error<E>`, carrying `stats: Stats`, `missing: Vec<&'static str>`, and `reached: Vec<Witness<W>>`, with clear `Display` output listing missing goals and stats.
- **Exact semantics & performance:**
  - Rule violations (`Violation`/`Broken`) and search bounds (`Exceeded`) take precedence over `Uncovered`: stop at the broken rule or bound as today, and only evaluate `Uncovered` once a complete search finishes with no rule broken.
  - Every witness is a shortest path (minimum steps/events) to a state/history satisfying its goal, with deterministic tie-breaking by offer order across both serial and parallel runs.
  - Plain searches with no `.cover()` goals keep zero overhead. For `Histories`, capture `path.clone()` immediately on the first hit at the shortest depth. For `Checker::check`, record only each goal's minimum hit depth during the parentless first pass (serial or parallel) and reconstruct all shortest witness traces deterministically in one bounded serial replay pass up to the deepest first-hit level (`live()` reuses its existing `Vec<Node>` parent graph directly).
- Prove shortest witnesses, deterministic tie-breaking, precedence (`Violation`/`Broken` and `Exceeded` over `Uncovered`), serial/parallel/canonical/exact parity, and witness replay against the independent oracle in `src/oracle.rs` and `src/history/test.rs`.
