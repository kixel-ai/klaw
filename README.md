<p align="center">
  <a href="https://klaw.kixel.me/"><img src="https://klaw.kixel.me/og.png" width="100%" alt="klaw · Model checking for Rust. Prove it holds. Or see it break."></a>
</p>

<p align="center">
  <a href="https://klaw.kixel.me/">klaw.kixel.me</a> ·
  <a href="https://docs.rs/klaw/">Docs</a> ·
  <a href="https://crates.io/crates/klaw">crates.io</a>
</p>

## Agent prompt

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
same Rust functions it ships. Its [session tests][session] replay short event histories on a fresh
connection to check that the reader accounts for every group it’s owed.

[ranges]: https://github.com/moq-dev/moq/blob/c0dfa0d0d4f64f553494a65218b3a376cc679d05/rs/moq-net/src/lite/bounds_tests.rs
[session]: https://github.com/moq-dev/moq/blob/c0dfa0d0d4f64f553494a65218b3a376cc679d05/rs/moq-net/src/lite/accounting_model.rs

## For agents

Point your agent at [SKILL.md](skills/klaw/SKILL.md) for the full modeling workflow.
[llms.txt](https://klaw.kixel.me/llms.txt) is a one-page API reference with templates to copy.

| To check | Use |
| :--- | :--- |
| Every reachable state of a [`Machine`](examples/job_cancel.rs) | `klaw::checker(init).check()` |
| That a state or step is reachable | `.cover(name, goal)`, `.cover_step(name, goal)` |
| Liveness under the weak and strong fairness a `Fair` machine promises | `.live(&[Property::eventually(name, goal)])` |
| Recoverability, step deadlines, and what came before, with no fairness | `.properties(&[Property::recoverable(name, goal)])` |
| One schedule, such as a counterexample kept as a regression test | `klaw::walk(init).run(events)` |
| Fewer states, by symmetry or dropping what nothing reads | `.canonical(key)`, `.quotient(key)` |
| Code that can't be cloned, by [replaying its events](examples/history.rs) | `klaw::history(model).max_depth(d)` or `.up_to(d)` |
| [Real futures](examples/async_tasks.rs) for lost wakeups, stale wakers, and cancel safety | `klaw::history` with `klaw::Tasks` |

States are matched exactly, so no hash collision can hide one. `.fingerprint()` trades that for memory on a large model.
`.parallel()` runs `.check()`, `.live()`, and `.properties()` on every core, with the same verdict and trace.

klaw is complementary to runtime schedulers like `loom`, `shuttle`, and `turmoil`: it exhaustively checks your model's event and poll/cancel interleavings rather than replacing your async runtime.

---

<a href="https://klaw.kixel.me/"><img src="https://klaw.kixel.me/klaw.svg" alt="klaw" width="120"></a>

Licensed under either [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE), at your option.
