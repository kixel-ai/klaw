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
   klaw with `cargo add --dev klaw`. Never reimplement the logic under test in the model. For `pub(super)` internals,
   wire the test via `#[cfg(test)] #[path = "..."] mod ...` inside the module; for a production type that only lacks
   derives for `Machine`, adding `#[cfg_attr(test, derive(Clone, PartialEq, Eq, Hash))]` is preferable to copying it.
3. **Prove reachability.** For every precondition the rule depends on, register a named goal with
   `.cover(name, predicate)` and run `.check()`, so the same pass that checks the rules also requires a shortest witness
   for each goal. Inspect each witness trace to confirm it exercises the real interleaving rather than trivial setup. A
   rule whose precondition no state reaches passes vacuously. Use `find` for a one-off witness.
4. **Audit the model.** Add `.audit()` to the search while developing (see Keep the model sound), and fix every panic
   before trusting a verdict.
5. **Run a negative control.** Break the code or the environment on purpose (drop a check, flip a comparison, skip an
   ack) and confirm the check fails with the expected rule. A surviving mutant can mean the rule itself is too loose,
   not only that the model missed the path. Revert it afterwards.
6. **Check.** On a violation, first check whether an outer layer (protocol, type, or caller contract) makes that
   sequence impossible; if so, encode it as a named `Disabled`-gated assumption with a negative control removing it.
   Otherwise replay the trace against production code, fix the root cause, and keep the trace as a plain `#[test]`
   regression that steps the same events.
7. **Report** each rule's verdict with its bounds, assumptions, and what stays unchecked (see Report).

## Pick a mode

- **Explore states** (`Machine` + `Explore`, run by `klaw::checker(init)`) when a cloneable, hashable snapshot decides
  everything that can happen next. Paths reaching the same state merge, so cycles and long runs stay cheap. Needed for
  `transition` rules and liveness.
- **Replay histories** (`History`, run by `klaw::history(model, depth)`) when live state cannot be cloned, compared, or
  hashed, such as an object owning I/O handles or async state. Each history replays from scratch with no state
  matching, so cost grows exponentially with depth and a pass covers only histories up to `depth`.
  See [`examples/history.rs`](https://github.com/kixel-ai/klaw/blob/main/examples/history.rs).
- **Poll async futures** (`klaw::history` + `klaw::tasks::Tasks`) when checking real `Future`s and `Waker`s for
  cancel-safety, poll-order races, or lost wakeups with zero async runtime dependencies (see Async & futures and
  [`examples/async_tasks.rs`](https://github.com/kixel-ai/klaw/blob/main/examples/async_tasks.rs)).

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
- `checker(init).cover(name, |state, quiet| goal)` registers a named goal, repeatable with distinct names, and
  `.check()` then returns `Coverage` (`stats` and a shortest `Trace` per goal, read with `.witness(name)`) or
  `Error::Uncovered` (`missing` and `reached`) when a complete pass missed one. A `Violation` or `Exceeded` takes
  precedence over missing goals, so a goal missed only because a bound stopped the search is never reported as
  unreachable. Avoid storing extra ghost booleans in the `Machine` state just for `.cover` goals — they multiply the
  reachable state space.

## Replay histories

- `History::events(history, observation, out)` receives what `replay(history)` observed and offers the events that may
  extend it; `replay(history)` rebuilds the production object from scratch, applies every event, and returns an
  `Observation`, or `Err(Disabled)` where the last event cannot happen. The empty history must replay. Use
  `observation` to filter out disabled events up front: unlike state exploration, every refused history replay pays a
  full prefix replay.
- `invariant(observation)` checks the result. `history(model, depth).check()` returns `Stats` or
  `history::Error::Broken` (`rule` and `events`); `.find(|model, observation| goal)` returns a shortest witness or
  `Unreached`. Its `stats.refused` counts the replays that returned `Disabled`.
- `History::quiet(observation)` runs on a history shorter than the depth that no event extends and defaults to
  `Err("Deadlock")`; histories reaching the depth are exempt. Override it only to accept the terminal histories that
  are actually correct, and assert what they may leave undone; never return a blanket `Ok(())`. Watch for vacuous
  `quiet` checks: if the bound is too shallow or an event (like retransmit) is always enabled, no history is terminal
  and `quiet` never runs. Express end-state conservation rules in `invariant` guarded by an "everything done" predicate
  when possible; `stats.depth < depth` confirms every history terminated within the bound.
- `.cover(name, |model, observation| goal).check()` requires a shortest witness per named goal while checking rules,
  returning `Coverage` (`.witness(name)` gives the events) or `history::Error::Uncovered`. A terminal history can
  witness a goal. A broken rule, including `quiet`, takes precedence over `Uncovered` for missing goals.
- Pick the smallest depth that reaches every witness, then one or two deeper, and report it. For deeper history runs,
  run `CARGO_PROFILE_RELEASE_DEBUG_ASSERTIONS=true cargo test --release` so searches run much faster while keeping
  production `debug_assert!` checks live without overriding `.cargo/config.toml` rustflags.

## Async & futures

klaw has no async runtime dependency and checks async Rust code in three ways, in order of how much interleaving they
expose:

1. **Pure state / sans-IO core (`Machine` + `Explore` + `Fair`).** If the async code wraps a pure protocol or
   state-machine layer, check that layer directly for full state merging, cycles, transition rules, and liveness.
2. **Real `Future`s and `Waker`s (`klaw::history` + `klaw::tasks::Tasks`).** Spawn 2–3 production futures into `Tasks`
   inside `History::replay`, offer `Poll(id)` for `tasks.ready()` and `Cancel(id)` for `tasks.active()` in
   `History::events` (using the `Observation`), and catch cancel-safety bugs, poll-order races, and lost wakeups with
   zero async runtime dependencies. Check `tasks.is_stuck()` in `invariant` whenever no external event can wake a
   parked task — if `Cancel` is offered for parked tasks, checking only `quiet()` hides lost wakeups because cancelling
   the stuck task keeps the history non-terminal. Spawn persistent driver tasks that stay parked on I/O (such as a
   connection loop) with `tasks.spawn_background`, so `is_stuck`, `is_settled`, and `all_done` judge only foreground
   tasks while a ready driver still counts as progress; `is_stuck` still flags a lost wakeup only when no external
   event (such as I/O delivery) can wake the driver; also ensure external events touching task-owned state either run
   inside or wake the owning task. Always run a negative control.
   See [`examples/async_tasks.rs`](https://github.com/kixel-ai/klaw/blob/main/examples/async_tasks.rs).
3. **Runtime-coupled `async fn` code (e.g. Tokio) inside `History::replay`.** Drive a single-threaded runtime with a
   paused clock and deterministic branch selection (`biased;` in `tokio::select!`), feeding high-level operations and
   delivery/time steps as `Event`s, and run `.audit()` to catch nondeterminism. Explicitly report in the final summary
   that intra-runtime task interleavings stay unchecked (that belongs to runtime schedulers like `shuttle` or `madsim`).

## Keep the model sound

- **Audit while developing:** `.audit()` on `checker(..)` or `history(..)` panics on a broken model contract instead of
  passing silently. A history audit repeats each `replay` and `events` during the search and panics where acceptance,
  offered events, or a rule or goal result differs. A state audit is a serial preflight that repeats each `events`, `step`, rule, and goal
  call and panics where they disagree, where a refused `step` changed the state or outputs, where unequal states share
  a fingerprint (unless `.exact()`), and, with `.canonical`, where states sharing a key behave differently; it names
  the events leading to the fault and keeps every concrete state it visits, so run it on a small instance. `Event` and
  `Output` need stable `Debug` output, since audit compares it. Repeating calls exposes nondeterminism but cannot prove
  purity, so a passing audit is not a proof.
- **Deterministic:** no clocks, sleeps, OS randomness, threads, or I/O in `step`, `events`, or `replay`. Inject time
  and randomness as events. Equal states must offer the same events in the same order, so iterate `BTreeMap`/`Vec`,
  never a `HashMap` or `HashSet`.
- **Complete `Eq` and `Hash`:** both must cover every field that steps or rules read. A field either one skips silently
  merges distinct states. Prefer derived impls. `.audit()` panics where `Hash` skips a field `Eq` reads and two
  reachable states then share a fingerprint; `.exact()` matches by `Eq` and removes the fingerprint assumption, but
  neither catches a field both skip.
- **Small finite domains:** two or three peers, ids, or messages, caps on arrivals and retries, and saturating counters.
  Bound the environment so the reachable state space is finite; use `max_states`/`max_depth` as a backstop, not the
  bound itself.
- **Symmetry:** where parts are interchangeable (identical workers, peers, streams), `.canonical(|s| key)` visits one
  state per key, such as the sorted worker states. The key must be a true symmetry: invariants, `quiet`, and goals answer
  the same for every state sharing it, and renaming one such state into another renames each enabled event into one
  reaching a state with the same key and the same `transition` verdict. `.audit()` checks the
  contract on the concrete states the bounded search reaches. A small instance agreeing with and without the key is
  only a smoke test, and neither proves the contract for states beyond the bounds.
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
- The bounds: domain sizes, caps, `stats.distinct`, `stats.depth`, and history depth. For `Exceeded`, add the bound
  and `levels`.
- The assumptions: environment restrictions, fairness classes and why, symmetry keys, and 128-bit fingerprints unless
  run `.exact()` (collision chance about `n² / 2¹²⁹` for `n` states).
- The witnesses (`.cover` goals) and negative controls run, whether `.audit()` passed and on what instance, and any
  behavior the model leaves out.
