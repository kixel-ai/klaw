# [M] Harden TCB, Eq/Hash & canonical audits, and in-process differential oracles

## Goal

Eliminate silent TCB gaps uncovered by the soundness audit — broken `Eq`/`Hash` consistency slipping past `.audit()` and corrupting `live()`'s `StateGraph`, `.canonical()` audits permitting unequal transition multiplicities/refusals that break `.parallel()` `Stats` parity, big-endian `Buffer` byte-order mismatch in `src/hash.rs`, minor `ReplayCx`/panic-blame/stem-overflow inconsistencies, and missing non-trivial symmetry/quotient tests in `src/oracle.rs` — without breaking `klaw 0.7.0` public APIs.

Non-goals: changing `Fair::fairness` (scoped in `/quest/m1/v0.7/overlapping-fairness.md`), modifying `.parallel().cover_step()` scheduling (scoped in `/quest/m0/parallel-cover-step-bounds.md`), or adding an external TLC runner (scoped in `/quest/m1/tlc-differential-oracle.md`).

## Plan

Settled design choices:

- **Parallel `Stats` parity under `.canonical()` vs `.quotient()`**: ✅ Tighten `.audit()` for `.canonical()` to check transition multiplicities and refusal counts (matching its documented event-bijection contract), and document that `.quotient()` under `.parallel()` preserves `distinct`, `depth`, `quiet`, verdict, and traces while `generated`/`refused` follow the chosen representative (rejected: leaving `.canonical()` audits as `HashSet` only; dropping `.quotient()` `Split::Idle` tolerance).
- **API compatibility**: ✅ Purely internal soundness/audit hardening and docs, zero public API breaks so `klaw 0.7.0` and `moq-dev/moq#13922` are unaffected.

### Implementation

1. **`Eq`/`Hash` consistency checks in `audit.rs` and `Recorder::step`**:
   - In `src/liveness.rs` (`Recorder::step`): guard `next == state` unconditionally (or assert `to as usize + 1 == self.graph.begun()` whenever `next == state` under `Identity` matching) so equal states that hashed differently fail loudly instead of recording fake non-stuttering edges that later panic in `Replay::run`.
   - In `src/audit.rs`:
     - Verify `Wide::probe(engine, &next) == Wide::probe(engine, &other)` whenever repeated `step()` asserts `next == other`, and `Wide::probe(engine, &first) == Wide::probe(engine, &*second)` whenever repeated `key()` asserts `first == *second`.
     - Verify `next == state => Wide::probe(engine, &next) == Wide::probe(engine, &state)` (and the same for `target == key(&state)`).
     - Add a bounded pairwise `Eq`/`Hash` consistency check across audited concrete states and keys (e.g., against the first 256 distinct entries) so `a == b && hash(a) != hash(b)` is caught even when `HashSet`/`HashMap` places them in separate buckets.
2. **Tighten `.canonical()` audit & clarify `.quotient()` parallel `Stats` docs**:
   - In `src/audit.rs`, when `C::REDUCED && !C::BISIMILAR` (`.canonical()`), compare transition multisets (`BTreeMap` or `HashMap<_, usize>` counts instead of `HashSet`) and refused-event counts (`events.len()` / refusals) across states sharing a canonical key, matching `Checker::canonical`'s documented event bijection. Keep `HashSet` + `idle` stutter tolerance for `.quotient()` (`C::BISIMILAR`).
   - In `src/lib.rs` (`Checker::threads`, `Checker::quotient`), note explicitly that under `.parallel().quotient(...)`, `distinct`, `depth`, `quiet`, verdict, and traces match one thread, whereas `Stats::{generated, refused}` reflect whichever concrete representative each level expands.
3. **Stuttering-only states vs `Machine::quiet` & `deadline` docs**:
   - In `src/step.rs`, `src/lib.rs` (`Machine::quiet`), and `skills/klaw/SKILL.md`, call out explicitly that accepting a no-op step (`Ok(())` without mutating) makes a state non-quiet (masking default `"Deadlock"` and custom `Machine::quiet` checks) even though `live()` and `eventually_within()`/`leads_to_within()` treat it as having no outgoing transitions; advise checking `stats.quiet > 0` or `.cover_quiet(...)` on `Machine` models meant to terminate.
4. **Hash `Buffer` big-endian consistency & non-cryptographic disclosure (`src/hash.rs`, `src/lib.rs`)**:
   - Make `Buffer`'s `Hasher` methods consistent across endianness (convert `write_u16`/`write_u32`/`write_u64`/`write_usize` or `write(&bytes)` consistently so `splitting_writes_changes_nothing` holds on big-endian targets too, covering `write_u128`/`write_i*`).
   - Explicitly note in `src/lib.rs` and `src/hash.rs` that the fixed-key 4-round AES fingerprint is non-cryptographic (assumes non-adversarial inputs and a complete `Hash`).
5. **Minor TCB & diagnostic fixes**:
   - `src/history.rs` (`Evaluator::replay`): always record `cx.broken` in `ReplayCx` so a refused replay that broke a rule panics in `Histories::find` and `Histories::find_quiet` (matching `Histories::find`'s `# Panics` doc and `Machine::find`), ignoring the rule via `self.mode.rule(...)` only when `result.is_ok()`.
   - `src/lib.rs` (`What::keying`): add a `What::Matching` (or `Hash`/`Eq`) variant when `!C::REDUCED` so panics inside `M::hash`/`M::eq` under `Identity` matching do not falsely blame `"the canonical key"`.
   - `src/liveness/lasso.rs` (`Stems::search`): reject `next == u32::MAX - 1` before `Id::new(u32::MAX)` so the documented `"a stem shorter than 2^32 - 1 steps"` panic message fires instead of `"an id below u32::MAX"`.

### Verification

- Add negative tests in `tests/audit.rs` for `a == b && hash(a) != hash(b)` (both exact and `.fingerprint()`, both `check()` and `live()`), `.canonical()` unequal edge multiplicities/refusal counts, and `Histories::find` refused-after-rule panics.
- Extend `src/oracle.rs` with non-trivial 2-copy/permuting `.canonical()` and `Split::Idle` `.quotient()` graphs (replacing/supplementing the current identity-only `.canonical(|w| w.at)` test) across 1-thread and multi-thread runs.
- Add a mixed-property `live(&[fair, past, deadline, recover])` + `.quotient()` differential test in `src/liveness/test/quotient.rs` exercising `Replay::run` across heterogeneous properties.
- Add panic-blame unit test in `tests/panic.rs` for a panicking `Hash`/`Eq` under `Identity`.
- Run `just ci`.

Public API: none (audit tightening for `.canonical()` only rejects models that already violated its documented bijection). Wire: none.

## Related

- [Stop parallel cover_step from evaluating out-of-bound or unverified states](/quest/m0/parallel-cover-step-bounds.md) - sibling TCB fix in parallel search
- [Automated TLC differential oracle](/quest/m1/tlc-differential-oracle.md) - external oracle complementing the in-process Rust oracles
