# [M] Rewrite Histories::key internals to eliminate double-replay, boxing, and O(N^2) audits

## Hosts

- linux - runs `just tsan` on the rewritten parallel keyed path
- x86_64 - `just tsan` requires Linux x86-64

## Goal

Replace the prototype `Histories::key` internals from [PR #228](https://github.com/kixel-ai/klaw/pull/228) with a single-replay, typed hash-table implementation split into `src/history/key.rs`, close the `up_to(d)` leaf goal-consistency audit gap, and keep the `0.10.x` public API unchanged.

## Plan

- Eliminate the 2× full prefix replay on keyed searches (`Evaluator::key_path` called from `search` at `src/history.rs:1859-1861` and parallel `extend` at `src/history/threads.rs:288-291`): compute the state key directly from the live `H::State` inside `Evaluator::evaluate_once` (and parallel `extend`) before dropping the state, rather than calling `rebuild()` a second time.
- Replace per-state `Box<dyn StateKey>` heap allocations, `std::collections::hash_map::DefaultHasher`, and `HashMap<u64, Vec<usize>>` with a typed key store behind a single outer trait object instantiated once per search from `Histories::key<Key>` using `hashbrown::HashTable` and `klaw`'s own hasher, storing concrete `Key` values contiguously.
- Avoid cloning and storing full `path: Vec<E>` for every admitted representative in `KeyTable`: represent each representative compactly as `(parent: u32, last_event: Option<E>)` (or push leaf nodes only when auditing without extending `level`) so both interior histories and `up_to(d)` leaves (which are not pushed to `nodes`) can reconstruct their path via `write_path` only when an audit checks a merge.
- Replace the `O(N²)` `(0..self.entries.len()).collect::<Vec<_>>()` scan in `KeyTable::admit` (`src/history.rs:1043-1055`) with hash-bucket lookup plus targeted `Eq`/`Hash` consistency validation consistent with `src/audit/`.
- Close the leaf goal-consistency audit gap in `search` (`if evaluator.audit && keep` at `src/history.rs:1880-1882`): when `length == last` under `up_to(d)`, still compare merged leaf goal answers (`cover`/`find`) against the representative's goal answers so key inconsistencies at depth `d` cannot slip past `.audit()` or `.audit_merges()`.
- Move keyed deduplication and merge-audit types out of the 2,017-line `src/history.rs` into `src/history/key.rs`.
- Add deterministic replay-count and scaling tests in `src/history/test.rs`:
  - Prove an unaudited keyed search executes the exact same `History::step` call count as an unkeyed search over the same explored histories (confirming the second `key_path -> rebuild` replay is gone without breaking `#224`'s bounded live-state invariant).
  - Prove leaf merges at `length == last` under `up_to(d)` catch goal mismatches under `.audit()` and `.audit_merges()`.
  - Verify with `nix develop --command quest gate just ci`, `just fuzz-smoke`, `just miri`, and `just tsan`.

## Related

- [recover-history-branching-throughput](/quest/m7/recover-history-branching-throughput.md) - shares `src/history.rs` search loop
- [repin-bench-baseline](/quest/m7/repin-bench-baseline.md) - re-pins nightly baseline after engine recovery
