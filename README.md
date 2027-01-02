<p align="center">
  <a href="https://klaw.kixel.me/"><img src="https://klaw.kixel.me/og.png" width="100%" alt="klaw · Model checking for Rust. Prove it holds. Or see it break."></a>
</p>

<p align="center">
  <a href="https://klaw.kixel.me/">klaw.kixel.me</a> ·
  <a href="https://docs.rs/klaw/">Docs</a> ·
  <a href="https://crates.io/crates/klaw">crates.io</a>
</p>

## Quick start

```sh
cargo add --dev klaw
```

klaw has no feature flags and needs Rust 1.88 or later. Describe each event, and the rule that must hold in every state:

```rust
use klaw::{Machine, Step};

#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
struct Job {
    running: bool,
    canceled: bool,
    completed: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Event {
    Start,
    Cancel,
    Complete,
}

impl Machine for Job {
    type Event = Event;

    // Every event that may happen; `step` refuses the ones that can't.
    fn events(&self, out: &mut Vec<Event>) {
        out.extend([Event::Start, Event::Cancel, Event::Complete]);
    }

    fn step(&self, event: &Event, cx: Step<'_, Self>) -> klaw::Transition {
        let ended = self.canceled || self.completed;
        match event {
            Event::Start if !self.running && !ended => cx.update(|next| next.running = true),
            Event::Cancel if !ended => cx.update(|next| next.canceled = true),
            // The bug: this should also check `!self.canceled`.
            Event::Complete if self.running && !self.completed => cx.update(|next| next.completed = true),
            _ => return cx.refuse(),
        }
    }

    fn invariant(&self) -> Result<(), &'static str> {
        if self.canceled && self.completed { Err("CompletedAfterCancel") } else { Ok(()) }
    }

    // A state with no events left is a deadlock unless this accepts it.
    fn quiet(&self) -> Result<(), &'static str> {
        if self.canceled || self.completed { Ok(()) } else { Err("Deadlock") }
    }
}

fn main() {
    let error = klaw::checker(Job::default()).check().unwrap_err();
    assert_eq!(error.to_string(), "\
CompletedAfterCancel broken after 3 steps:
0: Job { running: false, canceled: false, completed: false }
1: Start
   Job { running: true, canceled: false, completed: false }
2: Cancel
   Job { running: true, canceled: true, completed: false }
3: Complete
   Job { running: true, canceled: true, completed: true }
");
}
```

klaw tries every order of the events and prints a shortest one that breaks the rule, as the string above shows.
This repository’s tests run the snippet, so that is its exact output.

[Watch the search run](https://klaw.kixel.me/#how) on a fuller version of this job, or start from an example:
[a job and its fix](examples/job_cancel.rs) ·
[recovery, deadlines, and the past](examples/graph_properties.rs) ·
[liveness and fairness](examples/liveness_fairness.rs) ·
[threads and symmetry](examples/parallel_symmetry.rs) ·
[bounded histories](examples/history.rs) ·
[async tasks](examples/async_tasks.rs) ·
[refinement](examples/refinement.rs)

## What klaw checks

| To check | Use |
| :--- | :--- |
| Rules and deadlocks in every reachable state of a [`Machine`](examples/job_cancel.rs) | `klaw::checker(init).check()`, with `invariant`, `transition`, and `quiet` |
| That a state or step is reachable, so a rule was put to the test | `.cover(name, goal)`, `.cover_quiet(name, goal)`, `.cover_step(name, goal)` |
| [Recovery, step deadlines, and the past](examples/graph_properties.rs), with no fairness to declare | `.property(Property::recoverable(..)).properties()` with `Property::recoverable`, `eventually_within`, `once`, `historically`, or `since` |
| [Liveness](examples/liveness_fairness.rs) under the weak and strong fairness a `Fair` machine promises, whose classes may overlap | `.property(Property::eventually(name, goal)).live()` |
| A concrete protocol stutter-simulates an abstract protocol | `klaw::refinement(concrete, abstract_init, project)` |
| Code that can't be cloned, by [advancing its live history state](examples/history.rs) | `klaw::history(model).max_depth(d)` or `.up_to(d)` |
| [Real futures](examples/async_tasks.rs) for lost wakeups, stale wakers, and cancel safety | `klaw::history` with `klaw::Tasks` |
| One schedule, such as a counterexample kept as a regression test | `klaw::walk(init).run(events)` |
| The model itself, including determinism, `Eq`, `Hash`, and reduction keys | `.audit()` on a finite instance, `.audit_limit(n)` on a concrete prefix, or `.audit_merges()` across a finite reduced graph (checks up to two steps per merge) |

Give each property in a check a unique name. A rule like “every request gets a reply” could pass
if the model never makes a request. To catch that, `.live()` and `.properties()` return
`Error::Vacuous` for unreachable triggers in `leads_to`, `leads_to_within`, `can_reach`,
`can_reach_within`, `once`, `historically`, and `since`. An immediate reply counts. Use
`.allow_vacuous()` on a property only when its trigger may legitimately be absent.

| To search | Use |
| :--- | :--- |
| [Fewer states](examples/parallel_symmetry.rs), by symmetry or dropping what nothing reads | `.canonical(key)`, `.quotient(key)` |
| On several threads, preserving verdicts and shortest safety traces (ties may differ) | `.parallel()` for every core, or `.threads(n)` |
| Within a bound, failing rather than passing if the model outgrows it | `.max_states(n)`, `.max_depth(d)`, `.max_histories(n)` |
| With live progress or a time deadline | `.on_progress(f)` |

A passing search returns a `klaw::Report<P>` with counts in `report.stats` and a shortest path
for each coverage goal. `report.witness(name)` borrows that path as a `&Trace<M>` for a
machine or a `&Vec<E>` for a history. Reading it never runs the model again.

klaw matches machine states or their reduction keys by a 128-bit hash. Even without an audit, a hit while
the table is unsharded checks `Eq` and panics on a collision. This covers only the first `SPLIT` states
(16,384, or 64 under Miri). A hit while full is checked. Admitting the next new state or sharing work
between workers drops all exact copies. Parallel searches start unsharded and can split early. After the
split, even hits on earlier states rely on the hash alone. For potentially heap-backed states or
keys, the guard can replay a deep path on a hit to avoid keeping a growing log at every depth.

Among 100 million states the chance of a random collision is about 10⁻²³. Unequal states must feed
`Hash` different input, or a broken model could pass. `#[derive(Hash)]` does this for integers, strings, and the standard library's collections of them. Run
`.audit()`, which reports such states, on a model with any other field or a handwritten `Hash`: one may skip a field, a
`PathBuf` hashes `x` and `/x` alike, and some crates' collections leave out their length.

`.canonical(key)` and `.quotient(key)` require an explicit choice before any search.
Use `.audit()` on a finite model, `.audit_limit(n)` for a positive number of concrete states, or
`.audit_merges()` after setting a key. One audit covers the whole builder, even choices made later.
If you already audited the same key and hash on a smaller instance, you can skip that work with
`.assume_sound()` after the key. A bad key can then hide a violation.

For `.canonical`, `.quotient` and keyed histories, `.audit_merges()` compares behavior at each
merge and one step further, including the outgoing steps at both points. It cannot rule out later
divergence. `max_depth`, `max_states` and `max_histories` can cut the comparison short. The report
describes the search only. Even a passing search says nothing about unchecked continuations.
Use a full `.audit()` on a small finite instance too.

Symmetric peers can use `.quotient(canonical_key).audit().property(property).live()` when rules,
goals, properties, and fairness classes are invariant, including a global `WF(Next)` promise.

If your code panics, such as on a `debug_assert!`, klaw names the shortest events that reach it.

## Refinement checking

`klaw::refinement(concrete, abstract_init, project)` wraps a concrete `Machine` as another
`Machine`. A concrete step may stutter when its projection is unchanged. Otherwise the adapter
requires one enabled abstract step to reach the projected target without breaking an abstract step or
transition rule. It reports the broken rule, or `RefinementStep` if no abstract step reaches the
target. Concrete and projected invariants are checked on each visited state. The default existential matching tries every abstract event. Use
`.map_event(|concrete, event, next| ...)` when a direct event mapping avoids trying every candidate abstract step.

The initial projection and abstract invariant are checked at construction. A concrete terminal
state also requires the projected abstract state to be quiet and, by default, to have no enabled
abstract event. Call `.allow_early_quiet()` only for an abstract specification that intentionally
allows stopping before all optional events are disabled. The adapter retains only the concrete
state in equality, hashing, and traces, so cycles returning to the concrete root do not split.
All checker terminals, audits, reductions, parallel searches, and `walk` work on the adapter.
Predicates receive the adapter state, so reach the concrete value with `state.concrete()`. The
adapter does not inherit abstract fairness or prove abstract progress. Express projected progress
with a property over the adapter and call `.live()`.

## For agents

Point your agent at [SKILL.md](skills/klaw/SKILL.md) for the full modeling workflow, or
[llms.txt](https://klaw.kixel.me/llms.txt) for a one-page API reference with templates to copy
([llms-full.txt](https://klaw.kixel.me/llms-full.txt) bundles both with the crate docs and examples).

```text
Use klaw to check the most consequential implicit invariants in my
production Rust code, following
https://klaw.kixel.me/SKILL.md.
For each rule, call the shipped code from a state machine, bounded
history, or async task-polling model, audit the model, and find a
witness that its preconditions are reachable. Turn each counterexample
into a regression test. Report bounds, assumptions, and what the model
leaves unchecked.
```

## Catch bugs your tests miss

Some bugs only show up when events happen in just the wrong order.
With klaw, you don’t have to guess which order that is.

- **Cover more cases.** Describe what must always be true. klaw can check that rule
  across millions of cases in your model without a separate test for each one.
- **Check the Rust you ship.** Your agent builds a model that calls your production
  functions directly. Change a function and the next run checks the updated code.
- **Reproduce rare bugs.** Get the shortest sequence of events that breaks a safety rule.
  Replay it to see what went wrong and verify your fix.

## 296,373 states in 0.129 seconds

klaw and TLC both passed MoQ’s SendCreditStreams model and reported the same distinct state count.
On one thread, klaw at commit [0496f9457a9b4fa1eb22375ac6869744c4c4a71b](https://github.com/kixel-ai/klaw/commit/0496f9457a9b4fa1eb22375ac6869744c4c4a71b) checked safety **367×** as fast as TLC and liveness
under weak fairness (`WF`) **326×** as fast. Both checks used under **0.8%** of TLC’s peak memory.

| Checker | States matched by | Safety | Liveness (`WF`) |
| :--- | :--- | ---: | ---: |
| **klaw** | 128-bit hash | **0.129 s**, 15.8 MiB | **0.177 s**, 21.0 MiB |
| TLC 1.7.4 | 64-bit hash | 47.3 s, 2.70 GiB | 57.5 s, 2.75 GiB |

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="https://raw.githubusercontent.com/kixel-ai/klaw/main/assets/charts/vs-tlc-dark.svg">
  <img src="https://raw.githubusercontent.com/kixel-ai/klaw/main/assets/charts/vs-tlc-light.svg" alt="Search throughput and peak memory of klaw and TLC on SendCreditStreams, for safety and liveness on 1 and 8 threads" width="100%">
</picture>

<sub>Medians of five runs on a shared Linux x86-64 host with klaw commit 0496f9457a9b4fa1eb22375ac6869744c4c4a71b, using the 128-bit matching that is now its only kind. klaw checks a compiled Rust port of the TLA+ spec, which TLC interprets.
The table shows search time and peak RSS. TLC excludes JVM startup. Its full process took 47.8 s and 58.1 s.</sub>

**Against [Stateright](https://github.com/stateright/stateright)**, which matches states by a 64-bit hash, klaw ran the
three single-threaded safety checks below 1.6× to 2.0× as fast in 45% to 52% of the peak memory.
On eight threads it was 1.5× to 2.1× as fast.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="https://raw.githubusercontent.com/kixel-ai/klaw/main/assets/charts/vs-stateright-dark.svg">
  <img src="https://raw.githubusercontent.com/kixel-ai/klaw/main/assets/charts/vs-stateright-light.svg" alt="Single-thread safety throughput and memory per state of klaw and Stateright on three models" width="100%">
</picture>

**Scaling to 8 threads** raised median throughput from 1.57 million to 12.57 million states per second
for the same parallel search. It checked 10.97 million states in 0.872 s (0.860–0.912 s)
in the scaling runs and 0.869 s (0.823–0.909 s) in the separate comparison runs on this shared host.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="https://raw.githubusercontent.com/kixel-ai/klaw/main/assets/charts/scaling-dark.svg">
  <img src="https://raw.githubusercontent.com/kixel-ai/klaw/main/assets/charts/scaling-light.svg" alt="klaw's throughput on 1, 2, 4, and 8 threads on 10.97 million states" width="100%">
</picture>

[See the measurements](bench/compare/README.md#methodology) · [Raw results](bench/compare/results.csv) · [Scaling runs](bench/compare/scaling.csv)

## How MoQ uses klaw

[Media over QUIC](https://github.com/moq-dev/moq) checks [subscription changes][ranges] against the
same Rust functions it ships. Its [session tests][session] advance short event histories through a
fresh connection to check that the reader accounts for every group it’s owed.

[ranges]: https://github.com/moq-dev/moq/blob/c0dfa0d0d4f64f553494a65218b3a376cc679d05/rs/moq-net/src/lite/bounds_tests.rs
[session]: https://github.com/moq-dev/moq/blob/c0dfa0d0d4f64f553494a65218b3a376cc679d05/rs/moq-net/src/lite/accounting_model.rs

## How klaw compares

klaw visits every state its model can reach, so it suits protocols and state machines whose bounded state space fits in memory.
It covers only the events your model offers. Stateright and TLC are its closest alternatives. The rest answer different questions, and work well alongside it.

| Tool | What it’s for | What klaw does differently |
| :--- | :--- | :--- |
| [Stateright](https://github.com/stateright/stateright) | Explicit-state checking of Rust models, with an actor framework, linearizability testers, and a web explorer | Matches states by a 128-bit hash, where Stateright keeps 64 bits. Checks liveness under weak and strong fairness, including on cycles, plus recovery and past-time properties. Runs code that isn’t `Clone` and real futures, audits the model, and has one dependency, `hashbrown`. [Benchmarks](bench/compare/README.md) |
| [TLA+ and TLC](https://github.com/tlaplus/tlaplus), [Quint](https://github.com/quint-co/quint) | Specifying and checking a design in its own language, before or apart from the code | Calls the Rust you ship from `cargo test`, so no separate spec can drift from it. On MoQ’s SendCreditStreams, single-threaded safety checking used 0.6% of TLC’s peak memory. [Benchmarks](bench/compare/README.md) |
| [proptest](https://github.com/proptest-rs/proptest), fuzzing | Sampling random inputs, including spaces far too large to enumerate | Tries every event order in the model rather than a sample, so a pass covers all of them. Finds a shortest trace without shrinking, and checks deadlocks and liveness |
| [loom](https://github.com/tokio-rs/loom), [shuttle](https://github.com/awslabs/shuttle), [turmoil](https://github.com/tokio-rs/turmoil) | Running real code under controlled schedules: loom for atomics and memory ordering, shuttle for threads, turmoil for simulated networks | Complements them. Explores every order of a model’s events, or of a future’s polls and cancellations, with no replacement for your runtime or atomic types. It doesn’t check thread interleavings or memory ordering |
| [Kani](https://github.com/model-checking/kani), [Miri](https://github.com/rust-lang/miri), [Verus](https://github.com/verus-lang/verus) | Kani checks all values of symbolic inputs with a solver, Miri finds undefined behavior in the runs it interprets, and Verus proves annotated code for unbounded inputs | Runs compiled Rust over ordinary collections, with no solver or proof annotations, and checks protocols and liveness. Its cost grows with the number of states, and it covers only the values you enumerate |

---

<a href="https://klaw.kixel.me/"><img src="https://klaw.kixel.me/klaw.svg" alt="klaw" width="120"></a>

Licensed under either [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE), at your option.
