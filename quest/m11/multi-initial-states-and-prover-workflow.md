# [S] Add multi-initial-state checking and inductive-invariant prover workflow

## Hosts

- linux - `just verify --full` runs TSan only on Linux x86-64
- x86_64 - `just tsan` requires Linux x86-64

## Goal

Add a multi-initial-state checker entry point (`klaw::checker_all`) so users and coding agents can check safety, properties, liveness, and inductive invariants (`I(s) ∧ step(s, e) ⇒ I(s')`) across a set of initial states without synthetic wrapper states, and ship a runnable example and agent-skill workflow demonstrating how `klaw` falsifies candidate invariants and locks witnesses alongside unbounded provers (Lean, Verus, Kani).

## Plan

- Decided 2027-01-01 (maintainer, `/quest-plan`): ✅ **Scope a lightweight `m11` quest (moved from old `m10` in `#291`) for multi-initial-state checking and a runnable inductive-invariant / prover-composition workflow** — `VISION.md` commits to composing `klaw` with unbounded provers (Lean, Verus, Kani) to falsify invariants, check refinements, and lock witnesses, yet `klaw::checker(init)` accepts only a single initial state, forcing synthetic `Init` wrappers that skew trace depths, break `Refinement` initial projection, and pollute `quiet`/liveness (rejected: building prover-specific codegen/DSL bridges, which violates `VISION.md` anti-goals; pruning prover composition from `VISION.md` without trying the clean, zero-dependency core primitive first).
- **1. Multi-initial-state `Checker` entry point (`src/lib.rs`, `src/search.rs`, `src/parallel.rs`, `src/liveness.rs`, `src/audit.rs`, `src/trace.rs`):**
  - Add `pub fn checker_all<'a, M: Machine>(inits: impl IntoIterator<Item = M>) -> Checker<'a, M>` (rejecting an empty iterator with a loud panic, never silently passing 0 states).
  - Seed BFS depth 0 with every distinct initial state in iteration order (checking `invariant()` on each initial state before expansion, deduplicating equal/same-key roots cleanly, and preserving `Trace::initial` / `Trace::replay` from whichever root produced the violation or witness).
  - Ensure `check`, `find*`, `cover*`, `properties`, `live`, `canonical`, `quotient`, `audit`, `audit_limit`, `audit_merges`, `parallel`/`threads`, `max_states`, `max_depth`, and `on_progress` all work uniformly across 1 and `N` roots, with exact serial-vs-parallel parity on complete searches and shortest depths (depth 0 for an initial-state violation, depth 1 for an inductive step counterexample).
  - Check `Refinement` compatibility (e.g., validating a set of concrete/abstract initial pairs cleanly without synthetic wrapper depth).
  - Whichever of this quest and [rattle-klaw-api-audit-refinement-and-properties.md](/quest/m10/rattle-klaw-api-audit-refinement-and-properties.md) lands second adds matching `checker_all` and an inductive-invariant example to `rattle/klaw/` / `rattle/klaw_examples/` so both APIs stay in lockstep.
- **2. Inductive-invariant & unbounded-prover composition example and docs (`examples/`, `skills/klaw/SKILL.md`, `llms.txt`, `quest.toml`):**
  - Add `examples/inductive_invariant.rs` (wired into `[tests.test]` in `quest.toml`) demonstrating the two-step workflow alongside Lean/Verus/Kani:
    1. Enumerate a finite bounded domain of states satisfying a candidate invariant `I(s)` and run `klaw::checker_all(candidates).max_depth(1).check()` to check every 1-step transition `(s, event, s')`: a too-weak invariant returns `Err(Error::Violation(_))` with the exact 1-step counterexample in milliseconds, whereas an inductive invariant returns `Ok(_)` (if the candidate domain is closed under steps) or `Err(Error::Exceeded(_))` with zero violations (when depth-1 states have further steps past the depth-1 bound, because `check()` reports `Violation` before `Exceeded`).
    2. Strengthen `I(s)` until no `Violation` occurs (and assert `.cover(...)` witnesses on a closed/bounded check so the preconditions are non-vacuous), then lock both the falsification counterexample (via `klaw::walk(s).step(event)`) and reachability witnesses as regression tests alongside the unbounded proof.
  - Add a concise section in `skills/klaw/SKILL.md` and `llms.txt` covering `checker_all` and inductive-invariant falsification (including the `Violation`-before-`Exceeded` semantics of `max_depth(1)` on non-closed candidate sets).
- **3. Verification:**
  - Add unit, integration, differential serial-vs-parallel, and fuzz tests for multi-root safety, coverage, properties, liveness, reductions, audits, bounds (`max_states` cutting inside depth 0!), and panics in depth-0 invariants.
  - Run `just fix`, `nix develop --command quest gate just ci`, and `just verify --full` (including `just miri` and `just tsan` since `src/parallel.rs` / `src/liveness/threads.rs` touch multi-root seeding).

## Related

- [rattle-klaw-api-audit-refinement-and-properties.md](/quest/m10/rattle-klaw-api-audit-refinement-and-properties.md) - native-Rattle `rattle/klaw` API parity target
- [rattle-fuzz-suite-examples-and-cold-start-evals.md](/quest/m10/rattle-fuzz-suite-examples-and-cold-start-evals.md) - native-Rattle examples directory
