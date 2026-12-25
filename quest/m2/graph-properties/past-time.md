# [M] Add zero-blowup past-time history rules (once, historically, since)

## Goal

Check history-dependent safety rules (`when => once(earlier)`, `when => historically(always_so_far)`, and `when => since(kept, since_when)`) on the unmodified state graph with zero state-space multiplication and shortest finite counterexample traces, so state-graph models can assert temporal-ordering invariants without adding ghost witness booleans to `Machine` state. First consumers in `moq-dev/moq`: `rs/moq-tokio/src/connection/handover.rs` (`Connection`, which strips `lifecycle_revision` and normalizes `connects`/`ended` specifically to keep its state space small) and `rs/moq-webrtc/src/ice/agent/model.rs` (`State`), letting both check phase-ordering and post-trigger history rules (e.g. reporting/retiring only after entering the required prior phase, or staying drained `since` failing) without adding ghost flags that multiply reachable states. Arbitrary nested past/future LTL and `prev_distinct` (already covered by `Machine::transition` / `Step::require`) are out of scope.

## Plan

Settled design choices:

- **API shape**: ✅ Add `Property::once<'a, F>(name, when, earlier)`, `Property::historically<'a, F>(name, when, always_so_far)`, and `Property::since<'a, F>(name, when, kept, since_when)` on `Property<'a, M, F>`, usable on any `Machine` via `Checker::properties` and mixed into `Checker::live` in one graph pass.
- **Operator set & `since` semantics**: ✅ All three (`once`, `historically`, `since`) with standard non-strict LTL+Past `since`: `since(kept, since_when)` holds at $s_m$ iff $\exists j \in [0, m]$ such that `since_when(s_j)` and $\forall k \in (j, m]$ `kept(s_k)` (so `since_when` itself need not satisfy `kept`, and `since_when(s_m)` satisfies `since` immediately; rejected: dropping `since`). All three are stutter-invariant.

Implementation:

1. **Algorithms ($O(|V| + |E|)$ on the unmodified state graph, zero product-state blowup)**:
   - Record predicate marks per state in `StateGraph::marks` (using 2 bits for `once`/`historically`, 3 bits for `since`).
   - **`once(name, when, earlier)` (`[](when => once(earlier))`)**:
     - Violated iff a path from `init` staying strictly in `!earlier` reaches a `when` state.
     - If `earlier(0)`, holds immediately. Otherwise BFS from `0` over edges staying in `!earlier`; the first popped state `u` with `when(u)` yields the shortest counterexample trace.
   - **`historically(name, when, always_so_far)` (`[](when => historically(always_so_far))`)**:
     - Violated iff a path from `init` visits some `!always_so_far` state and then reaches a `when` state (including at that same state).
     - Depth-ordered multi-source BFS (reusing the sorted-seed merge pattern from `LeadsTo` in `Search::stems` (`src/liveness/lasso.rs`)) seeded with every reachable `s` where `!always_so_far(s)` at `dist[s] = depth[s]`, expanding over all edges; the first popped state `u` with `when(u)` yields the exact shortest counterexample trace (`init -> ... -> seed -> ... -> u`).
   - **`since(name, when, kept, since_when)` (`[](when => since(kept, since_when))`)**:
     - Violated iff a path from `init` reaches `when(s_m)` while either staying in `!since_when` from `init`, or visiting some `!since_when(s_k) && !kept(s_k)` and then staying in `!since_when` through `s_m`.
     - Depth-ordered multi-source BFS restricted to the `!since_when` subgraph, seeded with `0` at `dist[0] = 0` (if `!since_when(0)`) and every reachable `s` with `!since_when(s) && !kept(s)` at `dist[s] = depth[s]`. The first popped state `u` with `when(u)` yields the exact shortest counterexample trace.
   - Replay prefix `path(init, &nodes, seed)` followed by the BFS suffix hops into a finite-trace `Violation`.
2. **Verify**:
   - Exhaustive differential oracle tests over tiny graphs comparing all three algorithms against an independent **explicit product-automaton `(state, past_monitor_bit)` BFS oracle** (verifying identical pass/fail verdict, exact shortest counterexample trace length, and trace replay — proving the zero-blowup graph reduction is 100% equivalent to a product monitor).
   - Edge cases: `init` triggering immediately, `since_when` re-arming after `!kept`, `when` and `since_when` holding on the same state, `live` interop, `.cover()`, exact-by-default and `.fingerprint()`, `.quotient()`, and `.audit()`.
3. **Docs**: Document `once`, `historically`, and `since` in `src/lib.rs` and update `skills/klaw/SKILL.md` (pointing the "avoid ghost witness booleans" note to these operators).

Public API: additive (`Property::once`, `Property::historically`, `Property::since`). Wire: none.

## Required

- [Add Fair-free graph properties and branching-time recoverability](/quest/m2/graph-properties/recoverability.md) - introduces `Property<'a, M, Graph>` and `Checker::properties`
