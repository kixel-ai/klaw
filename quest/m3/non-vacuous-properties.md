# [M] Fail loud on vacuous conditional properties and duplicate property names

## Goal

Eliminate silent vacuous passes across all seven conditional `Property` constructors (`leads_to`, `leads_to_within`, `can_reach`, `can_reach_within`, `once`, `historically`, `since`) by failing closed with `Error::Vacuous` whenever a property's antecedent predicate never holds in any reachable state—unless explicitly opted out via `Property::allow_vacuous()`—and reject duplicate property names.

## Plan

- Decided 2026-12-29 (afk, /quest-afk): ✅ **Fail-closed non-vacuity by default with `Error::Vacuous` and `.allow_vacuous()` opt-out** — Seven of thirteen `Property` constructors represent implications (`P => ...`) and currently short-circuit to a silent pass (`None`) in `src/liveness/lasso.rs`, `deadline.rs`, `recover.rs`, and `past.rs` whenever bit 0 (the antecedent `p`/`from`/`when`) never holds in any reachable state. Checking antecedent reachability on `StateGraph::marks` costs zero extra BFS/graph state and turns a top agent-slop failure mode into a loud `Error::Vacuous(Box<Vacuous>)`, while `.allow_vacuous()` supports parametric configurations and randomized differential oracles where unreachable triggers are intentional (rejected: keep silent vacuous passes and rely on manual `.cover(...)` reminders in `SKILL.md`; overload `Error::Uncovered`, which would conflate property trigger names with `.cover*()` goal names; add a separate `ConditionalProperty` type, which would re-introduce `.into()` ceremony in mixed property slices).
- Decided 2026-12-29 (afk, /quest-afk): ✅ **Antecedent-only vacuity check and strict error precedence** — Check only whether the antecedent predicate (`mark(s) & 1 != 0`) holds in at least one reachable state (do not reject `leads_to(p, q)` when `q` already holds alongside `p`, which is valid on fast paths). Preserve strict verdict precedence: safety/quiet rule `Violation` > `Exceeded` > property counterexample `Violation` > `Vacuous` > `Uncovered`, so a real counterexample on property B always wins over property A being vacuous, and vacuous properties are reported before missing `.cover*()` goals (rejected: abort before checking remaining properties for counterexamples; require `p && !q` to be reachable).
- Extend `Error<P>` and `src/error.rs`:
  - Add `pub struct Vacuous { pub stats: Stats, pub properties: Vec<Cow<'static, str>> }` (`#[non_exhaustive]`, `Clone`, `PartialEq`, `Eq`, `Display`, `Debug` matching `Display`, `std::error::Error`) whose `Display` names the vacuous properties, state/depth/quiet counts, and points callers to `.allow_vacuous()` if unreachable triggers are expected.
  - Add `Error::Vacuous(Box<Vacuous>)`, `Error::vacuous(&self) -> Option<&Vacuous>`, `Error::into_vacuous(self) -> Option<Vacuous>`, and include `Self::Vacuous(v) => Some(v.stats)` in `Error::stats(&self)`.
- Extend `Property<'a, M, F>` (`src/liveness.rs`):
  - Track `allow_vacuous: bool` (default `false`) on `Property`.
  - Add `pub fn allow_vacuous(mut self) -> Self` permitting a conditional property (`leads_to`, `leads_to_within`, `can_reach`, `can_reach_within`, `once`, `historically`, `since`) to pass when its trigger predicate holds in no reachable state. Document clearly that unconditional properties (`eventually`, `settles`, `steps_settle`, `recoverable`, `recoverable_within`, `eventually_within`) are never vacuous.
  - Add a helper `Property::is_conditional(&self) -> bool` returning `true` for the seven conditional forms (note `recoverable` and `recoverable_within` construct `Kind::Reaches` with `|_| true`, so distinguish unconditional `recoverable*` from conditional `can_reach*` cleanly rather than relying on `Kind::Reaches` alone).
  - Preserve `allow_vacuous` (and any conditional flag) in `impl From<Property<'a, M, Graph>> for Property<'a, M, Liveness>` (`src/liveness.rs:320-323`) instead of resetting defaults via `Self::new`, and add a regression test converting an `.allow_vacuous()` `Graph` property into `.live(...)`.
- Enforce non-vacuity and unique names in `src/liveness.rs`:
  - Reject duplicate property names up front (before exploring/auditing) with a clear panic (`"duplicate property {name:?}"`), matching duplicate `.cover*()` goal names in `src/coverage.rs`.
  - In `broken()` (after checking every property in registration order for a counterexample and finding none), scan each non-vacuous conditional property `i` for `graph.states().any(|s| graph.marks[i].get(s as usize) & 1 != 0)`; collect every vacuous property's name in registration order and return `Err(Error::Vacuous(Box::new(Vacuous { stats, properties })))` if non-empty.
  - Works identically on 1 and N threads, exact and `.fingerprint()`, and under `.quotient()` and `.canonical()` (since every sound reduction preserves state predicates across keys).
- Update tests, differential oracles, and docs:
  - Opt into `.allow_vacuous()` in randomized graph differential suites (`src/oracle.rs`, `tests/tlc_oracle.rs`, `tests/common/liveness/`, `tests/integration/{liveness,past,deadline,recover,quotient,audit}.rs`) where generated random graphs can legitimately lack any trigger state.
  - Add unit and integration tests covering all seven conditional constructors: vacuous failure returns `Error::Vacuous` with exact names in registration order; `.allow_vacuous()` passes; a violation on a later property beats an earlier vacuous property; `Vacuous` beats `Uncovered`; duplicate property names panic; 1-thread and parallel runs agree; `.quotient()` and `.canonical()` agree with exact search.
  - Update `examples/`, `eval/cold-start/`, `README.md`, `llms.txt`, `skills/klaw/SKILL.md`, and rustdoc.
- Verify with `nix develop --command quest gate just ci`, `just tlc-oracle`, `just eval-check`, and `just site-check`.

## Related

- [/quest/m2/canonical-graph-properties.md](/quest/m2/canonical-graph-properties.md) - `.canonical().properties()` shares `StateGraph::marks` and benefits identically from non-vacuity checks
- [/quest/m3/checker-api-ergonomics.md](/quest/m3/checker-api-ergonomics.md) - companion `0.9.0` property registration ergonomics
- [/quest/m3/release-0-9-0.md](/quest/m3/release-0-9-0.md) - ships this breaking change in `0.9.0`
