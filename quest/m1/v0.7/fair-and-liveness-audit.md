# [M] Redesign Fair with Fairness enum, audit liveness contracts, and forbid empty live()

## Goal

Replace `Fair::fairness` + `Fair::strong` with a single `Fairness<C>` enum (`Unfair` / `Weak(C)` / `Strong(C)`, panicking on conflicting strength for the same class), audit `Fair` and `Property` predicates under `.audit()`, panic loudly on vacuous `.live(&[])`, and relax `Property`'s `'static` bound to `Property<'a, M>` so temporal predicates can borrow local test state.

Non-goals: changing weak/strong fairness TLA+ semantics or Tarjan SCC lasso extraction; adding Fair-free graph properties (tracked in `/quest/m2/graph-properties/README.md`).

## Plan

Settled design choices:

- **Fairness representation**: ✅ Replace `Option<Self::Class>` + `fn strong(class: &Self::Class) -> bool` with `pub enum Fairness<C = ()> { Unfair, Weak(C), Strong(C) }` returned by `Fair::fairness(&self, event: &Self::Event) -> Fairness<Self::Class>`, keying classes by `C` and panicking if one class `C` is returned as both `Weak` and `Strong` in the same run (eliminates split-brain `WF`→`SF` drift like negated `!matches!` in `strong()` and deletes `fn strong` from all 32 downstream `impl Fair`).
- **Forbidding vacuous `.live(&[])`**: ✅ Keep slice ergonomics `live(self, properties: &[Property<'_, M>])` and panic loudly (`assert!(!properties.is_empty(), ...)`) when empty (rejected: compile-time non-empty signature `(first, rest)` which hurts passing shared `[Property; N]` slices and loops).

Implementation:

1. **`Fairness<C>` enum and simplified `Fair` trait (`src/liveness.rs`, re-exported from `src/lib.rs`)**:
   - Define `#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)] pub enum Fairness<C = ()> { Unfair, Weak(C), Strong(C) }`.
   - Change `Fair` to have only `type Class: Clone + fmt::Debug + Eq + Hash;` and `fn fairness(&self, event: &Self::Event) -> Fairness<Self::Class>;` (remove `fn strong`).
   - In `Graph::class` (`src/liveness.rs`), take `(class: M::Class, strong: bool)`. When `class` is already in `self.classes`, assert `self.strong[index.index()] == strong` with a clear panic message naming `{class:?}` so mixed weak/strong promises on the same class fail loud.
   - In `Graph::replay` (`src/liveness.rs:671`), assert determinism clearly when looking up `state.fairness(&event)` in `self.classes` (instead of panicking with an opaque `HashMap` key-not-found error).
2. **Relax `Property` lifetime & forbid empty `.live(&[])` (`src/liveness.rs`, `src/coverage.rs`)**:
   - Parameterize `Property<'a, M>` with `Predicate<'a, M> = Box<dyn Fn(&M) -> bool + 'a>` and `StepPredicate<'a, M> = Box<dyn Fn(&M, &M) -> bool + 'a>`, updating `eventually`, `settles`, `leads_to`, and `steps_settle` to accept `+ 'a` closures.
   - Assert `!properties.is_empty()` at the entry of `Checker::live` (both plain and covered, before `validate()` or graph allocation) with a clear message directing rules-only callers to `check()`.
3. **Audit `Fair` and `Property` contracts under `.audit()` (`src/audit.rs`, `src/liveness.rs`, `src/coverage.rs`)**:
   - Extend `Checker::validate` (or pass an optional liveness-audit hook from `live()`) so `.audit().live(&properties)` evaluates:
     - every `Property` state predicate twice on every valid state and asserts agreement;
     - on every non-stuttering enabled step `(state, event, next)`, `state.fairness(&event)` twice (asserting identical `Fairness<M::Class>` AND consistent strength per `M::Class` across states) and every `StepsSettle` predicate twice (asserting agreement).
   - Wrap audited `fairness` and `Property` calls with panic context (`guard(...)`) matching `tests/panic.rs`.
4. **Verify**:
   - Differential oracle tests in `src/liveness/test.rs` updated to `Fairness<C>` (simplifying `Walk`'s `Promise` and `Link`'s doctest).
   - Tests in `tests/audit.rs` proving `.audit().live(&props)` catches nondeterministic `fairness()`, conflicting `Weak(c)` vs `Strong(c)` on one class `c`, nondeterministic `eventually`/`settles`/`leads_to` state predicates, and nondeterministic `steps_settle` predicates.
   - Tests confirming `.live(&[])` panics loudly, and doctest/unit test confirming `Property<'_, M>` borrows a local variable without `.clone()`/`move`.

Public API: breaking (`Fairness<C>` added; `Fair::strong` removed; `Fair::fairness` returns `Fairness<Self::Class>`; `Property<'a, M>` gains lifetime `'a`; `.live(&[])` panics). Wire: none.

## Related

- [Fix audit() unbounded canonical loop and add bounded audit](/quest/m0/audit-canonical-bounds.md) - shared `src/audit.rs` preflight
- [Default to exact matching and add fair bisimulation .quotient()](/quest/m1/v0.7/exact-default-and-quotient.md) - builds fair-bisimulation audit on `Fairness<C>`
- [Graph properties without fairness](/quest/m2/graph-properties/README.md) - extends `Property<'a, M, F>` after `0.7`
