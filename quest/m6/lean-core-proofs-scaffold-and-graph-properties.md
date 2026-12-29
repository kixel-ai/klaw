# [M] Scaffold Lean 4 proofs workspace and verify graph-property fixed points and parity

## Goal

Create an isolated Lean 4 / Lake formalization workspace under `proofs/` (with zero impact on `flake.nix`'s default Rust devShell), machine-prove soundness and completeness of `klaw`'s graph-property fixed points (`recoverable*`, `can_reach*`, `eventually_within`, `leads_to_within`, `once`, `historically`, `since`) and quotient bisimulation preservation, and add a Rust-to-Lean test-graph parity harness run in nightly CI.

## Hosts

- linux - Lean/Lake CI builds run on Linux
- nix - fetches isolated Lean/Lake toolchain via `nix shell` without bloating the default Rust devShell (never run Lean on fedora)

## Plan

- Decided 2026-12-29 (maintainer, `/quest-plan`): ✅ **Host Lean 4 proofs in `proofs/` inside `kixel-ai/klaw` using an isolated Lean/Lake toolchain (`nix shell` / dedicated nightly Linux job) and verify both mechanized theorems and Rust exported test-graph parity** — keeps Rust PRs and devShells completely unaffected while turning `VISION.md`'s formal-verification commitment into real machine-checked proofs tied directly to `klaw`'s test suite (rejected: standalone theorems without Rust parity; external Lean repo; no Lean proofs).
- Isolated Lean 4 / Lake scaffold (`proofs/`):
  - Create `proofs/lean-toolchain`, `proofs/lakefile.toml` (or `lakefile.lean`), and `proofs/Klaw/` without adding Lean to `flake.nix`'s default Rust `devShell`.
  - Add a `just proofs` recipe that invokes `nix shell` (or host `lake`) to build `proofs/` (`lake build`) and run the parity executable with zero `sorry` (`-DwarningAsError=true` / explicit `#print axioms` check rejecting `sorryAx`).
  - Wire `[tests.lean-proofs]` into `quest.toml` (`tier = "nightly"`, with `paths` covering `proofs/`, `src/`, the Rust parity exporter under `tests/`, `Cargo.toml`, `Cargo.lock`, and `justfile` so any search/matching/liveness change invalidates the cache) and add a dedicated `lean-proofs` matrix job to `.github/workflows/nightly.yml` (Ubuntu Linux) with a matching `--skip lean-proofs` in the `rust` matrix arm.
- Formalize finite state graphs & prove graph properties (`proofs/Klaw/Graph.lean`, `proofs/Klaw/GraphProps.lean`, `proofs/Klaw/Quotient.lean`):
  - Define finite directed state graphs (matching `src/liveness/graph.rs` — initial node, stutter-dropped edges, state/step predicates).
  - Prove soundness & completeness of backward/forward fixed points matching:
    - `src/liveness/recover.rs` (`recoverable`, `can_reach`, `recoverable_within`, `can_reach_within`)
    - `src/liveness/deadline.rs` (`eventually_within`, `leads_to_within`)
    - `src/liveness/past.rs` (`once`, `historically`, `since`)
  - Prove that stutter-preserving quotient bisimulation preserves every graph property verdict.
  - Ensure zero `sorry` and check axioms (`propext`, `Classical.choice`, `Quot.sound` only).
- Executable Rust-to-Lean parity check:
  - Export a batch of random test graphs + verdicts from a Rust test helper (`JSON` / simple line format) and run Lean's verified executable decision procedures over them, asserting 100% verdict agreement with `klaw` on every property.
- Verify with `just proofs` and `nix develop --command quest gate just ci`.

## Related

- [/quest/m6/lean-proofs-fair-scc-and-lasso.md](/quest/m6/lean-proofs-fair-scc-and-lasso.md) - builds on this workspace to prove WF/SF fair-SCC and lasso soundness
