---
name: klaw
description: Model-check production Rust state machines with the klaw crate. Use when asked to find or prove invariants, check ordering or concurrency bugs, verify liveness, or compare two implementations of a protocol or state machine in Rust.
---

# klaw

[klaw](https://docs.rs/klaw/) exhaustively checks every reachable state of a pure Rust state machine, or every event
history up to a depth, and returns a shortest counterexample. A pass is worth only what the model covers, so most of
this skill is about proving the model is not vacuous.

## Workflow

For each rule, in order of how much a violation would cost in production:

1. **Name the rule** in one sentence against production behavior, such as "the reader is never owed a group the writer
   dropped". Skip rules the type system already enforces; an example-based test covers a few orders, not every one.
2. **Pick a mode** (below) and build the model in the production crate's tests, calling the shipped functions. Add
   klaw with `cargo add --dev klaw`. Never reimplement the logic under test in the model.
3. **Prove reachability.** For every precondition the rule depends on, `find` a witness trace that reaches it. A rule
   whose precondition no state reaches passes vacuously.
4. **Run a negative control.** Break the code or the environment on purpose (drop a check, flip a comparison, skip an
   ack) and confirm the check fails with the expected rule. Revert it afterwards.
5. **Check.** On a violation, replay the trace against production code, fix the root cause, and keep the trace as a
   plain `#[test]` regression that steps the same events.
6. **Report** each rule's verdict with its bounds, assumptions, and what stays unchecked (see Report).

## Pick a mode

- **Explore states** (`Machine` + `Explore`, run by `klaw::checker(init)`) when a cloneable, hashable snapshot decides
  everything that can happen next. Paths reaching the same state merge, so cycles and long runs stay cheap. Needed for
  `transition` rules and liveness.
- **Replay histories** (`History`, run by `klaw::history(model, depth)`) when live state cannot be cloned, compared, or
  hashed, such as an object owning I/O handles or async state. Each history replays from scratch with no state
  matching, so cost grows exponentially with depth and a pass covers only histories up to `depth`.
  See [`examples/history.rs`](https://github.com/kixel-ai/klaw/blob/main/examples/history.rs).

## Explore states

- `Machine::step(&mut self, event, out)` applies one event or returns `Err(Disabled)` **leaving `self` and `out`
  unchanged**. `invariant` names the first broken rule.
- `Explore::events` pushes every event that may be enabled; offering a superset is fine, since `step` refuses the rest.
  `transition(event, next, out)` checks a rule about one step and its outputs.
- `Explore::quiet` runs where no event is enabled and defaults to `Err("Deadlock")`. Override it only to accept the
  terminal states that are actually correct, and assert what they may leave undone; never return a blanket `Ok(())`.
- `checker(init).check()` returns `Stats`, `Error::Violation` (with `rule` and a shortest `trace`), or
  `Error::Exceeded` once `max_states`/`max_depth` stops it. Treat `Exceeded` as inconclusive, never a pass; its trace
  and `levels` (states admitted per depth) show what keeps the state space growing and where. A `stats.refused` far
  above `stats.generated` means `events` offers mostly disabled events; it may skip only events `step` always refuses
  in that state, never one that could be enabled.
- `checker(init).find(|state, quiet| goal)` returns a shortest trace to a goal state, `None` once every reachable
  state was visited without one, or `Err(Exceeded)` when a bound stopped it first, which proves nothing about the goal.

## Replay histories

- `History::events(history, out)` offers the events that may extend a history; `replay(history)` rebuilds the
  production object from scratch, applies every event, and returns an `Observation`, or `Err(Disabled)` where the last
  event cannot happen. The empty history must replay.
- `invariant(observation)` checks the result. `history(model, depth).check()` returns `Stats` or
  `history::Error::Broken` (`rule` and `events`); `.find(|model, observation| goal)` returns a shortest witness or `Unreached`.
- `History::quiet(observation)` runs on a history shorter than the depth that no event extends and defaults to
  `Err("Deadlock")`; histories reaching the depth are exempt. Override it only to accept the terminal histories that
  are actually correct, and assert what they may leave undone; never return a blanket `Ok(())`.
- Use `.cover(name, predicate).check()` to require witnesses while checking rules. A terminal history can witness a
  goal. A broken rule takes precedence over `history::Error::Uncovered` for missing goals.
- Pick the smallest depth that reaches every witness, then one or two deeper, and report it.

## Keep the model sound

- **Deterministic:** no clocks, sleeps, OS randomness, threads, or I/O in `step`, `events`, or `replay`. Inject time
  and randomness as events. Equal states must offer the same events in the same order, so iterate `BTreeMap`/`Vec`,
  never a `HashMap` or `HashSet`.
- **Complete `Eq` and `Hash`:** both must cover every field that steps or rules read. A field either one skips silently
  merges distinct states. Prefer derived impls. Develop with `.exact()`, which matches states by `Eq`, and compare
  `stats.distinct` with and without it; a difference means `Hash` skips a field `Eq` reads (it cannot catch a field
  `Eq` skips too).
- **Small finite domains:** two or three peers, ids, or messages, caps on arrivals and retries, and saturating counters.
  Bound the environment so the reachable state space is finite; use `max_states`/`max_depth` as a backstop, not the
  bound itself.
- **Symmetry:** where parts are interchangeable (identical workers, peers, streams), `.canonical(|s| key)` visits one
  state per key, such as the sorted worker states. The key must be a true symmetry: invariants, `quiet`, and goals answer
  the same for every state sharing it, and renaming one such state into another renames each enabled event into one
  reaching a state with the same key and the same `transition` verdict. A small instance agreeing with and without the
  key is a smoke test, not a proof of that contract.
- **Differential checking:** to compare two implementations (old vs new, optimized vs reference), wrap both in one
  `Machine` or `History`, feed each the same event, and have `invariant` compare their observations. Record a
  divergence in state (such as one accepting an event the other refuses) rather than returning `Disabled`, so the
  checker reports the shortest diverging sequence.

## Liveness

For "eventually" promises, implement `Fair` on the machine: `fairness(event)` names the class of events one promise
covers, such as every step of one stream, and `strong(class)` picks strong fairness (taken if enabled infinitely often)
over weak (taken if enabled continuously). Then run `checker(init).live(&[...])` with `Property::eventually`,
`settles`, `leads_to`, or `steps_settle`. A violation is a lasso: a stem and a cycle repeated forever. Justify every
fairness class from the real environment (the scheduler runs every ready task, the peer eventually acks); an unjustified
class can hide the bug the property exists to catch. Run a negative control by dropping a needed class and confirming
the property fails.

## Report

For each rule, state:

- The verdict: proved within the model, counterexample (with the shortest trace and the regression test added), or
  inconclusive (`Exceeded`, or too shallow a history depth).
- The bounds: domain sizes, caps, `stats.distinct`, `stats.depth`, and history depth.
- The assumptions: environment restrictions, fairness classes and why, symmetry keys, and 128-bit fingerprints unless
  run `.exact()` (collision chance about `n² / 2¹²⁹` for `n` states).
- The witnesses and negative controls run, and any behavior the model leaves out.
