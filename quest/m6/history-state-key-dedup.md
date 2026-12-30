# [M] Add audited state-key deduplication for History models

## Goal

Add `Histories::key(|state| ...)` gated by `AuditReady` (`.audit()` or `.assume_sound()`) so non-`Clone` `History` and `Tasks` models whose observable abstract state fits in an `Eq + Hash` key can collapse exponential prefix trees into finite DAGs while preserving shortest counterexamples, witnesses, bounds, and serial-vs-parallel determinism.

## Plan

- Decided 2026-12-29 (maintainer, `/quest-plan`): ✅ **Add audited state-key deduplication (`Histories::key`) gated by `AuditReady` for `History` / `Tasks` models** — many real non-`Clone` Rust subsystems (channels, futures, connections) have small hashable abstract snapshots (e.g. `(task_states, queue_len, flags)`) that collapse exponential history trees into tiny DAGs without needing `H::State: Clone` or risking unsound silent state merging (rejected: leave `History` strictly tree-enumerated with no deduplication).
- Public API (`src/history.rs`, `src/audit/policy.rs`, `src/lib.rs`):
  - Track audit policy `A` on `Histories` (default `Exact`, weakened to `Unaudited` by `.key(f)` until `.audit()` or `.assume_sound()`, mirroring `Checker::quotient` compile-time safety), while keeping `Histories`'s generic parameter count disciplined (bundle or group builder state cleanly under `klaw::builder` rather than repeating `Checker`'s 7-parameter sprawl). Respect the post-`0.10.0` breaking-API pause: either keep `Histories` source-compatible (defaulting any added type parameter at the end so existing `Histories<'a, H, D, S, G>` sites keep compiling) or wait to merge any breaking `Histories` signature change until `moq-dev/moq` merges its upgrade to `0.10.0`.
  - `Histories::key<K, F>(self, key: F)` where `K: Clone + Eq + Hash + Send` and `F: Fn(&H::State) -> K + Sync` (under `Parallel`).
  - Preserve exact semantics for `.max_depth(d)`, `.up_to(d)`, `.max_histories(n)`, `.cover*()`, `.find*()`, `.on_progress()`, and `.threads(n)`:
    - Admit a child history into the next BFS level only if its projected key has not been seen at an earlier or same level (keeping deterministic first-offer admission order so serial and parallel runs match byte-for-byte).
    - Reconstruct and replay shortest traces/witnesses cleanly via `walk_history` / `History::init` + `History::step` without retaining live `H::State` across levels.
- Audit contract (`Histories::audit()` vs `Histories::audit_merges()` with `.key(f)`):
  - Check determinism of `key(&state)` and `Eq`/`Hash` agreement of keys (including clone equality/hash).
  - Full `.audit()` explores the **unreduced** history tree within the depth bound and compares every concrete history's full behavior (offered events, enabledness/acceptance, rule verdicts, quiet rule, coverage goals, and target keys of outgoing steps) against its key's representative—guaranteeing identical verdicts whenever `.audit()` passes within that bound (matching `Checker::audit`).
  - Provide `.audit_merges()` (requiring `.key(f)` first, mirroring `Checker::audit_merges()`) as an explicit cheaper check that compares only immediate behavior at one-step merges from each key's representative without expanding merged descendants, clearly documenting its limitation (pair with full `.audit()` on a smaller depth).
- Verification & docs:
  - Differential tests against brute-force full history exploration on random non-`Clone` models (asserting that every key passing `.audit()` yields identical verdicts and shortest violation/witness depths, while intentionally unsound keys panic under `.audit()`).
  - Add a `Tasks` test/example showing exponential poll/cancel tree collapsing cleanly via `.key(...)`.
  - Update `llms.txt`, `skills/klaw/SKILL.md`, and rustdoc.
- Verify with `nix develop --command quest gate just ci`, `just eval-check`, and `just site-check`.

## Related

- [/quest/m4/fix-history-engine-and-tests.md](/quest/m4/fix-history-engine-and-tests.md) - unifies the `History` BFS engine that this builds upon
