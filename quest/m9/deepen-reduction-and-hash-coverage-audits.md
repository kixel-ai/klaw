# [M] Deepen reduction merge audits and add bounded exact-prefix Hash guard

## Hosts

- linux - paired `bench/compare` throughput + Linux `VmHWM` checks and `just tsan` require Linux
- x86_64 - `just tsan` requires Linux x86-64

## Goal

Close two soundness blind spots in `klaw`'s auditing and 128-bit matching path: extend merge auditing (`audit_merges`) to catch multi-step (`k`-step) non-bisimulation divergence on `Checker` and `Histories::key`, and guard always-128-bit searches against broken handwritten `Hash` implementations by checking exact `Eq` inside the unsharded `Tables::One` prefix (up to `SPLIT = 16,384` states) at zero peak-memory cost past `SPLIT`.

## Plan

- Decided 2027-01-01 (maintainer, `/quest-plan`): ✅ **Combine multi-step merge auditing and a bounded exact-prefix `Hash`-mismatch guard into one `m9` soundness quest** — `audit_merges()` currently checks only 1 step from merged representatives (`src/audit/reduction.rs:84-137`), silently missing quotients/keys that agree on step 1 and diverge on step 2+; meanwhile PR `#282` (`always-128-bit`) removes exact `Eq` matching, making incomplete handwritten `Hash` implementations a silent-pass hazard on unaudited runs unless checked automatically on small models (rejected: leaving `audit_merges()` at 1-step only; keeping exact states permanently in RAM for large searches; relying solely on prose warnings for handwritten `Hash`).
- **1. Multi-step (`k`-step) merge auditing (`src/audit/reduction.rs`, `src/audit.rs`, `src/history.rs`, `src/history/key.rs`):**
  - Extend `audit_merges` (or add `.audit_merges_depth(steps)` while keeping `.audit_merges()` cleanly defaulted, rejecting `0` loudly with an assertion) so when a concrete state or history merges into an already-represented key, the auditor expands both the representative and the merged concrete state up to `k` steps ahead (with `k = 2` as default or configurable `k >= 1`), comparing rules, goals, properties, fairness classes, quietness, and target keys along the `k`-step tree without retaining the full unbounded concrete state space.
  - Ensure `audit_merges` stops cleanly at `max_depth` / `max_states` / `max_histories` without expanding past bounds, and reports the exact diverging suffix events from both concrete paths in the panic message.
  - Add failing-first unit & integration tests on both `Checker` (`.quotient`, `.canonical`) and `Histories::key` with models that agree at depth 1 and diverge at depth 2, proving 1-step merge audit misses them and `k >= 2` catches them with clear diverging paths.
- **2. Bounded exact-prefix `Hash`-mismatch guard inside `Tables::One` (`src/matching.rs`, `src/search.rs`, `src/parallel.rs`):**
  - Hook into the existing `Tables::One` → `Tables::Sharded` transition at `SPLIT` (`1 << 14 = 16,384` states, `src/matching.rs:497, 567-573`): while a search stays in `Tables::One` (which covers virtually all small `cargo test` models and the initial prefix of every large search), keep the key/state alongside its 128-bit fingerprint and assert exact `Eq` on every fingerprint hit, panicking loudly with a clear `Hash`/`Eq` mismatch diagnostic if two unequal states produce the same 128-bit digest.
  - On splitting into `Tables::Sharded` (when `len() == SPLIT` or when splitting across threads), drop the exact copies immediately so `Tables::Sharded` keeps only compact 128-bit fingerprints — **zero extra bytes/state** on large searches and **zero extra branches** on the sharded hot path.
  - Verify unwind safety (no partial table mutation if user `Eq` panics) and confirm via paired `bench/compare` runs that throughput and peak `VmHWM` stay at parity across:
    - A model at/below `SPLIT` (≤ 16,384 states) and `credit-live` (41,622 states) in **both** `--release` and dev-build (`[profile.dev.package.klaw] opt-level = 3`, proving the generic exact-prefix check does not regress tight `cargo test` loops), and
    - `credit-four` (10.97M states) and `abp` (810k states) in `--release`, confirming zero steady-state overhead past `SPLIT`, plus `tests/memory_budget.rs` staying green.
  - *(Note: if PR `#282` has not landed yet when this quest starts, implement on `Wide` / `Numbered<Wide>` so PR `#282` inherits it cleanly, or wait on PR `#282` if its table layout simplifies it further.)*
- **3. Verification & Docs:**
  - Add negative tests with a broken handwritten `Hash` (skipping an `Eq`-compared field) proving an unaudited `Checker` search panics loudly instead of silently passing within `SPLIT` states.
  - Update `README.md`, `llms.txt`, `skills/klaw/SKILL.md`, `src/lib.rs` crate docs (which currently describe `audit_merges` as 1-step only), and `CHANGELOG.md` (`## [Unreleased]`) to match the new multi-step merge audit and exact-prefix `Hash` guard semantics.
  - Run `just fix`, `nix develop --command quest gate just ci`, `just verify --full` (triggers `just miri`, `just tsan`, `just fuzz-smoke`), and paired Linux `bench/compare` throughput + `VmHWM` checks.

## Related

- [release-0-11-0.md](/quest/m9/release-0-11-0.md) - ships with `0.11.0`
- [compact-128-bit-tables-for-100m-states.md](/quest/m11/compact-128-bit-tables-for-100m-states.md) - optimizes the sharded 128-bit tables after `SPLIT`
