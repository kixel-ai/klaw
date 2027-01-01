---
name: klaw
description: Model-check production Rust state machines, bounded histories, and async futures with klaw. Use when asked to prove invariants, find ordering/concurrency/cancel-safety bugs, verify liveness, or differentially check two implementations.
---

# klaw

[klaw](https://docs.rs/klaw/) exhaustively checks reachable states of a pure Rust state machine or bounded event history and returns shortest counterexamples. A pass proves only the model and bounds you supplied. Prove that the interesting behavior is reachable.

## Workflow

1. **Name the rule** against production behavior in one sentence. Do not model what the type system already enforces.
2. **Pick a mode** and call the shipped production code directly; never reimplement it. Reach `pub(super)` code with `#[cfg(test)] #[path = "..."] mod`, and prefer test derives on a production type over copying it. Install klaw with `cargo add --dev klaw` (no feature flags, Rust 1.88).
3. **Make preconditions reachable** with `.cover(name, pred).check()` or `.find(pred)`. Inspect `report.witness(name)` and verify its interleaving. A `find` or `cover` stopped by `Exceeded` is inconclusive.
4. **Audit** a small finite model with `.audit()` while developing. Use `.audit_limit(n)` for an initial concrete prefix or `.audit_merges()` for a finite reduced graph. These do not bound exploration.
5. **Classify failures** against the caller and environment contract. If a sequence is forbidden there, refuse it with `cx.refuse()` in a `Machine` or the consuming history context. Otherwise fix the root cause and keep the events as a plain regression test that fails without the fix. Replay a machine trace with `klaw::walk(init)` or a history trace with `klaw::walk_history(model)`. A walk checks no `Property`, so rerun the checker when a property broke; use `.check_quiet()` when the quiet rule broke.
6. **Report** the verdict, bounds, assumptions, witnesses, committed negative tests, audit scope, and unchecked behavior.

## Choose a mode

- **State graph** (`Machine`, `klaw::checker(init)`) fits a `Clone + Eq + Hash + Debug` snapshot that determines all future behavior. It is required for transition rules and liveness.
- **Bounded history** (`History`, `klaw::history(model).max_depth(d)` or `.up_to(d)`) fits live state that cannot be cloned, compared, or hashed. Each accepted prefix may be replayed from `History::init` and `History::step`, so keep both pure and fast. A small hashable snapshot can be supplied with `.key(|state| snapshot)` and audited before merging.
- **Async futures** use `History` with `klaw::tasks::Tasks` to poll and cancel real futures with coalescing wakers, orphaned-waker detection, and no async runtime dependency.

## Refinement

Use `klaw::refinement(concrete, abstract_init, project)` when a shipped concrete protocol must stutter-simulate an abstract one. It is a `Machine`, so the normal checker and `walk` apply. The full adapter contract, including matching, quiet behavior, mapping, equality, predicates, and fairness, is in [llms.txt](https://klaw.kixel.me/llms.txt). Abstract progress is not proved. Add an explicit projected-state property when progress matters.

## Template

This checks a sender with overlapping weak and strong fairness. The API reference at [llms.txt](https://klaw.kixel.me/llms.txt) has the `History` plus `Tasks` template and the exhaustive builder table.

```rust
use klaw::{Fair, Fairness, Machine, Property, Step};

/// A sender that retries over a link that may drop each try.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Link {
    in_flight: bool,
    acked: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Event {
    Send,
    Receive { lost: bool },
}

impl Machine for Link {
    type Event = Event;

    fn events(&self, out: &mut Vec<Event>) {
        out.extend([Event::Send, Event::Receive { lost: false }, Event::Receive { lost: true }]);
    }

    fn step(&self, event: &Event, cx: Step<'_, Self>) -> klaw::Transition {
        match event {
            Event::Send if !self.in_flight && !self.acked => cx.update(|next| next.in_flight = true),
            Event::Receive { lost } if self.in_flight => {
                let (next, mut commit) = cx.mutate();
                next.in_flight = false;
                next.acked = !*lost;
                commit.require(!self.acked, "AckedOnce");
                commit.done()
            }
            _ => cx.refuse(),
        }
    }

    fn quiet(&self) -> Result<(), &'static str> {
        if self.acked { Ok(()) } else { Err("GaveUp") }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Class {
    Next,
    Deliver,
}

impl Fair for Link {
    type Class = Class;

    /// `WF_vars(Next) /\ SF_vars(Deliver)`: a delivery is a step of both.
    fn fairness(&self, _: &Event, next: &Self, out: &mut Vec<Fairness<Class>>) {
        out.push(Fairness::Weak(Class::Next));
        if next.acked {
            out.push(Fairness::Strong(Class::Deliver));
        }
    }
}

let init = Link { in_flight: false, acked: false };
let report = klaw::checker(init.clone())
    .parallel()
    .audit()
    .cover_step("lost", |_, event, _| *event == Event::Receive { lost: true })
    .property(Property::eventually("Acked", |link: &Link| link.acked))
    .property(Property::recoverable("CanBeAcked", |link: &Link| link.acked))
    .live()
    .unwrap();
assert_eq!(report.stats.distinct, 3);
assert_eq!(report.witness("lost").unwrap().events.len(), 2);

// One fixed schedule, as a regression test.
let mut walk = klaw::walk(init);
walk.run([Event::Send, Event::Receive { lost: false }]).unwrap();
walk.check_quiet().unwrap();
```

## Pitfalls and anti-slop checks

- **Builder order and bounds.** Start with `checker(init)` or `history(model)` and end with one terminal. A history needs `.max_depth(d)` or `.up_to(d)`. Register a property before `.live()` or `.properties()`. A key needs an audit choice before any search, and `.assume_sound()` comes after it. `.cover*()` followed by `find*` does not compile. Duplicate goal or property names, empty `.with_properties(..)`, `.audit_limit(0)`, `.threads(0)`, and too many WASM threads panic. The complete compile/panic matrix is in [llms.txt](https://klaw.kixel.me/llms.txt).
- **Derives and consuming steps.** A machine state needs `Clone, Debug, PartialEq, Eq, Hash`; events and history events need `Clone, Eq, Debug`. Every `Machine::step` branch consumes its `Step` with `refuse`, `update`, `try_update`, `mutate`, `try_mutate`, `replace`, or `stay`; a `Commit` ends with `.done()`. Use the `try_` forms for attempts that may refuse.
- **Stutters.** `update`, `mutate`, `replace`, and `stay` can explicitly enable an unchanged step. `.live()` and `.properties()` treat an equal target as a stutter, while a different state with the same reduction key is still a step. Use `cx.refuse()` for no-ops and check `stats.quiet` when termination matters.
- **Coverage is evidence.** `cover*` sees only states and steps that pass rules. `find*` checks reachability only. A conditional property whose trigger is unreachable is `Error::Vacuous`; use `.allow_vacuous()` only when that is intentional. A missing coverage goal is `Error::Uncovered`. `Error::Exceeded` is inconclusive. A broken rule is reported before `Exceeded`, then a broken property, then `Vacuous`, then `Uncovered`, so a missing goal says that everything else passed.
- **Reachability and witnesses.** Use `.cover` for every precondition a rule relies on. A witness must reach the intended state or interleaving. Do not put ghost witness flags in state. Keep the returned events as a regression test and replay them with `walk` or `walk_history`.
- **Properties.** Predicates are `Send + Sync`, and coverage predicates are `Sync`, even on one thread. `eventually`, `settles`, `leads_to`, and `steps_settle` need `.live()`. The rest (`recoverable`, `can_reach`, `once`, `historically`, `since`, and every `_within`) run under `.properties()` on any `Machine`, with no `Fair`, or under `.live()`. Annotate closure arguments such as `|s: &State|` when inference needs help. The deadline signatures are `Property::eventually_within(name, steps, target)` and `Property::leads_to_within(name, steps, from, target)`. For past time, `Property::once(name, when, earlier)` asks that every path into a `when` state passed an `earlier` one, `historically(name, when, always_so_far)` that every state so far held, and `since(name, when, kept, since_when)` that `kept` held in every state after some `since_when` one. All count the current state. `cover_quiet(name, |state| goal)` is the state-machine terminal-state form. `Commit::require` is for a one-step rule.
- **Fairness.** `Fair::fairness` pushes every weak or strong class whose action covers the step, and nothing where the environment promises nothing. Weak means taken if enabled continuously, strong if enabled infinitely often. Read `next` when the outcome decides. Overlapping actions need overlapping classes, and one class must keep one strength or `.live()` panics. Justify each promise from the real environment and check that dropping a needed class breaks the liveness claim.
- **Tasks blind spots.** A future that stores its own waker can hide orphaning. A foreground waker held by a permanently parked background driver also evades `orphaned()`. Offering `Cancel` on parked tasks can hide a lost wakeup from `quiet`. An always-ready background future can keep `is_stuck()` false and prevent `quiet`; park drivers when idle. Report these unchecked behaviors.

## Exploration details

For a `Machine`, `events` may omit only events that `step` always refuses. `quiet` runs where no event is enabled and defaults to `Err("Deadlock")`. `cx.stay()` explicitly enables an unchanged step. A fixed schedule in a test uses `walk(init).step(event)?` or `.run(events)?`; it checks invariants and step rules, while `check()` explores all offered events. `WalkError::Disabled` and `WalkError::Violation` leave the walk state unchanged. Use `.outputs()` for the last call's debug outputs and `.check_quiet()` for a terminal schedule.

States are matched by a 128-bit hash, never compared. `Eq` must cover every field read by steps or rules, and unequal states must feed `Hash` different input: states that feed it the same count as one, and the search can pass a broken model. Derive both, and run `.audit()` on any model or key with a handwritten `Hash`, or whose fields are not all made of integers, strings, and the standard library's collections of them: a handwritten `Hash` may skip a field, a `PathBuf` hashes `x` and `/x` alike, and some crates' collections leave out their length. Never iterate `HashMap` or `HashSet` in a model. `.canonical(key)` is for interchangeable peers and may not be used with `.live()`. `.quotient(key)` can be used with liveness and drops fields that no rule, goal, property, or fairness class reads. Every state sharing a key must agree on rules, goals, properties, renamed events, and non-stuttering target keys, and under `.live()` on fairness classes. `.quotient(canonical_key).audit().property(property).live()` is valid for symmetric peers when rules, goals, properties, and fairness classes are invariant. `.audit_merges()` checks one-step merges; pair it with a small full `.audit()` when behavior can diverge later. With a key, `max_states` counts keys, so bound an infinite audit with `max_depth`, `.audit_limit(n)`, or `.audit_merges()`. Keep replay history in the concrete state and project it out of the key.

`.parallel()` and `.threads(n)` preserve complete-search verdicts, distinct counts, shortest safety witnesses, and fair-lasso stem lengths. Ties and offer order can vary, so replay paths and use the serial search when event order itself is evidence. Return `ControlFlow::Break(())` from `.on_progress` to stop with `Bound::Stopped`. Crossing `max_depth`, `max_states`, or `max_histories` returns `Exceeded`; `.up_to(d)` passes for its prefix only.

## History and task checks

A history search must declare `.max_depth(d)` or `.up_to(d)`. The first claims that every branch ends within `d` events. The second checks only a prefix, and a history of exactly `d` events is not passed to `quiet`. `.max_histories(n)` is a separate cap for branching models. Use the smallest bound that reaches every required witness and one or two deeper runs to test the boundary. For expensive replays, parallel history checks require a `Sync` model and `Send + Sync` events; microsecond steps can lose to scheduling overhead. For deeper release runs, keep assertions with `CARGO_PROFILE_RELEASE_DEBUG_ASSERTIONS=true cargo test --release`.

Use `Rules::require` in `History::init` for initial constraints and `HistoryStep::commit` plus `HistoryCommit::require` for step constraints. History coverage closures take `|model, state| goal`: `.cover` and `.find` inspect every accepted history, while `.cover_quiet` and `.find_quiet` inspect only terminal histories. A `find*` witness proves reachability only. A `cover_quiet` goal also proves that `quiet` ran and passed.

For `Tasks`, `spawn` and `spawn_background` return typed handles. Use `tasks.offer_with_cancels(max_cancels, out)` or `tasks.offer_cancels_into(max_cancels, Event::Task, out)` to offer ready polls plus cancellation, where the count includes background tasks. For hand-written futures, add your own `Spurious(TaskId)` event for `tasks.active()` and offer it only while the history holds fewer than one or two; apply it with `tasks.poll_spurious(id)`. Outputs must be `'static` for type erasure, while futures may borrow for the pool lifetime. Schedule ready polls with `tasks.offer_into` or `TaskStep`, and apply one at a time with `if state.tasks.apply(*step).is_err() { return cx.refuse(); }`. `poll_handle` and `output` panic if the handle type does not match the task at that position. `output` is `None` for unfinished or cancelled tasks. Reject `tasks.stale_waker()` only when old wakeups violate the production contract; a notify list may legally wake both old and current registrations.

## Modeling judgment

- Keep `init`, `events`, and `step` pure and deterministic. Inject clocks, randomness, I/O, and scheduling as events. Prefer small finite domains with 2–3 peers or messages and capped retries. Use `max_states` or `max_depth` as a backstop, then report the bound.
- For histories, `History::init` returns the empty-history state, `events` filters against the live state, and `History::step` consumes it without `Clone`, `Eq`, or `Hash`. Put resulting-state rules in `HistoryCommit::require`; put terminal checks in `quiet` and conservation checks in `invariant` when a shallow `.up_to(d)` run might never reach quiet.
- For real futures, spawn a few tasks in `History::init`, and apply one `TaskStep` per history event. In `invariant`, return `tasks.check_stuck()` when no external event can wake a parked task, and otherwise reject `tasks.orphaned()`. Return `tasks.check_settled()` from `quiet`. Use a background driver only for persistent work. External events touching task-owned state must wake or run the owning task. For Tokio-coupled code, drive a single-threaded paused runtime with deterministic `biased;` selection and report that intra-runtime interleavings remain unchecked. Use `shuttle` or `madsim` for those.
- Audit a small unreduced model and the merge behavior before using `.assume_sound()`.
- Differential models record accept/refuse mismatches and outputs in state. They do not refuse an event merely because the implementations disagree.
- A deadline property counts each non-stuttering step. Pair a finite deadline with an eventual liveness property so a behavior that stops stepping cannot pass. A recoverability result says a good path remains, not that the system takes it.

## Results and report

A check returns `Result<klaw::Report<P>, klaw::Error<P>>`. A machine report owns `Trace<M>` witnesses; a history report owns event vectors. `report.witness(name)` borrows a shortest witness. `Error` is `Violation`, `Exceeded`, `Vacuous`, or `Uncovered`. For a violation, read `error.rule()` and `error.violation().unwrap().trace()`; a liveness violation also exposes cycle events and fairness. Report each rule's verdict, `distinct` and depth, history bound, environment and fairness assumptions, reductions, witnesses, negative tests, audit scope, and unchecked behavior.
