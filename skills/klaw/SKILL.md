---
name: klaw
description: Model-check production Rust state machines, bounded histories, and async futures with klaw. Use when asked to prove invariants, find ordering/concurrency/cancel-safety bugs, verify liveness, or differentially check two implementations.
---

# klaw

[klaw](https://docs.rs/klaw/) exhaustively checks reachable states of a pure Rust state machine or bounded event histories, returning a shortest counterexample. A pass proves only what the model covers — prove it isn't vacuous.

## Workflow

Work in order of production impact:

1. **Name the rule** in one sentence against production behavior. Skip what the type system enforces.
2. **Pick a mode** and call the shipped code directly (`cargo add --dev klaw`, which has no feature flags and needs Rust 1.88); never reimplement it. Reach `pub(super)` internals with `#[cfg(test)] #[path = "..."] mod`; prefer `#[cfg_attr(test, derive(Clone, PartialEq, Eq, Hash))]` on a production type over copying it.
3. **Prove reachability** with `.cover(name, pred).check()` for every precondition a rule depends on (or `.find(pred)` for one-off witnesses). `check()` returns a `Report`; read `report.witness(name)`, which replays only when asked. Inspect each witness trace to verify it hits the real interleaving, not trivial setup. A `find` or `cover` stopped by `Exceeded` is inconclusive, not proof a goal is unreachable.
4. **Audit** with `.audit()` on a small finite instance while developing and fix every panic before trusting a verdict. On a large `checker` model, use `.audit_limit(n)` for the first `n` concrete states or `.audit_merges()` across a finite reduced graph, even with unbounded histories. Neither bounds the search.
5. **Classify counterexamples**: first verify whether an outer protocol/type/caller contract forbids the sequence (if so, gate it with `Disabled` as a named assumption). Otherwise fix the root cause and keep the trace's events as a plain `#[test]` regression that fails without the fix. For a broken `Machine` rule, that is `klaw::walk(init).run(events)`, then `.check_quiet()` if the quiet rule broke; a walk checks no `Property` and takes no `History`, so there rerun the check or replay the events through production code.
6. **Report** verdict, bounds, assumptions, witnesses, any committed negative tests, `.audit()` scope, and what stays unchecked.

## Modes

- **State graph** (`Machine`, `klaw::checker(init)`): when a `Clone + Eq + Hash` snapshot determines all future behavior. Merges equal states; required for `transition` rules and liveness.
- **Bounded histories** (`History`, `klaw::history(model).max_depth(d)` or `.up_to(d)`): when live state cannot be cloned/compared/hashed (I/O, channels, tasks). Replays each prefix from scratch with no state merging ([`examples/history.rs`](https://github.com/kixel-ai/klaw/blob/main/examples/history.rs)).
- **Async futures** (`History` + `klaw::tasks::Tasks`): poll and cancel real `Future`s with coalescing `Waker`s, orphaned-waker detection, and zero async runtime deps ([`examples/async_tasks.rs`](https://github.com/kixel-ai/klaw/blob/main/examples/async_tasks.rs)).

## Template

A complete `Machine` with overlapping fairness. [llms.txt](https://klaw.kixel.me/llms.txt) has one for `History` with `Tasks`, and a table of which builder calls compile together.

```rust
use klaw::{Disabled, Fair, Fairness, Machine, Property, Step};

/// A sender that retries over a link that may drop each try.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Link {
    in_flight: bool,
    acked: bool,
}

#[derive(Clone, Debug, PartialEq)]
enum Event {
    Send,
    Receive { lost: bool },
}

impl Machine for Link {
    type Event = Event;

    fn events(&self, out: &mut Vec<Event>) {
        out.extend([Event::Send, Event::Receive { lost: false }, Event::Receive { lost: true }]);
    }

    fn step(&self, event: Event, cx: &mut Step<'_, Self>) -> Result<(), Disabled> {
        match event {
            Event::Send if !self.in_flight && !self.acked => cx.mutate().in_flight = true,
            Event::Receive { lost } if self.in_flight => {
                cx.require(!self.acked, "AckedOnce");
                let next = cx.mutate();
                next.in_flight = false;
                next.acked = !lost;
            }
            _ => return Err(Disabled),
        }
        Ok(())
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
    .live(&[
        Property::eventually("Acked", |link: &Link| link.acked),
        Property::recoverable("CanBeAcked", |link: &Link| link.acked),
    ])
    .unwrap();
assert_eq!(report.stats.distinct, 3);
assert_eq!(report.witness("lost").unwrap().events.len(), 2);

// One fixed schedule, as a regression test.
let mut walk = klaw::walk(init);
walk.run([Event::Send, Event::Receive { lost: false }]).unwrap();
walk.check_quiet().unwrap();
```

## Pitfalls

These compile and then panic, fail to compile with an unhelpful error, or pass without checking what you meant.

- **Builders that panic** include `.cover*()` with `.find*()`, `.live(&[])`, `.properties(&[])`, duplicate `.cover*()` or property names, `.audit_limit(0)` in 0.9, and `.threads(n)` for `n > 1` on WASM without `atomics`. `.threads` takes `NonZeroUsize::new(n).unwrap()`.
- **Derives**: give a `Machine` state `Debug` beside `Clone, PartialEq, Eq, Hash`. `Trace<M>` prints states, so without it `Error<Trace<M>>` has no `Debug`, `Display`, or `std::error::Error`, and `.unwrap()` and `?` into `Box<dyn Error>` fail to compile. `Machine::Event` needs `Clone, Debug`, and `PartialEq` for `klaw::walk`; `History::Event` needs `Clone, Debug, PartialEq, Eq`.
- **Refusing after acting panics**, even without `.audit()`: return `Err(Disabled)` before any `cx.mutate()`, `cx.replace(...)`, `cx.emit(...)`, `cx.require(false, ...)`, or `cx.rule(Err(...))`. `History::step` consumes its `HistoryStep`, so a refusal after a committed history state cannot be expressed.
- **`Ok(())` without a change is enabled**: the state is not quiet, and `transition` and `.cover_step(...)` see the step. But `.live()` and `.properties()` drop every step back into an equal state as a stutter, as TLA+ does: fairness, step deadlines, and `steps_settle` never see it. A step into a different state with the same `.canonical(key)` or `.quotient(key)` key is no stutter. Step deadlines see it, and under `.live()` so do fairness and `steps_settle`.
- **`Property` and `.cover*()` closures must be `Sync`**, even on one thread, so they cannot capture a `Cell`, `RefCell`, or `Rc`, though the state may hold one. Annotate a `Property` closure's argument (`|s: &State|`).
- **`Property` scopes**: `eventually`, `settles`, `leads_to`, and `steps_settle` run only under `.live()`. The rest (`recoverable`, `can_reach`, `once`, `historically`, `since`, and every `_within`) take the scope of the call they are written in, and one bound to `let p: Property<'_, State, klaw::Graph>` goes to `.live()` as `p.into()`. The seven conditional forms fail with `Error::Vacuous` when their trigger is unreachable. Add `.allow_vacuous()` only when that is intentional. `recoverable*`, `eventually*`, `settles`, and `steps_settle` are unconditional.
- **Two `Report`s**: `checker` returns `klaw::Report<'a, M>`, which is neither `Send` nor `Clone`, may borrow what its goals do, and replays on the first `witness(name) -> Option<&Trace<M>>`. `history` returns `klaw::history::Report<E>`, which is `Clone + Eq` and already holds each `witness(name) -> Option<&[E]>`.
- **Which failure you see**: a broken rule comes before `Exceeded`, then a broken property, then `Vacuous`, then `Uncovered`, so a missing goal says that everything else passed. For one step, `cx.require` comes before `transition`, and that before the next state's `invariant`. `.find*()` checks no rules, and `.cover*()` sees only states and steps that pass them.
- **`Tasks` types**: one `Tasks<'_>` pool may hold heterogeneous futures. `spawn` and `spawn_background` return typed `TaskHandle<T>` values. Outputs must be `'static` for type erasure, while futures may borrow for the pool lifetime. Use `handle.id()` for `TaskStep`, `tasks.poll_handle(handle)` and `tasks.output(handle)` for typed results, and `poll`, `cancel`, and `apply` for untyped schedule steps. Scheduling an identifier that this history never spawned panics rather than refusing, while `state` and status helpers return `None` or `false`. A handle whose output type differs from the task at that spawn position makes `poll_handle` and `output` panic. `output` returns `None` for unfinished or cancelled tasks. `offer_into` and `offer_cancels_into` map task steps into a mixed event enum and extract them from history.
- **`Tasks` blind spots**: a waker a future stores in itself keeps it from being `orphaned()`. A background task that is always ready (one that wakes itself on every poll) keeps `is_stuck()` false for any waiting task and keeps every history going, so `quiet` never runs; make it park when it has nothing to do.

## State exploration (`checker`)

- In `Machine::step(&self, event, cx)`, return `Err(Disabled)` before touching `cx`, then change `cx.mutate()`. Where only trying tells, try on a clone and `cx.replace(next)`. Break a rule about the step with `cx.require(holds, "Rule")`, and show outputs in traces with `cx.emit(|| output)`.
- Walk a fixed schedule in a `#[test]` with `klaw::walk(init)`: `.step(event)?` and `.run(events)?` take only enabled events (offered by `events` and accepted by `step`; `Event` needs `PartialEq`) and check every step rule and invariant. A failed event returns `WalkError::Disabled` or `WalkError::Violation` and leaves `.state()` unchanged. `.clone()` branches from a shared prefix, `.outputs()` shows the last call's outputs as `Debug` strings, and `.check_quiet()` asserts nothing is enabled and `quiet` passes. It proves only that schedule; `check()` covers the rest.
- Only klaw makes a `Step`, so put logic that production, or a test of typed outputs, also runs in an inherent method that `step` calls.
- `Machine::quiet` runs where no event is enabled and defaults to `Err("Deadlock")`; override only to accept legitimate terminal states and assert nothing is left undone. Accepting an event without changing the machine (`Ok(())` with no `mutate`) still enables it, so a state that only stutters is never quiet: neither `"Deadlock"` nor your `quiet` rule sees it, though `.live()` and step deadlines treat it as stopped. Return `Err(Disabled)` for no-ops, and on a machine meant to terminate check `stats.quiet > 0` or require a `.cover_quiet(...)` goal.
- Treat `Error::Exceeded` as inconclusive (`levels` and `stats.refused` show what grows the graph). Use `.on_progress(|progress| ...)` before or after `.threads(n)` or `.parallel()` on checkers and histories. The calling thread polls at level boundaries and between worker chunks, so cadence and stopping point can vary with thread count. Return `ControlFlow::Break(())` during exploration to stop with `Bound::Stopped`. `Machine::events` may skip only events `step` always refuses.
- Avoid storing ghost witness booleans in `Machine` state — they multiply reachable states. `.cover_step(name, |before, event, after| ...)` asks whether a step happened, and `.cover_quiet(name, pred)` whether a terminal state is reached. For a rule about what came before, use `Property::once`, `historically`, or `since` (below).
- **In 0.9** a `Checker` using `.canonical(key)`, `.quotient(key)`, or `.fingerprint()` needs an explicit choice before any search, including `find*`. Choose one audit. `.audit()` and `.audit_limit(n)` can go before or after matching choices, while `.audit_merges()` requires a key first. All check concrete clones for equal values and hashes. After auditing the same key and hash on a smaller model, you can skip auditing with `.assume_sound()` after the last matching choice. Adding a reduction or fingerprint after that requires a fresh choice.
- States are matched exactly, by `Eq`. Where a large model runs out of memory, `.fingerprint()` keeps 128-bit hashes instead: it needs `Hash` to cover every field `Eq` compares, and assumes no collisions (`~n² / 2¹²⁹`).
- `.canonical(|s| key)` collapses interchangeable parts (workers, peers, streams): every state sharing `key` must agree on invariants, `quiet`, goals, and renamed events, taking as many steps into each key and refusing as many (`.audit()` checks concrete states; `max_states` counts keys, so a key covering infinitely many needs `max_depth`, `.audit_limit(n)`, or `.audit_merges()`). It works with `.properties()`, whose graph predicates must also agree across a key. It is not offered under `.live()`, since symmetry may rename fairness classes.
- `.quotient(|s| key)` drops what no behavior reads (time past the last deadline, finished tasks) without a manual `Eq`/`Hash`, which would hide it from `.audit()`. It works under `.live()` and `.properties()` too: states sharing `key` must agree on rules, goals, properties, and each non-stuttering step's target key, fairness classes, and `cover_step` and `steps_settle` answers.
- After either reduction, `.audit_merges()` expands one representative per admitted key. It checks determinism, `Eq`, `Hash`, key consistency and immediate behavior on every distinct one-step merge from those representatives. Keep replay history in `Eq` and project it away in the key so the audit can see different histories. Pair it with `.audit()` on a small finite instance to catch differences that appear only by continuing from a merged state. `max_states` counts keys, so bound a full audit of infinite histories by `max_depth`.
- `.parallel()` or `.threads(n)` runs `check`, `find`, `live`, and `properties` on several threads for a `Send + Sync` machine and `Sync` `find` goals and key closures. Complete passes agree on distinct state counts. Verdicts, shortest safety and witness lengths, and shortest fair lasso stems are preserved. Ties may vary, so test depth and replay the path. Use serial search for offer order. `.quotient(...)` works with all of them, and `.canonical(...)` with `check`, `find`, and `properties`. `live` and `properties` then take two to three times the memory one thread does. On WASM, which has no threads, use `.parallel()`: it runs on one, and `.threads(n)` panics for more.

## Bounded histories (`history`)

- Choose what the depth claims; a search does not compile without one. `.max_depth(d)` claims every history ends within `d` events and returns `Error::Exceeded` with a longer one if not, so a pass covers the whole model. `.up_to(d)` checks only a prefix of a model that goes on, so report that bound. `.max_histories(n)` beside either caps a model that branches too fast, returning `Error::Exceeded`.
- In `History::init`, name an initial rule with `Rules::require`. In `History::step`, use `HistoryStep::commit` and `HistoryCommit::require` for rules about the resulting state. Use `klaw::walk_history(model)` to run a chosen event prefix while checking offers, invariants, step rules, and quietness.
- Filter `History::events(history, state, out)` using the live state. A consuming `History::step` keeps accepted states on single-offer chains without requiring `Clone`, `Eq`, or `Hash`. Initialization must return the empty-history state.
- `History::quiet(obs)` runs only on terminal histories, which no event extends. `.max_depth(d)` proves every branch ends in one. `.up_to(d)` never asks about a history of `d` events, so where the bound is too shallow or an event (like retransmit) stays enabled, `quiet` never runs (`stats.quiet == 0` shows it): put end-state conservation checks in `invariant`, guarded by an "everything done" predicate.
- `.cover(name, |model, obs| goal)` and `.find(...)` ask about every accepted history, `.cover_quiet(...)` and `.find_quiet(...)` only about terminal ones. A `.cover_quiet(...).check()` goal proves `History::quiet` ran and passed there; `find*` checks no rules, so its witness proves only reachability.
- Where each history step takes milliseconds, `.threads(n)` can run `check`, `cover*`, and `find*` several times sooner with deterministic results matching one thread, for a `Sync` model with `Send + Sync` events (and `Sync` `find*` goals). Microsecond replays can lose, and `.parallel()` competes with the other tests `cargo test` runs.
- Under `.up_to(d)`, pick the smallest `d` reaching every witness, then 1–2 deeper. For deeper runs, use `CARGO_PROFILE_RELEASE_DEBUG_ASSERTIONS=true cargo test --release` so production `debug_assert!`s stay live at release speed.

## Async & futures

1. **Sans-IO core**: prefer `Machine` (plus `Fair` for liveness) when the async layer wraps a pure state machine.
2. **Real `Future`s (`klaw::tasks::Tasks`)**: spawn 2–3 futures in `History::init`, then apply one `TaskStep` in each `History::step`. Where the only events are polls and cancels, use `TaskStep` as the event, with `tasks.offer_with_cancels(history, max_cancels, out)` and `if state.tasks.apply(step).is_err() { return cx.refuse(); }`. For a mixed event enum, use `tasks.offer_into` or `tasks.offer_cancels_into` and apply the extracted `TaskStep`. Spawn persistent drivers (e.g. a connection loop) with `tasks.spawn_background`, so `is_stuck`, `is_settled`, and `all_done` judge only foreground tasks while a ready driver still counts as progress. In `invariant`, return `tasks.check_stuck()` when no external event (such as I/O delivery) can wake a parked task or driver, and otherwise reject `tasks.orphaned()`, a parked task whose waker nothing holds (offering `Cancel` on parked tasks hides lost wakeups from `quiet()`). Return `tasks.check_settled()` in `quiet`. External events touching task-owned state must run inside or wake the owning task.
   - **Stale wakers**. Each poll passes a fresh `Waker`. A parked foreground task with no surviving copy of the latest waker is orphaned and fails `tasks.check_stuck()`. Waking a superseded waker sets a separate diagnostic, `tasks.stale_waker()` and `tasks.is_stale_waker(id)`. Reject it only if the model forbids such wakes. A notify list may legally wake both old and current registrations.
   - **Spurious polls** are opt-in, for hand-written `Future` state machines: wrap `TaskStep` in your own event enum with a `Spurious(TaskId)` variant, offer it for `tasks.active()` while the history holds fewer than 1–2 of them, and apply it with `tasks.poll_spurious(id)`. Assert on outputs so a future that assumes every poll means readiness fails.
   - **Unchecked**: report wakers a future stores in itself (the cycle looks like a live registration), and a foreground waker held by a permanently parked background driver; both evade `orphaned()`, and `is_stuck()` stays false while another task is ready. If external events can wake tasks, `is_stuck()` cannot tell a lost wakeup from a legitimate wait, so assert progress in `quiet` or the model's own invariant.
3. **Runtime-coupled async (e.g. Tokio)**: drive a single-threaded paused runtime in `History::init` and `History::step` with deterministic selection (`biased;` in `tokio::select!`) and `.audit()`. Report that intra-runtime task interleavings remain unchecked (use `shuttle`/`madsim` for those).

## Soundness, differential checks & liveness

- **Pure & deterministic**: no clocks, sleeps, OS RNG, threads, or I/O in `init`/`step`/`events`; inject time/randomness as events; iterate `BTreeMap`/`Vec`, never `HashMap`/`HashSet`. `.audit()` checks repeated calls (property predicates too under `.live()` and `.properties()`, and fairness under `.live()`), refusal purity, fingerprints, `Eq`/`Hash` agreement, and canonical keys (comparing `Debug` output for events and emitted outputs, which must be stable), but cannot prove purity.
- **`Eq`/`Hash` completeness**: `Eq` must cover every field read by steps or rules, and under `.fingerprint()` `Hash` too; equal states must feed `Hash` the same input in any mode, or `.live()` panics; prefer derives (nothing catches a field both skip).
- **Small finite domains**: 2–3 peers/ids/messages, capped arrivals/retries, saturating counters; use `max_states`/`max_depth` only as a backstop.
- **Differential checking**: wrap both implementations in one `Machine`/`History` and record divergences (including accept/refuse mismatches) in state rather than returning `Disabled`.
- **Recoverability**: run `.properties(&[Property::recoverable("name", |s| ...)])` on any `Machine`, no `Fair` needed, to prove some path back to a good state remains from every reachable state (`can_reach` from the states a predicate picks, `recoverable_within` and `can_reach_within` in at most `k` steps), returning a shortest trace to the first wedged state. It says recovery stays possible, not that it happens; use `leads_to` for that. `.live(&[...])` takes these too, in one search.
- **Step deadlines**: `Property::eventually_within("name", k, target)` and `leads_to_within("name", k, from, target)` prove every path reaches the target in at most `k` steps, under `.properties()` or `.live()`, returning a shortest trace that misses it; never put step counters in `Machine` state. Every event counts, promised or not, except a step back into the same state; a state short of the target with no other step misses the deadline. They read no fairness, so pair them with `eventually` or `leads_to` under `.live()` to rule out a behavior that stops stepping. Tighten `k` until it fails and read the trace: it is the worst case.
- **Past-time rules**: `.properties(&[Property::once("name", |s| when, |s| earlier)])` proves every path into a `when` state passed an `earlier` one, with no ghost state. `historically(name, when, always_so_far)` asks that every state so far held, and `since(name, when, kept, since_when)` that `kept` held in every state after some `since_when` one. All count the current state, need no `Fair`, mix into `.live(&[...])`, and return a shortest trace. For a rule about one step, use `cx.require`.
- **Liveness**: implement `Fair::fairness(&self, event, next, out)`, pushing a `Fairness::Weak(class)` or `Strong(class)` for each promise covering the step into `next`, and nothing (or `Unfair`) where none does (weak = taken if enabled continuously, strong = if enabled infinitely often; a class keeps one strength), and run `.live(&[Property::eventually("name", |s| ...)])` (also `settles`, `leads_to`, `steps_settle`), returning a stem+cycle lasso on violation. Justify every fairness class from the real environment and verify dropping a needed class breaks the property.
- **Overlapping fairness**: a class is a TLA+ action, so push every class whose formula covers the step, reading `next` where the outcome decides. Splitting overlapping actions into disjoint classes promises more than the formula and can pass a broken property. The [template](#template) promises `WF_vars(Next) /\ SF_vars(Deliver)`, where a receive may drop the message.

## Report

For each rule: verdict (proved in model, counterexample + regression test, or inconclusive), bounds (`distinct`, `depth`, history `max_depth` or `up_to`, `Exceeded` levels), assumptions (environment, fairness, `.canonical()` or `.quotient()` keys, exact vs `.fingerprint()`), witnesses, any committed negative tests, `.audit()` scope, and unchecked behavior.
