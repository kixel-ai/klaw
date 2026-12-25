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

## 100x faster than TLC, matching state count

Both checkers passed MoQ’s SendCreditStreams safety check and counted **296,373 distinct states**.
klaw used **under 0.5%** of TLC’s peak memory.

| Checker | Time | Peak memory |
| :--- | ---: | ---: |
| **klaw** | **0.159 s** | **15.3 MiB** |
| TLC | 16.293 s | 3.34 GiB |

<sub>Medians of three single-worker safety checks on Linux. klaw 0.4.0 (then named kla) timed the in-process search with
128-bit fingerprints, now opt-in with `.fingerprint()`. Its exact matching, the default since 0.7, took 0.320 s and 35.9 MiB: 51x faster
than TLC in about 1% of the memory. Timing for TLC 1.7.4, the TLA+ model checker, includes JVM startup. Memory is peak RSS.</sub>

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
