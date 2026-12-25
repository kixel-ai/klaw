# [M] Add automated TLC differential oracle in nightly CI

## Goal

Independently verify `klaw`'s safety, deadlock, and weak/strong fairness liveness semantics against `TLC` on generated small Kripke structures via `just tlc-oracle` and a `nightly` tier check in `quest.toml`, catching any shared-assumption bug between `klaw`'s engine and its internal Rust oracles while keeping `flake.nix` and gate CI JVM-free.

Non-goals: adding a JVM or `tlaplus` to `flake.nix`'s default devShell or to `tier = "gate"`; translating arbitrary production Rust state machines into TLA+.

## Plan

Settled design choices:

- **CI tier & toolchain**: ✅ Add `just tlc-oracle` and a `tier = "nightly"` test in `quest.toml` running `TLC` via `nix shell --inputs-from . nixpkgs#tlaplus` (matching `bench/compare/README.md` and `just deploy-site`'s pattern), keeping `flake.nix` and `just ci` fast and JVM-free (rejected: adding JVM to gate CI; manual-only script; dropping external TLC verification).

### Implementation

1. **Differential generator & runner (e.g., `bench/tlc-oracle/` or `tests/tlc_oracle` + driver script)**:
   - Deterministically generate a seeded suite (e.g., 100–200 cases) of small 4–6 state directed graphs covering:
     - Safety invariants, transition/action rules, deadlocks (with and without `DEADLOCK` checking), self-loops/stutters, unreachable nodes, and parallel edges.
     - Liveness properties `<>P`, `<>[]P`, `P ~> Q`, and `<>[][A]_vars` under mixed `Unfair`, `WF_vars`, and `SF_vars` classes (including overlapping classes once `/quest/m1/v0.7/overlapping-fairness.md` lands).
   - Emit a valid TLA+ module + `.cfg` for each generated spec (or batch multiple specs cleanly to amortize JVM startup across cases, e.g., running TLC in parallel workers or one JVM driver process invoking `tlc2.TLC` directly so 100+ cases complete in seconds rather than minutes of JVM startup).
   - Run the exact same generated graph specs through `klaw` (exact and `.fingerprint()`, 1-thread and `.parallel()` for safety, and `.live()` for liveness) via a small Rust binary/test harness reading the shared spec JSON/table.
   - Assert **bit-for-bit matching** between `TLC` and `klaw`:
     - Identical distinct state count (on passing safety runs).
     - Identical pass/fail verdict on safety, deadlock, and every liveness property.
     - Valid replayable counterexample/lasso from `klaw` whenever both report a violation.
   - Include at least 3 planted negative-control cases (safety break, deadlock, and a `WF`-vs-`SF` liveness lasso) verified to fail identically on both checkers.
2. **Wiring (`justfile`, `quest.toml`)**:
   - Add `just tlc-oracle` invoking `nix shell --inputs-from . nixpkgs#tlaplus -c ...` (and honoring `TLC_JAR` / `tlc` on `PATH` if already installed).
   - Add `[tests.tlc-oracle]` in `quest.toml` with `tier = "nightly"` and `cache = false` (or `paths` covering `src/lib.rs`, `src/liveness/`, `src/matching/`, `src/parallel/`, and the oracle files).

### Verification

- Run `just tlc-oracle` end-to-end and confirm all generated specs (100+ random cases + negative controls) match TLC with zero mismatches and reasonable runtime (target `< 60 s`).
- Verify `just ci` (`tier = "gate"`) stays JVM-free and passes unchanged.

Public API: none. Wire: none.

## Related

- [Support overlapping and next-state fairness in Fair::fairness](/quest/m1/v0.7/overlapping-fairness.md) - once landed, extend the generator to also emit overlapping `WF(Next) /\ SF(A)` fairness formulas
- [Harden TCB, Eq/Hash & canonical audits, and in-process differential oracles](/quest/m0/tcb-audit-hardening.md) - sibling in-process differential oracle work
