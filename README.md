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
https://github.com/kixel-ai/klaw/blob/main/skills/klaw/SKILL.md.
For each rule, call the shipped code from a state machine, bounded
history, or async task-polling model, audit the model, find a witness
that its preconditions are reachable, and confirm a deliberately
broken variant fails. Turn each counterexample into a regression
test. Report bounds, assumptions, and what the model leaves unchecked.
```

## Three calls break MoQ’s group spans

[Media over QUIC](https://github.com/moq-dev/moq) promises that no group starts inside a finished
group’s span (`StartOutsideSpans`). klaw replayed histories, shortest first, through MoQ’s
production `track::Producer` and `group::Producer` until one broke it:

1. `append_group(1)`: group 0 starts at 1 ms.
2. `append_group(2)`: group 1 starts at 2 ms.
3. `finish_at(3)` on group 0: its span `[1, 3)` now covers group 1’s start.

The producers accept all three, since they never check a finished span against the other groups’
starts. klaw found it in 0.8 ms and 215 replays. The model calls the shipped code directly:

```rust
impl klaw::History for Spans {
    type Event = Op; // Append(time), Frame(group, time), Finish(group, end), ...
    type Observation = Vec<Span>;

    fn events(&self, history: &[Op], spans: &Vec<Span>, out: &mut Vec<Op>) { /* every call at 1, 2 and 3 ms */ }

    // Replay on a fresh moq-net track. A call the producer refuses is Disabled.
    fn replay(&self, history: &[Op]) -> Result<Vec<Span>, klaw::Disabled> { /* ... */ }

    fn invariant(&self, spans: &Vec<Span>) -> Result<(), &'static str> {
        for a in spans {
            for b in spans {
                if a.end.is_some_and(|end| a.start < b.start && b.start < end) {
                    return Err("StartOutsideSpans");
                }
            }
        }
        Ok(())
    }
}

let trace = klaw::history(Spans, 3)
    .find(|model, spans| model.invariant(spans) == Err("StartOutsideSpans"))?;
// [Append(1), Append(2), Finish(0, 3)]
```

The bug is still open: MoQ’s [`spans_overlap` test](https://github.com/moq-dev/moq/blob/ae16402742ed6fe9f20861206204f97150efe1da/rs/moq-net/src/model/spans_model.rs#L210-L222) pins this trace until
[the producers refuse it](https://github.com/moq-dev/moq/blob/ae16402742ed6fe9f20861206204f97150efe1da/quest/0.22.0/group-span-overlap.md).
[Reproduce the search](bench/history-baseline/README.md#reproduce).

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
128-bit fingerprints. Timing for TLC 1.7.4, the TLA+ model checker, includes JVM startup. Memory is peak RSS.</sub>

[See the measurements](bench/compare/README.md#methodology) · [Raw results](bench/compare/results.csv)

## How MoQ uses klaw

[Media over QUIC](https://github.com/moq-dev/moq) checks [subscription changes][ranges] against the
same Rust functions it ships. Its [session tests][session] replay short event histories on a fresh
connection to check that the reader accounts for every group it’s owed.

[ranges]: https://github.com/moq-dev/moq/blob/c0dfa0d0d4f64f553494a65218b3a376cc679d05/rs/moq-net/src/lite/bounds_tests.rs
[session]: https://github.com/moq-dev/moq/blob/c0dfa0d0d4f64f553494a65218b3a376cc679d05/rs/moq-net/src/lite/accounting_model.rs

## For agents

Point your agent at the [klaw skill](skills/klaw/SKILL.md) for the full workflow.

### Choose a model

- **Explore states.** Use this when a snapshot tells you what can happen next. Include every field
  that affects behavior or the rules. The checker can merge paths with the same future.
- **Replay histories.** Use this when live state is hard to copy or earlier events matter. Replay each
  sequence from a fresh start with [`klaw::history`](examples/history.rs), which stores no live
  state and returns a shortest failing sequence. A pass covers only sequences up to the length
  you chose. If a sequence can legitimately end early, implement `History::quiet` to check
  what must be true when no event can extend it. The default reports a deadlock.
- **Check async futures.** Pair `klaw::history` with [`klaw::tasks::Tasks`](examples/async_tasks.rs)
  to poll and cancel real `Future`s with coalescing `Waker`s — catching cancel-safety and
  lost-wakeup bugs with zero async runtime dependencies. For Tokio-coupled code, drive a
  single-threaded deterministic runtime inside `History::replay` (with `biased;` selects and
  `.audit()`). klaw is complementary to runtime schedulers like `loom`, `shuttle`, and `turmoil`:
  it explores your model's event and poll/cancel interleavings exhaustively rather than replacing
  your async runtime.

### Check the result

- **Check progress.** Use liveness on the state graph for promises that something eventually happens.
  State which actions the environment must let run and why.
- **Find a witness.** Confirm that the model can reach the condition each rule depends on.
  Use `.cover(name, predicate).check()` to require a witness while checking rules. A broken
  rule takes precedence over missing goals. Replay failures against production code.
- **Audit the model.** Add `.audit()` while developing. It panics when the model breaks the
  checker's assumptions: events or steps that differ on repeat, a refused step that changes the
  state, unequal states sharing a fingerprint, or states sharing a symmetry key that behave
  differently. A pass is not a proof of purity.
- **Report the limits.** State the bounds you checked. The default 128-bit fingerprints assume
  no collisions. Compare full states with `.exact()` to remove that assumption. A search cut short
  by a resource limit is inconclusive: its `Exceeded::levels` show how many states each depth
  added, and `Stats::refused` counts offered events the machine refused.

---

<a href="https://klaw.kixel.me/"><img src="https://klaw.kixel.me/klaw.svg" alt="klaw" width="120"></a>

Licensed under either [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE), at your option.
