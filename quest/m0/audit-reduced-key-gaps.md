# [S] Audit canonical and quotient key congruence on equal concrete states

## Goal

Ensure `Checker::audit` and `Checker::audit_limit` reject `canonical` and `quotient` key functions that map equal concrete states (`s1 == s2` under `Machine::Eq`) to unequal keys even when those states are reached via different paths rather than a single stutter step.

## Plan

### Root cause & minimal trigger

- In `src/audit.rs:303`, `seen` stores `(hash, index)` without the state's reduced key `id`.
- `src/audit.rs:365-368` asserts `!stutter || same` (`key(next) == key(state)` when `next == state`), catching non-congruent keys only on 1-step stutters (`Tag::Back` in `tests/audit.rs`).
- When a step reaches a previously seen concrete state via a different path (`known = seen.get(&next)` at `src/audit.rs:382-390`), `keys.entry(target.clone())` (`src/audit.rs:399-409`) allocates a new key id if `target` differs from the first occurrence's key, and `if known || !within { continue; }` (`src/audit.rs:441-443`) skips any congruence check.
- **Trigger**: `struct S { x: u8, cache: u8 }` where `Eq` and `Hash` compare only `x` (such as `Tagged::new(Tag::Apart, true)` in `tests/audit.rs:861`), with transitions `S(0, 0) --A--> S(1, 1)` and `S(0, 0) --B--> S(2, 2) --C--> S(1, 99)`, checked with `.canonical(|s| (s.x, s.cache)).audit()` or `.quotient(|s| (s.x, s.cache)).audit()`. On step `C`, `seen.get(&next)` matches `S(1, 1)` (`known == true`), yet `key(S(1, 99)) != key(S(1, 1))`, and `audit()` passes silently.
- Bounded audits (`max_depth` and `audit_limit`) keep their settled contract from `tests/audit.rs::bounds_infinite_fibers`: states past the bound are not expanded or judged for invariants. Checking key congruence on `known` states respects this contract because both equal concrete states are already within the audited prefix (or the step out of an audited state directly matches an already-seen concrete state, just like the existing `Hash` conflict check at `src/audit.rs:381-389`).

### Concrete fix

1. Store `(hash, index, id)` in `seen` (`src/audit.rs:303`, initialized with `(init_hash, 0, 0)`, and inserted with `(hash, links.len(), id)` at `src/audit.rs:446`).
2. After resolving `id` for `target` under `C::REDUCED` (`src/audit.rs:397-420`), if `known` matched `Some((_, prior_at, prior_id))`, assert `id == *prior_id` with a message naming both paths (`path(&links, *prior_at, None)` and `reached()`), e.g., `"{kind} returned unequal keys for equal states after {prior} and {reached}"`.
3. Add regression tests in `tests/audit.rs` using `Tagged::new(Tag::Apart, true)` with `canonical(|t| (t.at, t.tag))` and `quotient(|t| (t.at, t.tag))` (under both exact matching and `.fingerprint()`, as well as with `max_depth(1)`/`max_depth(2)`), asserting `audit()` panics with the new unequal-keys message rather than the key-behavior disagreement message, while valid keys and `bounds_infinite_fibers` remain green.

## Related

- `/quest/m1/parallel-liveness-panic-swallow.md` - missed nondeterminism diagnostic in parallel liveness
