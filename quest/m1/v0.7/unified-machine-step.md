# [L] Unify Machine + Explore and replace &mut self + Output with lazy Step context

## Goal

Collapse `Machine` and `Explore` into a single `Machine` trait whose `step(&self, event: Self::Event, cx: &mut Step<'_, Self>) -> Result<(), Disabled>` removes mandatory `type Output`, eliminates silent `spare` state corruption on custom `Eq` when a refused step mutates state, eliminates O(refused) full `Eq` checks, lets steps report step-time rule violations directly without smuggling them through `Output` + `transition`, and formats trace outputs lazily only during trace replay.

Non-goals: changing BFS exploration order, shortest-trace precedence (quiet at depth `d` before step/invariant violations at `d + 1`), or `History` semantics.

## Plan

Settled design choices:

- **Step mutation & refusal purity**: ✅ `fn step(&self, event: Self::Event, cx: &mut Step<'_, Self>) -> Result<(), Disabled>` with lazy `cx.mutate() -> &mut Self` (reusing `spare` via `clone_from(self)` on first access, panicking unconditionally via `cx.dirty` if `Err(Disabled)` is returned after `mutate()` or `replace()`), plus `cx.replace(next: Self)` for pure-functional models (rejected: pure `fn step(&self, ...) -> Result<Self, Disabled>` losing `clone_from` buffer reuse on `Vec`-heavy states; keeping `&mut self` and re-cloning on every refusal).
- **`transition` method**: ✅ Keep defaulted `fn transition(&self, _event: &Self::Event, _next: &Self) -> Result<(), &'static str> { Ok(()) }` alongside `cx.require(cond, rule)` / `cx.rule(res)` inside `step()` so whole-transition post-checks stay clean without `_: &[()]` (rejected: removing `transition` completely).

Implementation:

1. **Single `Machine` trait & `Step<'a, M>` handle (`src/lib.rs`)**:
   - Delete `pub trait Explore` and `Machine::Output`. Move `events(&self, out: &mut Vec<Self::Event>)`, `transition(&self, _event: &Self::Event, _next: &Self) -> Result<(), &'static str>`, and `quiet(&self) -> Result<(), &'static str>` directly onto `pub trait Machine: Clone + Eq + Hash`.
   - Update all `M: Explore` bounds across `src/lib.rs`, `src/liveness.rs`, `src/parallel.rs`, `src/audit.rs`, `src/coverage.rs`, and `src/oracle.rs` to `M: Machine` (so `klaw::checker(init)` fails immediately if `Machine` is incomplete).
   - Implement `pub struct Step<'a, M>` holding `base: &'a M`, `spare: &'a mut Option<M>`, `dirty: bool`, `check_rules: bool`, `broken: Option<&'static str>`, and `outputs: Option<&'a mut Vec<String>>` (non-`None` only during `Replay` / `Trace::Display` / `audit()`).
     - `pub fn mutate(&mut self) -> &mut M`: if `!self.dirty`, sets `dirty = true` and populates `spare` (`clone_from(self.base)` if `Some`, else `Some(self.base.clone())`); returns `&mut M`.
     - `pub fn replace(&mut self, next: M)`: sets `dirty = true` and `*self.spare = Some(next)`.
     - `pub fn rule(&mut self, result: Result<(), &'static str>)`: when `self.check_rules`, records the first `Err(rule)` into `self.broken` (ignored when `check_rules == false` so `find()` continues past broken rules, preserving exact semantics).
     - `pub fn require(&mut self, holds: bool, rule: &'static str)`: shorthand for `if !holds { self.rule(Err(rule)); }`.
     - `pub fn emit<T: fmt::Debug>(&mut self, output: impl FnOnce() -> T)`: runs `output()` and pushes `format!("{:?}", output())` ONLY when `self.outputs` is `Some` (zero allocation during BFS!).
   - Allow a stuttering accepted step that never called `mutate()`/`replace()` (no-op `Ok(())` means next state equals `self` with zero clone!).
   - On `Err(Disabled)`: panic unconditionally if `cx.dirty || cx.broken.is_some() || outputs_pushed` — **never** rely on `*next == state` (eliminates both the custom-`Eq` silent corruption bug and O(refused) full `Eq` checks in both `src/lib.rs` and `src/parallel.rs`).
   - On `Ok(())`: if `cx.broken` is `Some(rule)` (with `rules == true`), report it with identical precedence to `transition()` returning `Err(rule)` (`deeper` at `depth + 1`); otherwise run `state.transition(&event, next)` when `rules == true`.
2. **Update `Replay` & `Step` trace output (`src/lib.rs`)**:
   - `Replay::outputs(&self) -> &[String]` and `TraceStep::outputs: Vec<String>` (rename the trace-materialized struct if needed to avoid colliding with `Step<'_, M>`, e.g. `TraceStep<M>` or `Transition<M>`, keeping names short and clear).
   - `Replay::step` enables `outputs: Some(&mut self.outputs)` and `check_rules: false` so trace formatting captures `cx.emit(...)` deterministically.
3. **Update `audit.rs` & internal tests/examples/benches**:
   - In `src/audit.rs`, run `step` twice with `outputs: Some(...)` and `check_rules: true`, verifying determinism of enabledness, `next == other`, `cx.broken`, `transition`, and emitted output strings; verify `Err(Disabled)` never mutates (`cx.dirty`), records rules, or emits outputs.
   - Update `src/lib.rs` tests, `src/liveness/test.rs`, `tests/audit.rs`, `tests/panic.rs`, `tests/trace.rs`, and `bench/` harnesses.
4. **Verify**:
   - Differential tests (random graphs comparing serial, parallel, exact, fingerprint, and brute-force oracle) confirming identical verdicts, shortest traces, and precedence between `cx.require`/`cx.rule`, `transition`, `invariant`, and `quiet`.
   - Dedicated regression test with a custom `Eq` skipping a field, proving that mutating the skipped field before returning `Err(Disabled)` panics loudly instead of corrupting `spare`.
   - Dedicated test proving `find()` traverses past steps that call `cx.require(false, "Rule")`, and proving `cx.emit` closures are never invoked during a passing `check()` BFS.

Public API: breaking (`Explore` removed; `Machine` unified with `&self` + `&mut Step<'_, Self>`, `Output` removed, `Replay::outputs` returns `&[String]`). Wire: none.

## Related

- [Box and unify Error/Violation and collapse internal search runner](/quest/m1/v0.7/error-and-runner.md) - touches the same serial/parallel step loop
- [Make coverage 1-pass with lazy witnesses and add cover_step](/quest/m1/v0.7/lazy-coverage.md) - step predicates align with the unified `Machine`
