# [S] Fix audit() unbounded canonical loop and add bounded audit

## Goal

`Checker::audit()` enforces `max_states` and `max_depth` on concrete states even under `.canonical()` (eliminating the infinite-loop/OOM hang on quotients with infinite concrete fibers), and `Checker::audit_limit(n)` lets callers audit the first `n` concrete states before running an unbounded search so large models can keep contract auditing permanently enabled in `cargo test`.

Non-goals: changing full `.audit()` semantics on finite models; altering search verdicts or traces; adding `Fair` or `Property` auditing (tracked separately in `v0.7`).

## Plan

Settled design choices:

- **Bounded audit API**: ✅ Fix concrete-state `max_states`/`max_depth` enforcement in `src/audit.rs` AND add `Checker::audit_limit(n: usize)` to audit the first `n` concrete states before running the real unbounded search (rejected: fixing `audit.rs` bounds only without `.audit_limit(n)`).

Implementation:

1. **Fix concrete-state bound bypass in `src/audit.rs`**:
   - In `Checker::validate` (`src/audit.rs:152-177`), `full(admitted.len())` currently runs only inside `if !admitted.contains(&id)`. When `C::REDUCED` is true and a new concrete state `next` maps to an already-admitted canonical key `id`, both `max_depth` (`depth >= d`) and `max_states` are bypassed completely, hanging until OOM on quotients with infinite concrete fibers (such as monotonically advancing clocks clamped to a horizon).
   - Always check `self.bounds.depth.is_some_and(|d| depth >= d)` before enqueuing `next` in `validate`, regardless of whether `id` was already admitted.
   - Enforce `self.bounds.states` (and any explicit `audit_limit`) against `seen.len()` (total concrete states audited) in addition to `admitted.len()` (admitted canonical keys), so a bounded audit always terminates in finite concrete states and memory.
   - Preserve exact canonical congruence checks (`Behavior` comparison in `representatives`) for every concrete state expanded within the bound; when a state is skipped solely because the concrete audit limit was reached, do not emit false congruence failures against partially expanded successors (record/compare `Behavior` only for concrete states whose successors were actually evaluated, matching the existing frontier behavior).
2. **Add `Checker::audit_limit(self, max_concrete_states: usize) -> Self`**:
   - Replace `audit: bool` on `Checker` with `audit: Option<Option<usize>>` (or a small private `enum Audit { Off, Full, Limit(usize) }`), where `.audit()` sets `Audit::Full` and `.audit_limit(n)` sets `Audit::Limit(n)` (with `0` auditing nothing, or auditing up to `n` concrete states, matching `max_states(0)`).
   - Do not apply `audit_limit` to the real search that follows `validate()` — only `validate()` stops once `seen.len() == n`, so large CI models can run `.audit_limit(2_000).check()` and still prove the full unbounded state space.
   - Update `src/lib.rs` docstrings on `Checker::audit` and `Checker::audit_limit` to drop the caveat that bounded canonical audits require finitely many concrete states per key.
3. **Verify**:
   - Add regression tests in `tests/audit.rs` for an infinite-fiber canonical machine (e.g. `struct Clock(u64)` stepping `+= 1` with `.canonical(|c| c.0.min(2))`) proving `.max_depth(3).audit()`, `.max_states(10).audit()`, and `.audit_limit(10)` all terminate cleanly and still catch broken contracts (nondeterminism, hash collisions, asymmetric canonical keys) within the audited prefix.
   - Add differential tests verifying `.audit_limit(n)` never changes the verdict, stats, or trace of the subsequent `check()`, `find()`, `live()`, or `.parallel().check()` search.

Public API: additive (`Checker::audit_limit(usize)`). Wire: none.
