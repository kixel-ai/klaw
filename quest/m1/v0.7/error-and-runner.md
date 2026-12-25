# [M] Box and unify Error/Violation and collapse internal search runner

## Goal

Box cold `Error` payloads so `size_of::<Error<_>>() <= 16` bytes (eliminating `clippy::result_large_err` across downstream models and `tests/trace.rs`), unify `klaw::history::Error`/`Broken` into one `klaw::Error`/`Violation` hierarchy with human-readable `Debug` on all errors and typed `Counterexample` (`Trace` vs `Lasso`), and collapse `klaw`'s internal 6–8 argument search functions, `rules: bool` `unreachable!()` branches, 5 duplicated matching dispatch ladders, and drifted serial/parallel step loops into one shared `Runner`.

Non-goals: changing formatted trace text (elision at `HEAD = 16` / `TAIL = 48`), search counts, or BFS/lasso algorithms.

## Plan

Implementation:

1. **Boxed, unified `Error<P>` and `Violation<P>` (`src/lib.rs`, `src/history.rs`, `src/coverage.rs`)**:
   - Parameterize `Violation<P>` and `Exceeded<P>` by path type `P` (`Trace<M>` for `Checker`, `Vec<H::Event>` for `Histories`), matching `Coverage<W>` and `Uncovered<W>` which are already generic over path type.
   - Replace `Violation::cycle: Option<Vec<M::Event>>` with a typed `Counterexample<P, E>` (or `pub enum Path<M> { Trace(Trace<M>), Lasso { stem: Trace<M>, cycle: Vec<M::Event> } }` on machine violations, with convenience `trace()`, `cycle()`, `is_lasso()`, and `replay()` accessors so callers can match exhaustively without `Option` ambiguity).
   - Box cold `Error` payloads: `Error::Violation(Box<Violation<...>>)`, `Error::Exceeded(Box<Exceeded<...>>)`, `Error::Uncovered(Box<Uncovered<...>>)` (asserting `size_of::<Error<...>>() <= 24` — or `<= 16` via a single `Box<ErrorKind<...>>` — in a unit test!).
   - Delete `klaw::history::Error<E>` and `klaw::history::Broken<E>`: `Histories::check` returns `Result<..., klaw::Error<Vec<H::Event>>>` (with `Violation<Vec<H::Event>>`, `Exceeded<Vec<H::Event>>`, `Uncovered<Vec<H::Event>>`).
   - Implement custom `Debug` delegating to `Display` on `Violation<Vec<E>>`, `Exceeded<Vec<E>>`, `Unreached`, and `Uncovered<W>` so `.unwrap()` on both `Checker` and `Histories` prints human-readable traces instead of raw struct dumps.
   - Remove `#[expect(clippy::result_large_err)]` from `tests/trace.rs`.
2. **Collapse internal 6–8 arg functions & duplicated step loops (`src/lib.rs`, `src/parallel.rs`, `src/coverage.rs`, `src/liveness.rs`)**:
   - Introduce an internal `Run<'a, M, C>` (holding `&'a M`, `Bounds`, `&'a C`) and a typed `enum Mode` (`Check` vs `Find`) eliminating the 6–8 arg free functions (`explore` 8 args with `#[expect(clippy::too_many_arguments)]`, `search` 7 args, `replay` 7 args, `parallel::pass` 7 args, `check_parallel` 6 args) and all 6 `unreachable!()` branches (`src/lib.rs:1053,1205,1648`, `src/history.rs:229,314`, `src/coverage.rs:212`).
   - Replace the 5 duplicated `if self.exact { ...::<Exact> } else { ...::<Wide> }` ladders (`src/lib.rs:902,962,991,1029`, `src/liveness.rs:206`) with a single dispatch helper.
   - Unify the per-state step-expansion mechanics shared between serial `explore` (`src/lib.rs:1500-1628`) and `parallel::Shared::step` (`src/parallel.rs:272-330`) so refusal handling, transition checking, and bound checks cannot drift between serial and parallel paths.
3. **Verify**:
   - Compile-time / unit test asserting `size_of::<Error<Trace<[u64; 32]>>>() <= 16` (or `<= 24`, strictly below clippy's 128-byte threshold regardless of `size_of::<M>()`).
   - Tests verifying `format!("{err:?}") == err.to_string()` across every `Error` variant for both `Checker` and `Histories`, and preserving `tests/trace.rs` bounded memory and formatted elision assertions.
   - Full differential test suite (`check_replays_what_a_search_keeping_parents_reports`, `threads_report_what_one_thread_does`, liveness oracle, history brute-force oracle) passing unchanged.

Public API: breaking (boxes `Error` payloads; removes `history::Error` and `history::Broken` in favor of unified `klaw::Error` / `Violation`; types `Trace` vs `Lasso` counterexamples). Wire: none.

## Related

- [Unify Machine + Explore and replace &mut self + Output with lazy Step context](/quest/m1/v0.7/unified-machine-step.md) - both refactor the serial/parallel step loop
- [Require History depth policy and pass &mut ReplayCx for mid-replay rules](/quest/m1/v0.7/history-depth-and-replay.md) - `Histories::max_depth` produces `Error::Exceeded`
- [Make coverage 1-pass with lazy witnesses and add cover_step](/quest/m1/v0.7/lazy-coverage.md) - shares `Uncovered` and `Report`
