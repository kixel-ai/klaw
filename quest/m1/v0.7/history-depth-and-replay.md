# [M] Require History depth policy and pass &mut ReplayCx for mid-replay rules

## Goal

Eliminate silent shallow-depth `History::quiet` truncation by replacing `klaw::history(model, depth)` with `klaw::history(model)` requiring an explicit depth policy at compile time — `.max_depth(d)` (returning `Exceeded` if any branch is still extendable at `d`, proving every branch ran `quiet()`) or `.up_to(d)` (explicitly truncated bounded prefix search) — and pass `&mut ReplayCx` into `History::replay` so models report mid-replay rule violations directly instead of smuggling `broken: Option<&'static str>` inside `Observation`.

Non-goals: threaded history replay (tracked in `/quest/m1/history-parallel.md`); state matching / merging inside `History`.

## Plan

Settled design choices:

- **Depth policy type-state**: ✅ `klaw::history(model)` returns `Histories<H, Unbounded>` (or `NoDepth`), which does NOT offer `.check()`/`.find()` until the caller explicitly selects either `.max_depth(d)` (finite-tree completeness: errors with `Exceeded` if any history is still extendable at length `d`) or `.up_to(d)` (truncated prefix search up to length `d`, matching today's bounded semantics) (rejected: unbounded-by-default `.check()`, which risks accidental infinite loops on non-terminating history models).
- **Mid-replay rule reporting**: ✅ Pass `cx: &mut ReplayCx` (named `ReplayCx` rather than `Replay` to avoid colliding with the existing root-exported trace cursor `klaw::Replay<'a, M>`!) to `History::replay(&self, history: &[Self::Event], cx: &mut ReplayCx) -> Result<Self::Observation, Disabled>` with `cx.require(cond, rule)` and `cx.rule(res)` (ignored during `find()`, preserving `find()`'s ignore-rules semantics and deleting `broken: Option<&'static str>` fields across 7+ downstream models).

Implementation:

1. **Compile-time depth policy on `Histories` (`src/history.rs`)**:
   - Change `pub fn history<H: History>(model: H) -> Histories<H>` (dropping the positional `depth: usize` parameter).
   - Parameterize `Histories` by depth policy state (`D = Unset` vs `DepthPolicy` carrying `enum Limit { MaxDepth(usize), UpTo(usize) }`), exposing `.max_depth(self, d: usize)` and `.up_to(self, d: usize)` to transition into the runnable state where `.check()` and `.find()` are available.
   - Under `Limit::UpTo(d)`: keep exact existing bounded behavior (histories of length `d` are checked by `invariant`, never extended, never passed to `quiet()`).
   - Under `Limit::MaxDepth(d)`: after checking level `d`'s invariants, probe histories at length `d` for any accepted extension (just like `Checker::max_depth(d)`!):
     - If a history at length `d` has NO accepted extension, it IS quiet — run `History::quiet` and quiet goals on it!
     - If ANY history at length `d` has an accepted extension (length `d + 1`), report `Exceeded` (with `Bound::Depth(d)`, `stats`, `levels`, and the shortest `(d + 1)`-event history reaching past `d`) once every shorter/equal-depth rule at `<= d` has passed (matching `Checker::max_depth` precedence so a broken invariant or quiet rule at depth `<= d` still beats `Exceeded`!).
   - Add a `compile_fail` doctest proving `klaw::history(model).check()` does not compile until `.max_depth(d)` or `.up_to(d)` is chosen.
2. **`&mut ReplayCx` context on `History::replay` (`src/history.rs`, re-exported at root as `klaw::ReplayCx`)**:
   - Define `pub struct ReplayCx { check_rules: bool, broken: Option<&'static str> }` with `cx.rule(Result<(), &'static str>)` and `cx.require(bool, &'static str)` (distinct from `klaw::Replay<'a, M>`, which remains the trace cursor).
   - Change `History::replay(&self, history: &[Self::Event], cx: &mut ReplayCx) -> Result<Self::Observation, Disabled>`.
   - During `check()` (`check_rules = true`), if `replay` returns `Ok(obs)` with `cx.broken == Some(rule)`, report `rule` immediately (before `invariant`, preserving exact shortest-history order); if `replay` returns `Err(Disabled)`, panic if `cx.broken.is_some()` (matching refusal purity).
   - During `find()` (`check_rules = false`), `cx.rule` / `cx.require` is a no-op so `find()` still traverses past broken rules.
   - Under `.audit()`, verify repeated `replay` calls agree on `cx.broken` too.
3. **Update examples & tests (`examples/history.rs`, `examples/async_tasks.rs`, `src/history/test.rs`, `tests/audit.rs`, `tests/panic.rs`)**:
   - Update `examples/history.rs` to use `.up_to(6)` and `examples/async_tasks.rs` to use `.max_depth(9)` (proving every history terminated and ran `quiet()`!).
4. **Verify**:
   - Differential tests in `src/history/test.rs` comparing `.max_depth(d)` against a brute-force finite-tree oracle across random `Tiny` models: verifying `Exceeded` triggers iff a length `d + 1` history exists, `quiet()` runs on terminal length-`d` histories under `.max_depth(d)` (and NEVER under `.up_to(d)`), and broken rules at `<= d` take precedence over `Exceeded`.
   - Tests proving `cx.require` in `replay` reports the shortest violating history on `check()`, is ignored by `find()`, and is verified for determinism under `.audit()`.

Public API: breaking (`history(model)` drops `depth` arg and requires `.max_depth(d)` or `.up_to(d)`; `History::replay` takes `&mut ReplayCx`; `history::Error` gains `Exceeded` or integrates with unified `Error`). Wire: none.

## Related

- [Make coverage 1-pass with lazy witnesses and add cover_step](/quest/m1/v0.7/lazy-coverage.md) - touches `Histories` coverage methods
- [Box and unify Error/Violation and collapse internal search runner](/quest/m1/v0.7/error-and-runner.md) - unifies `history::Error` with `klaw::Error` (including `Exceeded`)
- [Revisit threaded history replay once MoQ's checks run long](/quest/m1/history-parallel.md) - future parallelization will observe the new `Limit` modes
