# [M] Bring native-Rattle rattle/klaw to post-0.11.0 API, audit, refinement, and property parity

## Hosts

- linux - proves 64-bit Rattle MIR via `snek prove` on `aarch64` and `x86_64` and runs `snek test`

## Goal

After maintainer sign-off on updating `VISION.md`/`AGENTS.md`, upgrade native-Rattle `rattle/klaw/` from its `c426da04` snapshot to full post-`0.11.0` single-threaded API and soundness parity with Rust `klaw` — consuming `Step`/`Commit`/`Rules`, `Refinement`, audit typestates and reduction/agreement/determinism/merge audits, graph/past-time/deadline properties, vacuity and unique-name checks, `on_progress`, and `Display` formatting — with internal search/graph loops proved `#![never_panics]` and loud misuse checks enforced without ever silently skipping broken models.

Non-goals: 128-bit fingerprint visited tables (owned by [klaw-core-128bit-hash-and-visited-tables.md](/quest/m11/klaw-core-128bit-hash-and-visited-tables.md)); parallel multi-threaded BFS/liveness (owned by [rattle-klaw-parallel-bfs-and-liveness.md](/quest/m11/rattle-klaw-parallel-bfs-and-liveness.md)); `History` and `Tasks` (owned by [rattle-klaw-history-and-async-tasks.md](/quest/m10/rattle-klaw-history-and-async-tasks.md)); multi-initial-state `checker_all` (owned by [multi-initial-states-and-prover-workflow.md](/quest/m11/multi-initial-states-and-prover-workflow.md)).

## Plan

- **1. Update `VISION.md` / `AGENTS.md` (once maintainer approves) & set panic/misuse policy:**
  - Apply the maintainer-approved `VISION.md`/`AGENTS.md` update recording `klaw`'s dual native-Rattle + crates.io-via-`mir2rs` direction.
  - **Explicit misuse vs `#![never_panics]` contract (never silently skip broken models):** keep `#![never_panics]` on all internal search, replay, and `klaw_core` graph/liveness loops, and handle every model-misuse condition loudly rather than ever returning `Disabled` or passing silently:
    - Audit disagreements, non-determinism, duplicate property names, and invalid bounds (`max_states(0)`) either return a distinct fatal `Error::Audit(...)` / `Error::Contract(...)` variant that fails the check loudly, OR are marked explicitly `#[partial]` with tight `panics_only_if { ... }` contracts (matching Rattle stdlib conventions like `btree_map/key_range.rt:44`) so valid models remain proved panic-free while broken models abort loudly.
- **2. Consuming `Step` / `Commit` / `Rules` & `Machine` (`rattle/klaw/src/{lib,step,walk,trace}.rt`):**
  - Replace `c426da04`'s `&mut Step<Self> -> Result<(), Disabled>` runtime-refusal API with `klaw` 0.10/0.11's consuming `Step<'_, Self> -> Transition` + `Commit` + `Rules`, making act-then-refuse unrepresentable at compile time (leveraging Rattle's default linearity for zero-cost enforcement).
  - Add clean `Display` formatting for `Trace`, `Violation`, `Counterexample`, `Exceeded`, `Report`, and `WalkError`.
  - If [multi-initial-states-and-prover-workflow.md](/quest/m11/multi-initial-states-and-prover-workflow.md) has already landed on `main` when this quest runs, include `checker_all` in `rattle/klaw/` here so whichever quest lands second adds the native-Rattle `checker_all` entry point.
- **3. Graph-only, deadline, past-time properties & vacuity (`rattle/klaw/src/{liveness,search,error}.rt`):**
  - Wire `rattle/klaw_core`'s `recover`, `deadline`, and `past` kernels into `Checker::properties()` (`recoverable`, `can_reach`, `recoverable_within`, `can_reach_within`, `eventually_within`, `leads_to_within`, `once`, `historically`, `since`) and `Checker::live()` (`eventually`, `settles`, `leads_to`, `steps_settle`), enforcing unique property names, vacuity detection (`Error::Vacuous`, `.allow_vacuous()`), and sealed `PropertySet` typestates so graph-only properties need no `Fair` impl.
  - Add `on_progress` hook (`Progress`, `SearchPhase`, `ControlFlow::Break(())` returning `Bound::Stopped`).
- **4. `Refinement` & `Audit` typestates (`rattle/klaw/src/{refine,audit}.rt`):**
  - Port `refinement(concrete, abstract_init, project)` with stutter simulation, `.allow_early_quiet()`, and non-overridable `.map_event(f)` matching the landed [tighten-history-and-refinement-typestates.md](/quest/m9/tighten-history-and-refinement-typestates.md), reusing the concrete state without extra clones.
  - Port sealed audit policy typestates (`Unreduced`, `Unaudited`, `Audited`, `Assumed`, `CanAudit`, `WeakenAudit`) plus determinism, `Eq`/`Hash`/`Clone` agreement (backed by `klaw_core::sample`), reduction bisimulation/symmetry checks, and multi-step merge audits matching the landed [deepen-reduction-and-hash-coverage-audits.md](/quest/m9/deepen-reduction-and-hash-coverage-audits.md).
- **5. Verification:**
  - Port unit tests covering every property constructor, vacuity, `Refinement`, loud audit/misuse rejection, `on_progress`, and `Walk`, and verify `snek prove --check klaw` + `snek test klaw` (on both `aarch64` and `x86_64`) + `nix develop --command quest gate just ci`.
  - Document any breaking API bump in `rattle/klaw/README.md` so `kixel-ai/snek#946` consumers (`native_klaw_handoff`, `native_klaw_lifecycle`) can upgrade cleanly when bumping their `[external.klaw]` SHA.

## Waiting

- Maintainer: Approve updating `VISION.md` and `AGENTS.md` to expand `rattle/klaw` into a full native-Rattle checker alongside the `mir2rs`-backed crates.io Rust facade (until `mir2rs` generic-library support in `kixel-ai/snek#948`/`#949` lands)?
  - Approve updating `VISION.md`/`AGENTS.md` and expanding native `rattle/klaw` to full parity (Recommended) - delivers full native-Rattle model checking for `moq`/`kodecs`/`snek` while sharing `klaw_core` with crates.io
  - Limit `kixel-ai/klaw` to shared `rattle/klaw_core` only and keep `rattle/klaw` minimal until `mir2rs` generics land - avoids maintaining two high-level checker APIs, but delays native-Rattle `History`/`Tasks`/`Refinement`/audits indefinitely

## Required

- [extract-klaw-core-graph-and-liveness-mir2rs.md](/quest/m10/extract-klaw-core-graph-and-liveness-mir2rs.md) - provides the shared `klaw_core` graph, liveness, recover, deadline, past, recall, and sample kernels
- [tighten-history-and-refinement-typestates.md](/quest/m9/tighten-history-and-refinement-typestates.md) - settles the exact `0.11.0` `Histories` audit and `Refinement::map_event` typestates before porting to Rattle
- [deepen-reduction-and-hash-coverage-audits.md](/quest/m9/deepen-reduction-and-hash-coverage-audits.md) - settles the exact `0.11.0` multi-step merge audit and exact-prefix `Hash` guard semantics before porting to Rattle

## Related

- [multi-initial-states-and-prover-workflow.md](/quest/m11/multi-initial-states-and-prover-workflow.md) - adds `checker_all` to both crates.io and native `rattle/klaw`
- [kixel-ai/snek#946](https://github.com/kixel-ai/snek/issues/946) - downstream `snek` consumers pinning `[external.klaw]`
