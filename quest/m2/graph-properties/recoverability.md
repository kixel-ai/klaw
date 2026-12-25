# [M] Add Fair-free graph properties and branching-time recoverability

## Goal

Let any `Machine` check branching-time recoverability (`AG EF P`, `AG(Q => EF P)`, and their step-bounded `within(k)` forms) on its state graph without implementing `Fair`, returning a shortest finite trace (`Counterexample::Trace`) to the earliest wedged or out-of-budget state, while letting `Fair` machines mix them into `Checker::live` in one graph pass. First consumers in `moq-dev/moq`: `rs/moq-net/src/reconnect/model/tests.rs` (non-`Fair` model that currently replays one hardcoded 7-step probe-retry sequence from a single found `Probing::Signing` state instead of proving recovery from every reachable failed-probe state), plus `rs/moq-archive/src/consumer/index/model.rs` (`Reader::caught_up`) and `rs/kuic/src/tests/recovery_model.rs` (`Recovery::acknowledged`) to check recovery remains reachable from every state without assuming the outage ends. Full nested CTL and `possibly_fair` are out of scope (finite `Fair` machines in `klaw` are machine-closed, so `EF_fair P` is identical to `EF P`).

## Plan

Settled design choices:

- **API shape**: ✅ Single `Property<'a, M, F = Liveness>` with a `Graph` scope marker and `Checker::properties(&[Property<'_, M, Graph>])` + single-pass `Checker::live(&[Property<'_, M>])` interop (rejected: builder methods on `Checker`, separate `GraphProperty` type, or restricting to `Checker::live` with `M: Fair`).
  - Keep `Property<'a, M>` defaulting to `Property<'a, M, Liveness>` so all `0.7.0` callers and `Vec<Property<'_, M>>` signatures keep compiling unchanged. Use type parameter `F` (not `S`) so it does not collide with `Checker<'a, M, S, C>`.
  - Give Fair-free constructors a generic scope `F` (`pub fn recoverable<'a, F>(...) -> Property<'a, M, F>`, etc.) so Rust infers `Graph` in `.properties(&[...])` and `Liveness` in `.live(&[...])` with zero `.into()` or turbofish, plus `impl<'a, M> From<Property<'a, M, Graph>> for Property<'a, M, Liveness>` for shared helpers.
  - Passing `Fair`-only constructors (`eventually`, `settles`, `leads_to`, `steps_settle`) to `.properties(&[...])`, or calling `.parallel()` / `.canonical()` before `.properties(&[...])`, must fail to compile (mirroring `.live()`).
- **Recoverability scope**: ✅ `AG EF P`, `AG(Q => EF P)`, and step-bounded `within(k)` variants (`recoverable`, `can_reach`, `recoverable_within`, `can_reach_within`) (rejected: unbounded only).

Implementation:

1. **Decouple the internal state graph from `Fair`**: Refactor `src/liveness.rs` (renaming the private `struct Graph` to `StateGraph`, or splitting a shared graph module, so it does not shadow the public `Graph` scope marker) so graph construction, `nodes`, `depth`, and finite-trace replay work for any `M: Machine` without `Fair`. Parameterize edge storage by fairness strategy (`NoFair` storing `u32` targets at 4 bytes/edge; `WithFair` storing `Edge { to, class }` at 8 bytes/edge).
2. **Add `Checker::properties`**: Implement on `Checker<'a, M, Full, C>` (for `C: LiveCanonical<M>`, returning `Result<Report<'a, M>, Error<...>>`), supporting exact-by-default matching, `.fingerprint()`, `.quotient()`, `.cover*()`, `.audit()`, `.max_states()`, and `.max_depth()`. Keep rule checking (`invariant`, `step` rules / `transition`, `quiet`) before property evaluation, matching `live`, and audit property predicate determinism under `.audit()` (and panic loudly on empty `&[]`, matching `live`).
3. **Implement recoverability constructors on `Property<'a, M, F>`**:
   - `Property::recoverable(name, target)` (`AG EF target`, shorthand for `can_reach` with `|_| true`)
   - `Property::can_reach(name, from, target)` (`AG(from => EF target)`)
   - `Property::recoverable_within(name, steps, target)` (`AG EF_{<=steps} target`)
   - `Property::can_reach_within(name, steps, from, target)` (`AG(from => EF_{<=steps} target)`)
   - Evaluate via one reverse-BFS over non-stuttering edges from all reachable `target` states (`rev_dist[s] = 0`), computing exact minimum non-stuttering steps to `target`. Violators are states with `from(s)` and `rev_dist[s].is_none()` (unbounded) or `rev_dist[s].is_none_or(|d| d as usize > steps)` (bounded; `steps == 0` requires `target(s)` directly).
   - Because `nodes` are in BFS visiting order, the first violating index `s` in `0..n` gives a shortest trace from `init` deterministically; replay `path(init, &nodes, s)` into a finite-trace `Violation`.
   - Evaluate recoverability properties in `.live(&[...])` as well (in slice order alongside fair liveness properties on the same `StateGraph`).
4. **Verify**:
   - Exhaustive differential oracle tests over tiny graphs (all edge subsets, self-loops, disconnected/wedged components, `from`/`target` masks, `steps` 0..=4) comparing verdicts, exact trace lengths, and replayed traces against an independent brute-force all-pairs shortest-path oracle.
   - Tests covering `live` interop (mixed fair + recoverability properties in one pass), `.cover()`, exact-by-default and `.fingerprint()`, `.quotient()`, `.audit()`, `Exceeded` bounds, empty `from`/`target` sets, empty `&[]` panic, and `compile_fail` doctests for passing `eventually` to `.properties()` and combining `.parallel()`/`.canonical()` with `.properties()`.
5. **Docs**: Document `Checker::properties`, `Graph`, `Liveness`, and the recoverability constructors in `src/lib.rs` and `skills/klaw/SKILL.md`.

Public API: additive (`Graph`, `Liveness`, `Property<'a, M, F = Liveness>` with default preserving `Property<'a, M>`, `From<Property<'a, M, Graph>> for Property<'a, M, Liveness>`, `Checker::properties`, and four `Property` constructors). Wire: none.

## Related

- [Document, polish, and release klaw 0.7.0](/quest/m1/v0.7/README.md) - builds on the `0.7.0` unified `Machine`, `Checker<'a, M>`, lazy `Report`, `Property<'a, M>`, and boxed `Error` shapes
