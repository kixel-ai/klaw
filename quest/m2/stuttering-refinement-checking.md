# [M] Add stuttering refinement checking against an abstract Machine

## Goal

Let `klaw` verify Lamport-style stuttering refinement (`Impl => Spec`) in a single exhaustive pass via `Checker::refines(name, spec_init, view)` — checking that every reachable concrete state projects to a valid abstract state, every concrete transition maps to either an abstract stutter (`view(s) == view(s')`) or a legal abstract `Spec::step` (respecting `Step::require` and `Spec::transition`), and every concrete quiet state maps to a truly quiet abstract state (no enabled abstract events) whose `Spec::quiet()` holds.

Non-goals: multi-step prophecy variables, branching bisimulation, or abstract liveness refinement under independent `Spec: Fair` assumptions (focus on exact safety + quiet stuttering refinement first, while still allowing `Checker::live()` / `Checker::properties()` on the concrete `Machine`).

## Plan

### Friction observed in real downstream models

Across production protocols, one of the most common modeling techniques is validating an implementation state machine against a tiny abstract specification (a "reference model"). Today, downstream authors have to manually embed a shadow copy of the abstract state inside their concrete `Machine` struct, manually dispatch mirrored transitions inside `Machine::step`, and manually sync `Eq`/`Hash` or risk state-space blowup:
- `moq-dev/moq` `rs/moq-tokio/src/connection/handover.rs:255-260, 419-448` embeds shadow specification state alongside concrete connection handover fields and checks correspondence manually inside `invariant`/`transition`.
- `moq-dev/moq` `rs/kixel-net/src/route/relay/tests/copies.rs:125-295` and `rs/kixel-net/src/route/node/outbox/tests/model.rs:115-215` embed parallel abstract accounting/delivery models inside the concrete machine to verify step-by-step correspondence.
- `moq-dev/moq` `rs/moq-net/src/lite/bounds_tests.rs:18-28, 175-178`, `rs/moq-hls/src/export/segments/model.rs:103-125, 376-445`, and `rs/kixel-net/src/route/node/tests/turnover.rs:125-210` carry duplicated shadow state and manual transition checks.
- Multiple downstream production rate-limit and webhook models follow the exact same embedded-oracle pattern.

Shadow state embedded inside `M` has two major drawbacks:
1. It couples concrete and abstract transition logic manually — forgetting to mirror one edge silently weakens the proof, or mirroring incorrectly inflates `M`'s state space when the mapping is history-independent.
2. It cannot reuse an independently tested abstract `impl Machine` directly as the specification.

### Concrete design

1. **Named refinement API (`src/search.rs`, `src/lib.rs`)**
   - Add a builder method on `Checker` (for both `Exact` and `Parallel`, and any `C: Canonical<M>`):
     - `pub fn refines<Spec, F>(self, name: &'static str, spec_init: Spec, view: F) -> Self` (or `impl Into<Cow<'static, str>>` once dynamic names land) where `Spec: Machine`, `F: Fn(&M) -> Spec + 'a` (plus `Sync` on `Parallel` and `Spec: Sync` when needed; see `## Waiting` on `spec_init` vs init predicate).
     - The explicit `name` parameter matches `Property` and `.cover*()`, so composing multiple `.refines(...)` specs (e.g., `"Delivery"` and `"Accounting"`) always identifies which specification broke in `Violation.rule`, `Display`, and `klaw-trace`.
   - Store the refinement checker(s) as type-erased boxed closure hooks on `Checker` (keeping `Checker`'s public type parameters unchanged and imposing zero overhead when `.refines(...)` is unused).
   - Each hook checks four obligations:
     1. **Initial state**: before expanding depth 0, check `view(&init) == spec_init`. On mismatch, return a depth-0 `Violation` naming `name`.
     2. **Abstract invariant**: on every newly reached concrete state `s`, evaluate `let a = view(s); a.invariant()?`. On `Err(spec_rule)`, return a `Violation` with the shortest concrete trace to `s` (reporting `spec_rule` or `name` per `## Waiting`).
     3. **Stuttering step simulation**: on every enabled concrete transition `s --e--> s'` (checked alongside `Machine::transition`):
        - Compute `a = view(s)` (reused across outgoing edges of `s`) and `a_next = view(s')`.
        - If `a == a_next`: **stuttering step — allowed immediately** (zero abstract `events()` call).
        - If `a != a_next`: enumerate `a.events(&mut spec_events)` (reusing a scratch `Vec<Spec::Event>` per worker thread) and search for at least one enabled `se` whose `Spec::step(&a, &se, ...)` produces `candidate == a_next` AND passes both `Step::require` and `Spec::transition(&a, &se, &candidate)` (with no broken rule).
        - If no legal abstract step connects `a` to `a_next`, return a `Violation` naming `name` on the shortest concrete trace ending in `s --e--> s'`.
     4. **Abstract quietness & quiet rule**: on every quiet concrete state `s`, compute `a = view(s)`:
        - First enumerate `a.events(&mut spec_events)` and verify that **every offered abstract event is refused** (`Err(Disabled)` from `Spec::step`). If any abstract event is enabled, return a `Violation` naming `name` (the concrete implementation deadlocked in a state where the abstract specification can still make progress).
        - Then evaluate `a.quiet()?`. On `Err(spec_rule)`, return a `Violation` with the shortest concrete trace to `s`.

2. **Soundness with reductions, parallelism, and auditing (`src/audit.rs`, `src/liveness.rs`)**
   - **Single-pass integration**:
     - `check()` supports `.refines(...)` under exact, `.parallel()`, `.fingerprint()`, `.quotient()`, and `.canonical()`.
     - `live()` and `properties()` support `.refines(...)` under exact, `.parallel()`, `.fingerprint()`, and `.quotient()` (matching `Checker`'s existing restriction that `.canonical()` does not support `live()`/`properties()`, `llms.txt:213`).
   - **Audit integration (`src/audit.rs`)**: when `.audit()` (or `.audit_merges()`) is enabled on a checker with `.refines(...)`:
     - Verify `view(s)` is deterministic (`view(s) == view(s)` and `Hash` agrees) and audit `Spec`'s own determinism (`Spec::events`, `Spec::step`, `Spec::invariant`, `Spec::transition`, `Spec::quiet`) on every reached abstract state `view(s)`.
     - Under **`.quotient()` (`C::BISIMILAR`)**: verify that any two concrete states sharing a quotient key project to equal abstract states (`view(s1) == view(s2)`), since a quotient collapses states across the graph and must preserve the refinement projection.
     - Under **`.canonical()` (`Symmetry`, `!C::BISIMILAR`)**: do **not** require `view(s1) == view(s2)` — symmetric concrete states like `[Busy, Idle]` and `[Idle, Busy]` legitimately project to permuted abstract states! Instead, include each state's refinement invariant/quiet verdicts and each outgoing step's refinement simulation verdict inside `Behavior` (alongside concrete `verdict`), so symmetric states are audited to produce identical refinement verdicts (with multiplicity) without rejecting sound symmetries.

### Verification

- Add unit and integration tests in a new `tests/refinement.rs` suite:
  - **Valid stuttering refinement**: multi-step concrete protocol (e.g., buffered queue with internal retries/stutters) refining a tiny abstract `Spec: Machine` — verify `check()`, `live()`, `properties()`, `.parallel()`, and `.quotient()` all pass, and verify composing two named `.refines(...)` specs reports the exact failing spec's `name`.
  - **Symmetric refinement under `.canonical()`**: two interchangeable workers keyed by sorted status (`[Busy, Idle]` / `[Idle, Busy]`) projecting to per-worker abstract state — verify `.canonical(sorted).refines("Workers", ...).audit().check()` passes even though `view(s1) != view(s2)`.
  - **All five failure modes caught with shortest concrete traces**:
    1. Initial-state mismatch (`view(&init) != spec_init`).
    2. Abstract invariant violation (`view(s).invariant()` fails even though concrete `M::invariant()` passes).
    3. Disallowed abstract jump (`view(s) != view(s')` with no enabled legal `Spec::step` connecting them — including when `Spec::step` reaches `view(s')` only via a broken `Spec::transition` or `Step::require`, which MUST be rejected).
    4. Concrete quiet state mapping to a **non-quiet abstract state** (both `M::quiet` and `Spec::quiet` return `Ok(())`, yet `view(s)` still has an enabled abstract event `Deliver` — MUST fail).
    5. Concrete quiet state mapping to a quiet abstract state whose `Spec::quiet()` fails.
  - **Audit catches broken abstraction**: non-deterministic `view`, `.quotient(key)` merging two concrete states with different `view(s)` values, and `.canonical(key)` merging two concrete states with disagreeing refinement verdicts.
  - **Differential oracle test**: on random pairs of concrete and abstract state graphs + random projection maps `view: V_impl -> V_spec`, compare `Checker::refines` against a brute-force explicit-graph refinement oracle verifying exact pass/fail agreement and minimal counterexample trace validity (under both single-thread and `.parallel()`).

## Waiting

- Maintainer: Which `ViolationKind` and `Violation.rule` should refinement failures report?
  - Add `ViolationKind::Refinement` (`#[non_exhaustive]` in `src/error.rs:34`, updating `KINDS` and `kind_str` in `crates/klaw-trace/src/export.rs:535,549`, `KINDS` in `crates/klaw-trace/assets/viewer.js:415`, and the kind table in `crates/klaw-trace/README.md:66`) using the `.refines(name, ...)` name as `Violation.rule` (and returning `spec_rule` when `Spec::invariant` / `Spec::quiet` fails, or `name` for init/step/non-quiet-abstract failures) (Recommended) - makes refinement violations immediately distinguishable from concrete-machine rule failures in programmatic assertions and `klaw-trace` reports while identifying which spec failed.
  - Reuse existing `ViolationKind::{Invariant, Transition, Quiet}` without adding an enum variant (using `name` as `Violation.rule` for init/step/non-quiet-abstract failures and `spec_rule` for abstract invariant/quiet failures) - avoids touching `ViolationKind` and `klaw-trace`, at the cost of conflating concrete rule failures with unsimulated abstract jumps.

- Maintainer: How should `Checker::refines` specify allowed initial abstract states?
  - `Checker::refines(name, spec_init: Spec, view: impl Fn(&M) -> Spec)` checking `view(&init) == spec_init` (Recommended) - matches `klaw::checker(init)`'s single-initial-state ergonomics and covers nearly all protocol refinements with zero boilerplate.
  - Accept an initial predicate `view_init: impl Fn(&Spec) -> bool` (or add a companion `refines_from`) - supports specifications with multiple valid abstract initial states, at the cost of slightly noisier call sites for the common single-init case.

## Related

- [Add reduced-graph merge auditing for replay-backed and infinite-concrete quotients](/quest/m2/quotient-merge-audit.md) - shares reduced-graph merge consistency checking when combining `.quotient()` with `.refines()`
- [Accept owned and borrowed names on coverage goals and Property](/quest/m2/dynamic-goal-and-property-names.md) - coordinates `name` parameter type (`&'static str` vs `Cow<'static, str>`)
- [Complete klaw-trace Source impls and add quotient graph export](/quest/m2/trace-export-sources-and-quotient-graph.md) - `klaw-trace` exports violations produced by `Checker::refines`
