# [M] Add step-bounded liveness deadlines (within)

## Goal

Check universal step-bounded deadlines (`within(k)` for `eventually` and `leads_to`) on the state graph without adding step counters to `Machine` state or modeling wall-clock time, returning a shortest finite counterexample trace whenever an execution can exceed `k` non-stuttering steps or stall in a dead-end state before reaching the target. First consumers in `moq-dev/moq`: `rs/moq-relay/src/auth/refresh/model.rs` (`Watch`, which checks unbounded `leads_to` for revocation/expiry propagation to the watcher) and `rs/moq-webrtc/src/ice/agent/model.rs` (`State`, which checks unbounded `leads_to` on `FailedDrainsOutboxThenErrors`), where step deadlines catch regressions that add extra poll/drive cycles without inflating model state with step counters.

## Plan

Settled design choices:

- **API shape**: ✅ Add `Property::eventually_within<'a, F>(name, steps, target)` and `Property::leads_to_within<'a, F>(name, steps, from, target)` on `Property<'a, M, F>`, usable on any `Machine` via `Checker::properties` and mixed into `Checker::live` in one graph pass (rejected: a `.within(k)` method on `Property`, which would allow invalid combinations on `settles`/`once` at compile time).
- **Stuttering semantics**: ✅ Non-stuttering progress semantics, uniform across `Machine` and `Fair` (rejected: failing on unfair-only stuttering states under `Fair`). Concrete self-loops (`next == state`) are ignored (as in `StateGraph::step`), while recorded intra-class quotient self-edges count as non-stuttering steps (so a singleton quotient state with an intra-class self-edge has `max_len = usize::MAX`); a `!target` state with no outgoing non-stuttering edge (`out(u).is_empty()`, covering both quiet and concrete-self-loop-only states) is stuck and fails the deadline if reachable in `< steps` non-stuttering steps from `init`/`from`. Pair with `Property::leads_to` under `live` to additionally rule out infinite stuttering permitted by fairness at non-quiet states.

Implementation:

1. **Algorithm ($O(|V| + |E|)$ graph analysis, independent of `steps`; counterexample reconstruction and replay scale with trace length)**:
   - Work in the `!target` subgraph $G_{\neg q}$ over non-stuttering edges.
   - Start states are `{0}` (if `!target(0)`) for `eventually_within`, or all reachable `s` with `from(s) && !target(s)` for `leads_to_within`.
   - If `steps == 0`: any start state immediately violates with shortest trace `path(init, &nodes, s)` (pick first start in BFS index order).
   - For `steps > 0`:
     - **Stuck violations** (reaching a dead-end `!target` state in `< steps`): reverse-BFS in $G_{\neg q}$ from all states with `!target(w) && graph.out(w).is_empty()`, recording `stuck_dist[u]` and next-hop `(next_state, edge)` toward the stuck state. A start `s` has a stuck violation of total trace length `depth[s] + stuck_dist[s]` whenever `stuck_dist[s] < steps`.
     - **Length-`steps` violations** (taking `steps` non-stuttering steps in $G_{\neg q}$): run Tarjan SCC on $G_{\neg q}$ (reusing `Tarjan`, which emits SCCs in reverse topological order). Any multi-node SCC (`scc.len() > 1`) or singleton SCC with a recorded quotient self-edge has `max_len[u] = usize::MAX`; any acyclic singleton SCC `u` has `max_len[u] = max_{(u,v) in G_{\neg q}} (1 + max_len[v])` (saturating, `0` if no edge stays in $G_{\neg q}$). A start `s` violates whenever `max_len[s] >= steps`, with total trace length `depth[s] + steps`.
   - Pick the start `s` and candidate (stuck vs length-`steps`) minimizing total trace length (deterministic tie-breaking by start index, then stuck before length-`steps`, then edge order).
   - **Trace reconstruction**: prefix `path(init, &nodes, s)`, then either follow `stuck_next` hops to the dead-end state or greedily walk `steps` edges `(u, e) -> v` in $G_{\neg q}$ picking the first edge with `max_len[v] >= rem - 1`, replaying concrete events into a finite-trace `Violation`.
2. **Verify**:
   - Exhaustive differential oracle tests over tiny graphs (including cycles in `!target`, quiet and self-loop-only dead ends, `steps` 0..=5, `from` overlapping `target`, multiple `from` triggers at different depths) comparing verdicts, exact shortest trace length, and replayed traces against an independent brute-force path enumerator.
   - Tests confirming $O(|V| + |E|)$ behavior with large `steps` on passing acyclic models, `live` interop, `.cover()`, exact-by-default and `.fingerprint()`, `.quotient()` (including intra-class self-edges), and `.audit()`.
3. **Docs**: Document `eventually_within` and `leads_to_within` (including non-stuttering semantics and pairing with `leads_to` under `Fair`) in `src/lib.rs` and `skills/klaw/SKILL.md`.

Public API: additive (`Property::eventually_within`, `Property::leads_to_within`). Wire: none.

## Required

- [Add Fair-free graph properties and branching-time recoverability](/quest/m2/graph-properties/recoverability.md) - introduces `Property<'a, M, Graph>` and `Checker::properties`
