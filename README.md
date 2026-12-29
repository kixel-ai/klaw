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
[threads, symmetry, and fingerprints](examples/parallel_symmetry.rs) ·
[bounded histories](examples/history.rs) ·
[async tasks](examples/async_tasks.rs)

## What klaw checks

| To check | Use |
| :--- | :--- |
| Rules and deadlocks in every reachable state of a [`Machine`](examples/job_cancel.rs) | `klaw::checker(init).check()`, with `invariant`, `transition`, and `quiet` |
| That a state or step is reachable, so a rule was put to the test | `.cover(name, goal)`, `.cover_quiet(name, goal)`, `.cover_step(name, goal)` |
| [Recovery, step deadlines, and the past](examples/graph_properties.rs), with no fairness to declare | `.property(Property::recoverable(..)).properties()` with `Property::recoverable`, `eventually_within`, `once`, `historically`, or `since` |
| [Liveness](examples/liveness_fairness.rs) under the weak and strong fairness a `Fair` machine promises, whose classes may overlap | `.property(Property::eventually(name, goal)).live()` |
| Code that can't be cloned, by [advancing its live history state](examples/history.rs) | `klaw::history(model).max_depth(d)` or `.up_to(d)` |
| [Real futures](examples/async_tasks.rs) for lost wakeups, stale wakers, and cancel safety | `klaw::history` with `klaw::Tasks` |
| One schedule, such as a counterexample kept as a regression test | `klaw::walk(init).run(events)` |
| The model itself, including determinism, `Eq`, `Hash`, and reduction keys | `.audit()` on a finite instance, `.audit_limit(n)` on a concrete prefix, or `.audit_merges()` across a finite reduced graph (checks one step per merge; pair with `.audit()` on a small instance) |

Give each property in a check a unique name. A rule like “every request gets a reply” could pass
if the model never makes a request. To catch that, `.live()` and `.properties()` return
`Error::Vacuous` for unreachable triggers in `leads_to`, `leads_to_within`, `can_reach`,
`can_reach_within`, `once`, `historically`, and `since`. An immediate reply counts. Use
`.allow_vacuous()` on a property only when its trigger may legitimately be absent.

| To search | Use |
| :--- | :--- |
| [Fewer states](examples/parallel_symmetry.rs), by symmetry or dropping what nothing reads | `.canonical(key)`, `.quotient(key)` |
| On several threads, preserving verdicts and shortest safety traces (ties may differ) | `.parallel()` for every core, or `.threads(n)` |
| In less memory, matching states by a 128-bit hash | `.fingerprint()` |
| Within a bound, failing rather than passing if the model outgrows it | `.max_states(n)`, `.max_depth(d)`, `.max_histories(n)` |
| With live progress or a time deadline | `.on_progress(f)` |

A passing search returns a `klaw::Report<P>` with counts in `report.stats` and a shortest path
for each coverage goal. `report.witness(name)` borrows that path as a `&Trace<M>` for a
machine or a `&Vec<E>` for a history. Reading it never runs the model again.

States are matched exactly by default, so no hash collision can hide one.
In 0.9, `.canonical(key)`, `.quotient(key)`, and `.fingerprint()` require an explicit choice before any search.
Use `.audit()` on a finite model, `.audit_limit(n)` for a positive number of concrete states, or
`.audit_merges()` after setting a key. One audit covers the whole builder, even choices made later.
If you already audited the same key and hash on a smaller instance, you can skip that work with
`.assume_sound()` after the last reduction or fingerprint. A bad key or collision can then hide a violation.

If your code panics, such as on a `debug_assert!`, klaw names the shortest events that reach it.

## For agents

Point your agent at [SKILL.md](skills/klaw/SKILL.md) for the full modeling workflow, or
[llms.txt](https://klaw.kixel.me/llms.txt) for a one-page API reference with templates to copy
([llms-full.txt](https://klaw.kixel.me/llms-full.txt) bundles both with the crate docs and examples).

```text
Use klaw to check the most consequential implicit invariants in my
production Rust code, following
https://raw.githubusercontent.com/kixel-ai/klaw/main/skills/klaw/SKILL.md.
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

## 250x faster than TLC, matching state count

Both checkers passed MoQ’s SendCreditStreams model and counted **296,373 distinct states**.
On one thread, klaw’s default exact matching checked its safety rules **264x** as fast and its liveness under
weak fairness (`WF`) **298x** as fast, in **about 1%** of TLC’s peak memory.

| Checker | States matched by | Safety | Liveness (`WF`) |
| :--- | :--- | ---: | ---: |
| **klaw** (default) | Exact `Eq` | **0.214 s**, 29.4 MiB | **0.215 s**, 35.1 MiB |
| klaw `.fingerprint()` | 128-bit hash | 0.187 s, 13.1 MiB | 0.214 s, 21.9 MiB |
| TLC 1.7.4 | 64-bit hash | 56.656 s, 2.74 GiB | 64.001 s, 2.73 GiB |

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="https://raw.githubusercontent.com/kixel-ai/klaw/main/assets/charts/vs-tlc-dark.svg">
  <img src="https://raw.githubusercontent.com/kixel-ai/klaw/main/assets/charts/vs-tlc-light.svg" alt="Search throughput and peak memory of klaw's exact and 128-bit matching and TLC on SendCreditStreams, for safety and liveness on 1 and 8 threads" width="100%">
</picture>

<sub>Medians of three runs on a shared Linux host with klaw 0.7.0. klaw checks a compiled Rust port of the TLA+ spec, which TLC interprets.
TLC’s time is the one it reports, which leaves out JVM startup; with it, TLC took 57.177 s and 64.647 s. Memory is peak RSS.</sub>

**Against [Stateright](https://github.com/stateright/stateright)**, on the same Rust models and one thread, exact matching was 1.2x to 1.3x
as fast, though Stateright matches states by a 64-bit hash. `.fingerprint()` took 35% to 43% of its memory. On 8 threads Stateright beat
exact matching on two of the three models. Exact matching costs most where states live on the heap: 2.9x Stateright’s memory on the alternating bit.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="https://raw.githubusercontent.com/kixel-ai/klaw/main/assets/charts/vs-stateright-dark.svg">
  <img src="https://raw.githubusercontent.com/kixel-ai/klaw/main/assets/charts/vs-stateright-light.svg" alt="Single-thread safety throughput and memory per state of klaw's exact and 128-bit matching and Stateright on three models" width="100%">
</picture>

**On 8 threads**, klaw checked 10.97 million states in 1.34 s, 7.4x as fast as the same parallel search on one.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="https://raw.githubusercontent.com/kixel-ai/klaw/main/assets/charts/scaling-dark.svg">
  <img src="https://raw.githubusercontent.com/kixel-ai/klaw/main/assets/charts/scaling-light.svg" alt="klaw's exact and 128-bit throughput on 1, 2, 4, and 8 threads on 10.97 million states" width="100%">
</picture>

[See the measurements](bench/compare/README.md#methodology) · [Raw results](bench/compare/results.csv)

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
| [Stateright](https://github.com/stateright/stateright) | Explicit-state checking of Rust models, with an actor framework, linearizability testers, and a web explorer | Matches states by exact `Eq` by default, where Stateright keeps a 64-bit hash. Checks liveness under weak and strong fairness, including on cycles, plus recovery and past-time properties. Runs code that isn’t `Clone` and real futures, audits the model, and has one dependency, `hashbrown`. [Benchmarks](bench/compare/README.md) |
| [TLA+ and TLC](https://github.com/tlaplus/tlaplus), [Quint](https://github.com/quint-co/quint) | Specifying and checking a design in its own language, before or apart from the code | Calls the Rust you ship from `cargo test`, so no separate spec can drift from it. On MoQ’s SendCreditStreams it took about 1/250 of TLC’s time and 1% of its memory. [Benchmarks](bench/compare/README.md) |
| [proptest](https://github.com/proptest-rs/proptest), fuzzing | Sampling random inputs, including spaces far too large to enumerate | Tries every event order in the model rather than a sample, so a pass covers all of them. Finds a shortest trace without shrinking, and checks deadlocks and liveness |
| [loom](https://github.com/tokio-rs/loom), [shuttle](https://github.com/awslabs/shuttle), [turmoil](https://github.com/tokio-rs/turmoil) | Running real code under controlled schedules: loom for atomics and memory ordering, shuttle for threads, turmoil for simulated networks | Complements them. Explores every order of a model’s events, or of a future’s polls and cancellations, with no replacement for your runtime or atomic types. It doesn’t check thread interleavings or memory ordering |
| [Kani](https://github.com/model-checking/kani), [Miri](https://github.com/rust-lang/miri), [Verus](https://github.com/verus-lang/verus) | Kani checks all values of symbolic inputs with a solver, Miri finds undefined behavior in the runs it interprets, and Verus proves annotated code for unbounded inputs | Runs compiled Rust over ordinary collections, with no solver or proof annotations, and checks protocols and liveness. Its cost grows with the number of states, and it covers only the values you enumerate |

---

<a href="https://klaw.kixel.me/"><img src="https://klaw.kixel.me/klaw.svg" alt="klaw" width="120"></a>

Licensed under either [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE), at your option.
