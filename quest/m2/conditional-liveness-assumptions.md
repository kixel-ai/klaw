# [M] Add eventual-stability and recurrence assumptions to liveness properties

## Goal

Let lasso-form liveness `Property` specs (`eventually`, `settles`, `leads_to`, `steps_settle`, and `until` once added) express conditional assumptions directly instead of forcing models to add ghost boolean latches, disable faults for `.live()`, or duplicate check suites:
- Eventual state stability (`<>[]P`): `.assuming_settles(pred)` — evaluate the property only over fair behaviors that eventually remain in states where `pred(state)` holds forever.
- Eventual step stability (`<>[][A]_vars`): `.assuming_steps(pred)` — evaluate the property only over fair behaviors whose eventual cycle takes only transitions satisfying `pred` (stuttering always permitted).
- Infinitely often state/step recurrence (`[]<>P` / `[]<><<A>>_vars`): `.assuming_often(pred)` / `.assuming_often_steps(pred)` — evaluate the property only over fair behaviors whose eventual cycle visits a matching state (or takes a matching real transition) infinitely often.

Non-goals: full nested LTL / Buchi automata beyond the fairness-assumption fragment (`<>[]` / `[]<>` over states and transitions), assumptions on bounded-deadline / reachability / past-time properties (`*_within`, `recoverable*`, `can_reach*`, `once`, `historically`, `since`), or adding runtime overhead to properties without assumptions.

## Plan

### Friction observed in real downstream models

Downstream protocol models routinely need conditional liveness such as *"once faults/churn stop, progress finishes"* (`<>[]!Fault => <>Done`) or *"if a condition holds infinitely often, recovery completes"* (`[]<>Healthy => <>Synced`). Without assumptions on `Property`, authors fall back to unsound workarounds or state-space bloat:
- `moq-dev/moq` `rs/moq-archive/src/producer/model.rs:58, 129, 152, 162, 196-204` adds a ghost `healthy: bool` field and a synthetic fair `Step::Heal` event solely to simulate `<>[]!Crash /\ <>[]!ReadError`, multiplying the reachable state space.
- `moq-dev/moq` `rs/kuic/src/connection/streams/lease/model.rs:647-652` skips `.live()` entirely whenever `reopen == true`, because `Pass`/`Again` can alternate forever and the checker cannot express `<>[]!Again => <>AllEnd`.
- `kixel-ai/rattle2` `generated/moq_relay/tests/handoff.rs:468-478` instantiates a separate fault-free world for `.live()` instead of checking recovery on the fault-injecting model under an eventual-quiescence assumption.
- Multiple downstream production models (webhook recovery, admission control, overlay routing, fleet reconciliation) similarly disable crash injection before `.live()`, duplicate whole BFS runs under separate assumption regimes, or artificially cap fault/edit counts just to force churn to terminate.

### Concrete design

1. **Chainable assumption builders restricted to lasso-form properties (`src/liveness.rs:271-595`)**
   - Store optional state-assumption and step-assumption predicates on `Property<'a, M, Liveness>` (zero allocation/storage when none are attached).
   - Add chainable builders returning `Self` (multiple calls compose conjunctively):
     - `.assuming_settles(pred)` (`<>[]P`): state predicate `Fn(&M) -> bool + Sync + 'a`.
     - `.assuming_often(pred)` (`[]<>P`): state predicate `Fn(&M) -> bool + Sync + 'a`.
     - `.assuming_steps(pred)` (`<>[][A]_vars`): step predicate (exact signature per `## Waiting`).
     - `.assuming_often_steps(pred)` (`[]<><<A>>_vars`): step predicate (exact signature per `## Waiting`).
   - **Never silently ignore assumptions on non-lasso properties**: `Property<'a, M, Liveness>` also includes non-lasso queries (`Query::Missed`, `Query::Past`, `Query::Wedged` in `src/liveness.rs:301` — i.e., `eventually_within`, `leads_to_within`, `recoverable`, `can_reach`, `recoverable_within`, `can_reach_within`, `once`, `historically`, `since`), which never run the fair-component lasso search. Enforce at construction time (per `## Waiting`: panic immediately in `.assuming_*()` when `!matches!(self.query, Query::Lasso(_))`, or gate the builders behind a lasso-only type) so an assumption can never be silently dropped.
   - Record state-assumption bits in `StateGraph::marks` alongside existing property state marks, and step-assumption bits per edge in `StateGraph` (extending the compact edge-bit storage already used by `steps_settle` at `src/liveness.rs:351`).

2. **Exact fair-component and cycle-synthesis semantics (`src/liveness/fair.rs`, `src/liveness/lasso.rs`, `src/liveness.rs`)**
   - **Stems are unrestricted**: stems may freely traverse states and steps that violate `<>[]` assumptions before entering the eventual fair component. Only the cycle itself is restricted.
   - **Dedicated split for assumed `settles` and `steps_settle` (`src/liveness.rs:312`, `src/liveness/lasso.rs:24, 100`)**: `Query::everywhere` MUST return `false` whenever a property carries any assumption, so `Property::settles` and `Property::steps_settle` run their own assumption-filtered `fair::split` instead of reusing the unassumed whole-graph `lasso::everywhere` components.
   - Restrict the searched subgraph passed to `fair::split` (`src/liveness/fair.rs:20-64`):
     - Exclude from `SEARCHED` every state violating any `<>[]P` assumption (same mechanism already used to restrict `SEARCHED` to `!Q` for `leads_to`).
     - Thread an edge-filter predicate through `peel` (`src/liveness/fair.rs:75-115`), `Split`, and `Tarjan` so SCC decomposition traverses only edges satisfying every `<>[][A]_vars` assumption.
     - **Critical fairness soundness rule in `Tally::count` (`src/liveness/fair.rs:287`) and `alone` (`src/liveness/fair.rs:118`)**: `enabled[c]` MUST still inspect ALL outgoing edges in `graph.out(s)` (including edges excluded by `<>[][A]_vars`!), while `taken[c]` inspects only allowed internal edges within the component. Otherwise, excluding an assumed-absent fault edge would falsely make a fair class look disabled.
     - **0-step stutter components (`alone`)**: a single-state stutter cycle at `s` satisfies:
       - `<>[]P` iff `P(s)` holds (already enforced by `SEARCHED`),
       - `<>[][A]_vars` vacuously (a stutter takes no action step),
       - `[]<>P` iff `P(s)` holds,
       - `[]<><<A>>_vars` NEVER (a real transition satisfying `A` must occur infinitely often, so a pure stutter cannot satisfy a step-recurrence assumption).
   - **Recurrence assumptions (`[]<>P` and `[]<><<A>>_vars`) and filtered `lasso::cycle` (`src/liveness/lasso.rs:368-460`)**:
     - After `fair::split`, discard any fair component that fails to contain at least one state satisfying each `[]<>P` or at least one allowed internal edge satisfying each `[]<><<A>>_vars` (and for `[]<><<A>>_vars`, disallow 0-step stutter components).
     - In `lasso::cycle`, apply the exact same `<>[][A]_vars` edge filter to: (a) the cycle's `taken` class tally, (b) its BFS traversal of internal component edges, and (c) its closing edge lookup — so the synthesized cycle never takes an excluded edge even when one exists inside the component.
     - Extend `Visit` in `lasso::cycle` with recurrence obligations (`Visit::StateAssumption(k)` / `Visit::StepAssumption(k)`) pushed onto `todo`, so the synthesized cycle visits every assumed `[]<>P` state and `[]<><<A>>_vars` transition as well as every enabled fair class.
     - Preserve exact semantics across all supported lasso properties: `eventually`, `settles`, `leads_to`, `steps_settle` (and `until` once added) — e.g., `leads_to(P, Q).assuming_settles(A)` looks for a reachable `P` followed by a path inside `!Q` into a fair component contained in `!Q /\ A` (`P` itself need not satisfy `A`).
   - Ensure full compatibility with `.parallel()`, `.quotient()`, `.fingerprint()`, and `Checker::audit()` (`src/audit.rs:160-200` checks determinism of every assumption predicate and key agreement under reduced matching).

### Verification

- Add differential tests in `tests/tlc_oracle.rs` comparing `klaw` against TLC on random and hand-crafted fair state graphs for:
  - `<>[]P => (R ~> Q)` where `R` occurs *before* `P` stabilizes (verifying stems can leave `P`).
  - `<>[][A]_vars => (R ~> Q)` where a fair class `C` is enabled only via an excluded `!A` edge (verifying `Tally::count` still treats `C` as enabled), and where a fair component contains both allowed and excluded internal edges (verifying `lasso::cycle` never uses an excluded edge).
  - `Property::settles(ok).assuming_steps(no_crash)`, `Property::settles(ok).assuming_settles(p)`, and `Property::steps_settle(a).assuming_steps(no_crash)` (verifying they bypass the unassumed shared `everywhere` split).
  - `[]<>P => (R ~> Q)` and `[]<><<A>>_vars => (R ~> Q)` including 0-step stutter exclusion, `eventually` with assumptions, and multi-assumption conjunctions under weak and strong fairness, verified under exact single-thread, `.parallel()`, and `.quotient()`.
- Add unit tests verifying that attaching an assumption to a non-lasso property (`leads_to_within`, `eventually_within`, `recoverable`, `once`, `since`) is rejected loudly rather than silently ignored.
- Replay every counterexample lasso produced in tests against the machine and assert the cycle stays inside every `<>[]P` state, takes only `<>[][A]_vars` edges, visits every `[]<>P` state and `[]<><<A>>_vars` edge at least once, and satisfies every `Fair` class.

## Waiting

- Maintainer: What predicate signature should `.assuming_steps(...)` and `.assuming_often_steps(...)` take?
  - `Fn(&M, &M::Event, &M) -> bool + Sync + 'a` (Recommended) - lets downstream models write `.assuming_steps(|_, e, _| !matches!(e, Event::Crash(_)))` directly with zero ghost fields; requires scoping the step-assumption methods under `impl<'a, M: Machine> Property<'a, M, Liveness>`, keeping `Property<'a, M, F>`'s type parameters unchanged.
  - `Fn(&M, &M) -> bool + Sync + 'a` - matches `Property::steps_settle` (`src/liveness.rs:351`) without touching `M::Event`, at the cost of forcing callers to encode event kinds into state whenever two distinct events share the same `(before, after)` pair (e.g., a failed crash/retry that leaves state unchanged).

- Maintainer: How should assumptions be prevented on non-lasso `Property<'a, M, Liveness>` forms (`*_within`, `recoverable*`, `can_reach*`, `once`, `historically`, `since`)?
  - Panic immediately in `.assuming_*()` when called on a non-lasso `Property` with a clear message listing supported lasso forms (Recommended) - keeps `&[Property<'_, M>]` homogeneous so callers can mix assumed lasso properties with deadlines and past-time properties in one `Checker::live(&[...])` slice while guaranteeing no assumption is ever silently ignored.
  - Introduce a distinct lasso-property type (with `Into<Property<'a, M, Liveness>>`) so `.assuming_*()` is a compile-time error on non-lasso forms - catches misuse at compile time, at the cost of `.into()` boilerplate in mixed `live(&[...])` property lists.

## Related

- [Explain why liveness counterexample lassos are fair and mark cycle boundaries](/quest/m2/lasso-fairness-explanation.md) - surfaces fairness explanations on liveness lassos; assumptions can be reflected in the same diagnostic summary
- [Add weak_until and until temporal properties](/quest/m2/weak-until-and-strong-until-properties.md) - composes naturally with liveness assumptions on `Property::until`
