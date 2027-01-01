# [S] Fix Refinement allocation/step, audit panic-path, concurrency, and llms.txt bugs

## Hosts

- linux - `just tsan` requires Linux
- x86_64 - `just tsan` requires Linux x86-64

## Goal

Fix the concrete engine, concurrency, and documentation bugs left behind by PRs #240, #251, #256, #258, #261, and #277 without breaking `0.10.x` public APIs: eliminate per-step `Vec` allocations, restore `spare` reuse, and fix failing-path `concrete.transition` panic attribution in `Refinement`, fix `Agreement::broken` duplicate event panic context, tighten `liveness/threads` lock scope and parallel overflow ordering, and correct `llms.txt`'s inverted keyed-history row.

## Plan

- Decided 2027-01-01 (maintainer, `/quest-plan`): ✅ **Bundle these small, verified core engine and doc fixes into one `m0` quest while preserving `0.10.x` public APIs** — each is a localized bug with a direct regression test and no breaking signature change (rejected: deferring the `Refinement` `Vec` allocation bug cemented in `tests/memory_budget.rs` or leaving `llms.txt`'s backwards table row live for consumers).
- **Fix `src/refine.rs` allocations, `spare` reuse, failing-path panic attribution, and rustdoc:**
  - Eliminate the per-step `Vec::new()` allocation in `Refinement::abstract_events` (e.g., reuse a scratch buffer via thread-local or stack/small reusable storage without changing public `Machine` signatures) and tighten `tests/memory_budget.rs`'s `refinement` allocation budget from `16,447` down to reflect the fixed allocation count.
  - In `Refinement::step`, reuse `cx`'s spare concrete state instead of creating a fresh `let mut spare = None` on every call so `Step::mutate` retains `clone_from` buffer reuse.
  - Keep `concrete.transition` called only once on valid steps (preserving `valid_steps_check_concrete_transition_and_invariant_once` and `0.10.x` `ViolationKind` behavior), and fix panic attribution on the failing `abstract_step` path so a panic in `concrete.transition` is attributed to `` `transition` `` rather than `` `step` ``.
  - Document in public rustdoc on `Refinement` and `refinement()` that `project` runs before `concrete.invariant()`.
- **Fix `src/audit/` panic context and gaps:**
  - In `Agreement::broken` (`src/audit/agreement.rs`), pass `|| edge.here(), Some(event)` to `guard` instead of `|| edge.reached(), Some(event)` so panic messages do not duplicate the failing event, and skip the `sampled.conflict` linear scan when `seen.get(next)` already matched with equal hash (matching `Agreement::target`).
  - Wrap `Fair::Class` `Hash`/`Eq` map/set operations inside `guard(...)` in `Promises::step` (`src/audit/determinism.rs`) so panics retain model path context.
- **Fix minor liveness/parallel hygiene:**
  - In `Writer::label` (`src/liveness/threads.rs`), drop the `lock(shared)` guard before updating worker-local `self.classes.add` so user `Clone`/`Hash`/`Eq` never run under the shared lock.
  - In `Run::pass` (`src/parallel.rs`), enforce `graph::admit` / `Record::LIMIT` before `u32::try_from(stats.distinct - 1)` so parallel liveness hits `graph::OVERFLOW` consistently with PR #277's serial behavior.
- **Fix `llms.txt` and `skills/klaw/SKILL.md` inaccuracies:**
  - Fix the inverted `llms.txt` builder-rules row (`history(..).key(snapshot)` before `.audit()` / `.assume_sound()` — clarify that calling a terminal without choosing `.audit()`, `.audit_merges()`, or `.assume_sound()` fails to compile, while `.audit().key(..).assume_sound()` / `.audit_merges()` panic at runtime in `0.10.x`).
  - Document `Histories::key` bounds (`Clone + Eq + Hash + Send + 'static`) and `RefinementStep`-beats-concrete-invariant precedence, and trim remaining verbatim duplication between `skills/klaw/SKILL.md` and `llms.txt` so `SKILL.md` links to `llms.txt` for the full builder/property reference.
- **Verification:** Add failing-first regression tests for every fix (Refinement panic blame & allocation budget, `Agreement::broken` panic path without duplicate event, `Fair::Class` audit panic context), and run `just fix`, `nix develop --command quest gate just ci`, `just miri`, `just tsan`, and `just site-check`.
