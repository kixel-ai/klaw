# [S] Fix audit() unbounded canonical loop and add bounded audit

## Goal

`Checker::audit()` enforces `max_depth` on every concrete state enqueue even under `.canonical()` (eliminating the depth-bound bypass on infinite concrete fibers), keeps `max_states` counting canonical keys so finite canonical audits are never silently truncated, and adds `Checker::audit_limit(n)` to cap concrete states audited before running an unbounded search so large models and infinite-fiber quotients can keep contract auditing permanently enabled in `cargo test`.

Non-goals: changing full `.audit()` semantics on finite models (including `max_states` counting canonical keys); altering search verdicts or traces; adding `Fair` or `Property` auditing (tracked separately in `v0.7`).

## Plan

Settled design choices:

- **Bounded audit API**: ✅ Fix `max_depth` concrete-state enforcement in `src/audit.rs` AND add `Checker::audit_limit(n: usize)` as the explicit concrete-state cap before running the real unbounded search, while keeping `max_states` counting canonical keys (rejected: fixing `audit.rs` bounds only without `.audit_limit(n)`; counting concrete states against `max_states`, which would silently truncate finite canonical audits like `Pool([0; 3]).canonical(sorted).max_states(10)` from 27 concrete states down to 10).

Implementation:

1. **Fix concrete-state `max_depth` bypass in `src/audit.rs`**:
   - In `Checker::validate` (`src/audit.rs:152-177`), `full(admitted.len())` currently runs only inside `if !admitted.contains(&id)`. When `C::REDUCED` is true and a new concrete state `next` maps to an already-admitted canonical key `id`, `max_depth` (`depth >= d`) is bypassed completely, hanging until OOM on quotients with infinite concrete fibers (such as monotonically advancing clocks clamped to a horizon).
   - Always check `self.bounds.depth.is_some_and(|d| depth >= d)` before enqueuing `next` in `validate`, regardless of whether `id` was already admitted.
   - Keep `self.bounds.states` counting admitted canonical keys (`admitted.len()` when `C::REDUCED`, `seen.len()` otherwise), preserving full concrete-fiber coverage on finite canonical models.
   - Enforce `audit_limit` (when configured via `.audit_limit(n)`) against `seen.len()` (total concrete states admitted into the audit queue), so infinite-fiber models and large CI models terminate within `n` concrete states.
   - Preserve exact canonical congruence checks (`Behavior` comparison in `representatives`) for every concrete state whose successors are fully evaluated; when `audit_limit` stops enqueuing new concrete states, record/compare `Behavior` only for concrete states whose successor set was evaluated, without false failures against unexpanded states.
2. **Add `Checker::audit_limit(self, max_concrete_states: usize) -> Self`**:
   - Replace `audit: bool` on `Checker` with a private `enum Audit { Off, Full, Limit(usize) }`, where `.audit()` sets `Audit::Full` and `.audit_limit(n)` sets `Audit::Limit(n)` (`0` audits nothing, matching `max_states(0)`).
   - Do not apply `audit_limit` to the real search that follows `validate()` — only `validate()` stops once `seen.len() == n`, so large CI models can run `.audit_limit(2_000).check()` and still prove the full unbounded state space.
   - Update `src/lib.rs` docstrings on `Checker::audit` and `Checker::audit_limit` to clarify that `max_depth` bounds every concrete state, `max_states` counts keys (so infinite-fiber canonical models need `max_depth` or `audit_limit`), and `audit_limit(n)` bounds total concrete states audited.
3. **Verify**:
   - Add regression tests in `tests/audit.rs` for an infinite-fiber canonical machine (e.g. `struct Clock(u64)` stepping `+= 1` with `.canonical(|c| c.0.min(2))`) proving `.max_depth(3).audit()` and `.audit_limit(10)` terminate cleanly and still catch broken contracts (nondeterminism, hash collisions, asymmetric canonical keys) within the audited prefix.
   - Add a regression test on a finite canonical machine where concrete states exceed `max_states` keys (e.g., `Pool([0; 3])` with 10 keys and 27 concrete states, or a key whose asymmetry appears only past the 10th concrete state) proving `.max_states(10).audit()` still audits all 27 concrete states and catches the late asymmetry.
   - Add differential tests verifying `.audit_limit(n)` never changes the verdict, stats, or trace of the subsequent `check()`, `find()`, `live()`, or `.parallel().check()` search.

Public API: additive (`Checker::audit_limit(usize)`). Wire: none.
