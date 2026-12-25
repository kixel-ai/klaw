# [M] Support overlapping and next-state fairness in Fair::fairness

## Goal

Let `klaw` liveness models express overlapping TLA+ fairness formulas (such as `WF_vars(Next) /\ SF_vars(Deliver)`) and outcome-dependent fairness faithfully against TLA+/TLC semantics without silent false-negative over-constraining, while keeping single-class models zero-allocation and zero extra `StateGraph` memory per edge, landed ahead of `klaw 0.7.0` so downstream consumers migrate once.

Non-goals: supporting arbitrary nested LTL formulas beyond `klaw`'s `Property` constructors; migrating downstream repositories inside this PR (already tracked in `moq-dev/moq#13922`, `moq-dev/kodecs#563`, `kixel-ai/moq.pro#7563`, and `kixel-ai/rattle2#324`).

## Plan

Settled design choices:

- **API shape & 0.7.0 timing**: ✅ Unify on a sink parameter mirroring `Machine::events(&self, out: &mut Vec<Self::Event>)`: `fn fairness(&self, event: &Self::Event, next: &Self, out: &mut Vec<Fairness<Self::Class>>)` landed before `0.7.0` so `quest/m1/v0.7/README.md` (PR #85) ships one cohesive breaking release alongside `fixed-schedule-step.md` (rejected: RPITIT `-> impl IntoIterator<Item = Fairness<Self::Class>>`, which trips rustc's warn-by-default `refining_impl_trait` lint on concrete `-> Fairness<C>` impls and forces uniform match-arm types; shipping `0.7.0` as-is and breaking `Fair` again in `0.8.0`; adding a duplicate `extra_fairness` method; docs-only warning). Reusing one scratch `Vec` across the search keeps single- and multi-class models zero-allocation per step, cleanly handles 0, 1, or N classes across heterogeneous match arms, and avoids any lint suppressions.
- **Single-class zero-overhead storage**: ✅ Keep `StateGraph::classes: Packed` for 0–1 classes per edge and spill only edges emitting `>= 2` distinct classes into a sparse overflow table (rejected: unconditionally widening every edge to an offset + class list).

### Implementation

1. **`Fair::fairness` sink signature (`src/liveness.rs`)**:
   - Update `Fair::fairness` to mirror `Machine::events(&self, out: &mut Vec<Self::Event>)`:
     ```rust
     fn fairness(&self, event: &Self::Event, next: &Self, out: &mut Vec<Fairness<Self::Class>>);
     ```
     - Unfair steps leave `out` untouched (or push `Fairness::Unfair`, which `klaw` ignores so `out.push(match ...)` ergonomics stay clean).
     - Single-class steps push one `Fairness::Weak(c)` / `Fairness::Strong(c)`.
     - Overlapping steps push/extend multiple promises (e.g., `out.extend([Fairness::Weak(Class::Next), Fairness::Strong(Class::Deliver)])`), and can inspect `next`.
   - Update `Scope<M>` (`Liveness` and `Graph`) to pass a reusable scratch `Vec<Fairness<Self::Class>>` (cleared before each call), skipping `Fairness::Unfair`, deduplicating repeated identical classes on a single step, and panicking if the same class is promised both weak and strong on one step or across states.
2. **Zero-overhead multi-class `StateGraph` (`src/liveness/graph.rs`, `src/liveness.rs`)**:
   - Keep `classes: Packed` storing `0` (no classes) or `first_class + 1` (the first class of the edge).
   - Add sparse overflow storage (e.g., `extra_index: hashbrown::HashMap<usize, (u32, u32)>` + `extra_classes: Packed`, or sorted edge-index `Vec` + `Packed`) populated **only** when an edge carries `>= 2` distinct classes; on single-class models the overflow structure stays empty (0 bytes/edge, one always-predicted-false emptiness check).
   - Expose `StateGraph::classes(&self, edge: usize) -> impl Iterator<Item = usize> + '_` (and keep `has_classes(&self, edge: usize) -> bool` / `enables(&self, state: u32, class: usize) -> bool`).
3. **Update fair-SCC, lasso, replay, and audit consumers**:
   - `src/liveness/fair.rs`: update `alone(state)` (`graph.out(state).all(|e| !graph.has_classes(e))`), `Tally::count` (iterate `for c in graph.classes(e)`), and `Starved::Strong` state pruning (`graph.out(s).any(|e| graph.classes(e).any(|c| starved[c]))`).
   - `src/liveness/lasso.rs`: update `Search::cycle` (`taken`/`enabled` collection and `at_edge` check `graph.classes(e).any(|x| x == c)`).
   - `src/liveness.rs` (`Replay::run` & `Hop`): record each hop's sorted/canonical class set (`Small` inline single class or `Vec<usize>`) and match the replayed step's deduplicated class set in `hop()`.
   - `src/audit.rs` (`Promises`): collect all classes pushed by `F::promise(state, event, next, &mut buf)`, assert determinism across repeated calls (comparing canonical sets), assert weak/strong strength consistency across every class, and store canonical sorted `Vec<(usize, String)>` in `Observed` for `.quotient()` bisimulation checks.
4. **Docs, examples, and `SKILL.md`**:
   - Update all internal tests, doctests, `bench/` harnesses, `src/liveness.rs` docs, and `skills/klaw/SKILL.md` with an example of overlapping `WF(Next) /\ SF(Deliver)` fairness and next-state-dependent fairness.

### Verification

- Add a direct regression test for the canonical `WF_pc(Next) /\ SF_pc(Loop)` counterexample (`0 <-> 1` via `Loop`, `0|1 -> 2` via `Exit`): verify `klaw` finds the `0 -> 1 -> 0` fair lasso breaking `<>(pc = 2)` when `Loop` pushes `[Weak(Next), Strong(Loop)]` and `Exit` pushes `Weak(Next)`, whereas splitting into disjoint `Weak(Exit)` passes.
- Add next-state-dependent fairness tests (e.g., same `Event::Recv` pushing `Strong(Deliver)` when `next.delivered` vs nothing when dropped) and duplicate/conflicting class tests (dedup same strength; panic on weak+strong conflict on the same step or across steps).
- Extend `src/liveness/test.rs`'s brute-force `oracle()` and random-graph tests (including `src/liveness/test/quotient.rs`) to assign 0–3 overlapping `WF`/`SF` classes per edge and verify exact agreement with brute force across exact, `.fingerprint()`, `.quotient()`, and `.audit()`.
- Verify single-class `bench/state-matching` `abp` liveness peak RSS does not regress.
- Run `just ci` (`cargo clippy --all-targets -- -D warnings` with zero lint suppressions).

Public API: breaking change to `Fair::fairness` (adds `next: &Self` and `out: &mut Vec<Fairness<Self::Class>>` parameters, mirroring `Machine::events`), batched into `0.7.0`. Wire: none.

## Related

- [Unlock .parallel().live() with parallel deterministic CSR construction](/quest/m1/engine-scaling/parallel-live.md) - parallel CSR edge annotation will consume `Fair::fairness`'s sink (one reusable scratch `Vec` per worker) and multi-class `StateGraph`
- [Automated TLC differential oracle](/quest/m1/tlc-differential-oracle.md) - cross-checks overlapping `WF`/`SF` fairness directly against TLC
