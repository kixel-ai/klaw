# [S] Fix audit() missing unequal Hash on equal states when HashSet/HashMap probe collides

## Goal

Eliminate the 1-in-128 `audit()` false negative (introduced by [PR #102](https://github.com/kixel-ai/klaw/pull/102)) that lets broken `Eq`/`Hash` models pass `audit()` depending on `HashSet`/`HashMap` randomization and flakes `equal_states_must_hash_alike` in `tests/audit.rs` on ~4% of gate runs.

Non-goals: removing the `Sample` (`SAMPLED = 256`) cross-bucket probe for unequal hashes that never land in the same bucket; changing `audit()`'s public API or traversal bounds.

## Plan

Settled design choices:

- **Store the audited digest beside every entry in `seen` and `keys`**: ✅ Replace `seen: HashSet<M>` with `seen: HashMap<M, ([u64; 2], usize)>` (mapping each concrete state to its `Wide::probe` digest and node index) and `keys: HashMap<C::Key, usize>` with `keys: HashMap<C::Key, (usize, [u64; 2], usize)>` (mapping each canonical/quotient key to its key id, `target_hash`, and first-seen node index), checking `stored_hash == hash` on every existing-entry hit regardless of hashbrown seed while keeping `Sample` for equal values whose unequal hashes land in different buckets (rejected: seeding `seen`/`keys` deterministically, which still masks 1-in-128 collisions on specific hashes; doing an `O(n²)` full scan over all seen states, which breaks large audits).

### Implementation

1. **Check stored digests on every hit in `seen` and `keys` (`src/audit.rs`)**:
   - Change `seen` from `HashSet<M>` to `HashMap<M, ([u64; 2], usize)>` seeded with `(self.init.clone(), (init_hash, 0))`.
   - When handling `next`, look up `seen.entry(next.clone())` (or `seen.get(&next)` before cloning):
     - On an occupied entry `&(prior_hash, prior_index)`: assert `prior_hash == hash` with the same diagnostic message naming `path(&links, prior_index, None)` and `reached()`.
     - On a vacant entry: still call `sampled.conflict(&next, hash, reached)` (catching unequal-hash equal states that hashed to a different bucket), insert `(hash, links.len() + 1)`, and enqueue as before.
   - Apply the exact same check to `keys` under `C::REDUCED`: change `keys` to `HashMap<C::Key, (usize, [u64; 2], usize)>` seeded with `(initial, (0, initial_hash, 0))`. On an occupied entry `&(id, prior_hash, prior_index)`: assert `prior_hash == target_hash` with a diagnostic naming `kind`, `path(&links, prior_index, None)`, and `reached()`. On a vacant entry: run `sampled_keys.conflict(&target, target_hash, reached)` and insert `(count, target_hash, links.len() + 1)`.
   - Notice `seen.contains(&next)` used for `within` on `!C::REDUCED` maps cleanly to `seen.contains_key(&next)`; check the `seen` hash assertion even when `within` is false (e.g., an already-seen equal state reached at the depth boundary or after `audit_limit`), so no equal-state hash mismatch slips past the frontier.
2. **Deterministic regression tests (`tests/audit.rs`)**:
   - Add a reduced-key (`canonical` and `quotient`) test case in `tests/audit.rs` mirroring `Tag::Apart` where two distinct concrete states yield equal keys with unequal `Hash`, confirming `audit()` catches it reliably under both exact and `.fingerprint()` modes.

### Verification

- Run `equal_states_must_hash_alike` (and the new reduced-key test) 1,000 times consecutively with zero failures (matching [Issue #115](https://github.com/kixel-ai/klaw/issues/115)'s reproduction bar).
- Record `quest pr caused-by` pointing to [PR #102](https://github.com/kixel-ai/klaw/pull/102).
- Run `just ci`.

Public API: none. Wire: none.

## Closes

- [#115](https://github.com/kixel-ai/klaw/issues/115)
