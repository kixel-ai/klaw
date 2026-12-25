# State matching in klaw

This benchmark compares klaw's two ways to identify visited states on moq's models, running
`klaw::checker(init).check()` and `.live()` with and without `.fingerprint()`. Both modes run the
same breadth-first search, rules, and liveness analysis.

| Mode | Search key | States kept after expansion |
| --- | --- | --- |
| 128-bit | One fixed-key 128-bit digest ([AES or SipHash](#aes-fingerprints)), with both words compared | None |
| Exact (default) | The digest's first 64 bits and an `Eq` comparison | One clone per distinct state |

The exact table clones only on insertion, into chunks that never move. Its index keeps half of
each state's hash, so growing it hashes and moves no state. Only a search's first
states, at most 16,384, are hashed and moved again, once, from one table into the shards. Liveness keeps its own index of
visited states, [described below](#compact-liveness).

## Workloads

- **Group spans** runs moq-net's depth-four history model through its real group and track producers.
  It checks frame order and frame coverage. The liveness property checks that accepted calls
  eventually stop changing the bounded history, allowing any behavior to stutter.
  [Group spans model](https://github.com/moq-dev/moq/blob/6287d5a4e501103ea420583381a78dd3e3da0389/rs/moq-net/src/model/spans_model.rs)
- **SendCreditLive**, **SendCreditStreams**, and **SendCreditStreams with four groups** use the
  existing Rust port of moq's send-credit spec. The first two have independent TLC state counts.
  The four-group run extends the two-stream configuration from three groups per subscription to
  four. All three check that every fair behavior eventually reaches a quiet state. The fairness
  class covers the entire `System` disjunction, as `WF_vars(System)` does in the spec.
  [Rust model and TLC counts](../compare/models/send_credit/world.rs)
  · [TLA+ specification](https://github.com/moq-dev/moq/blob/356509e8afce8f4de05189cb1fc7be85033aec02/rs/moq-net/verify/credit/SendCredit.tla)
- **Alternating bit**, in [abp.rs](abp.rs), runs two independent links of the alternating bit
  protocol over lossy FIFO channels of four slots each. Unlike the moq workloads its state graph is
  cyclic, and its liveness property needs strong fairness: the receiver keeps advancing only
  because receiving is strongly fair, since losses can disable it infinitely often. `abp-settles`
  adds three properties that are true everywhere.
- **Grid**, in [grid.rs](grid.rs), steps three counters to a limit, with one property of each
  kind: four-byte states and no cycle, so nearly all its time and memory is klaw's own.

klaw's unit tests cover a model whose states 1 and 2 deliberately feed `Hash` the same input. Exact
matching finds its safety violation and liveness cycle; fingerprint matching merges the two
states and misses both.

## Scaling in 0.7

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../../assets/charts/scaling-dark.svg">
  <img src="../../assets/charts/scaling-light.svg" alt="klaw's exact and 128-bit throughput on 1, 2, 4, and 8 threads on 10.97 million states" width="100%">
</picture>

Medians of three runs of `threads(n).check()` on SendCreditStreams with four groups, with klaw 0.7.0
on Linux x86-64, Rust 1.101.0, and an Intel Core Ultra 7 270K Plus (24 cores), shared with other work
at a load average of 14 to 24. Every run passed with the same states and steps. See each run in
[scaling.csv](scaling.csv). One thread here is the parallel search too; the serial `check` that klaw runs
by default is [slightly faster](../compare/README.md#results-medians-of-3-runs).

| Threads | Exact seconds | States/s | Peak bytes/state | 128-bit seconds | States/s | Peak bytes/state |
| ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 1 | 9.90 | 1,107,875 | 93.4 | 8.73 | 1,256,082 | 41.9 |
| 2 | 4.93 | 2,227,272 | 93.6 | 4.54 | 2,418,400 | 41.7 |
| 4 | 2.69 | 4,084,562 | 93.6 | 2.33 | 4,703,131 | 41.8 |
| 8 | 1.34 | 8,163,407 | 93.6 | 1.22 | 8,984,950 | 42.0 |

These are the only runs here of the send-credit model's [port to 0.7](../compare/README.md#workloads),
whose refusals clone nothing. The sections below measured it through an adapter that cloned the
state for each offered event, on the klaw of their time, so compare runs within a section only.

## Results

Three sequential runs per mode and checker on Linux x86-64, with Rust 1.98.1 and an AMD
Ryzen 9 5900XT. All 48 runs passed, and both modes agreed on every count.

| Workload | Distinct states | Generated steps | Inline bytes/state |
| --- | ---: | ---: | ---: |
| Group spans | 10,327 | 10,326 | 40 plus heap storage |
| SendCreditLive | 41,622 | 85,347 | 54 |
| SendCreditStreams | 296,373 | 897,885 | 54 |
| SendCreditStreams, four groups | 10,969,374 | 35,233,128 | 56 |

Each cell lists medians in 128-bit / exact order. Peak bytes per state includes the whole
process. See the individual runs and peak RSS in [results.csv](results.csv).

| Workload | Checker | States/s | Peak bytes/state |
| --- | --- | ---: | ---: |
| Group spans | Safety | 46,146 / 42,506 | 580.3 / 681.8 |
| Group spans | Liveness | 46,763 / 41,477 | 588.2 / 759.5 |
| SendCreditLive | Safety | 1,605,654 / 890,185 | 125.5 / 231.9 |
| SendCreditLive | Liveness | 1,246,250 / 709,254 | 211.0 / 261.5 |
| SendCreditStreams | Safety | 1,380,455 / 679,628 | 85.0 / 184.4 |
| SendCreditStreams | Liveness | 904,921 / 518,890 | 167.7 / 252.6 |
| SendCreditStreams, four groups | Safety | 657,272 / 458,259 | 66.5 / 160.6 |
| SendCreditStreams, four groups | Liveness | 544,488 / 281,180 | 156.7 / 211.2 |

On the largest workload, exact matching used 2.42× and 1.35× the 128-bit memory for safety and
liveness and reached 70% and 52% of its median throughput. The largest model stores all state
data inline. Group spans retains heap-backed histories at a smaller scale, and all four
moq workload graphs are acyclic. The alternating bit workload came later and is measured
[below](#cyclic-liveness).

At the scale of moq's 93.8 million-state SubscribeAccounting TLC run, independent uniform
fingerprints give a probability of at least one collision of about 1.3 × 10⁻²³ with 128 bits,
against about 1 in 4,200 with the 64 bits klaw used before. Widening the fingerprint still
merges unequal states with identical `Hash` input.

## Decision

Exact `Eq` matching is the default since 0.7, so that a `Hash` skipping a field `Eq` compares can
never silently drop states, with 128-bit fingerprints requested per run through
`.fingerprint()` where memory or time runs short.

The maintainer had earlier chosen 128-bit fingerprints as the default, with exact matching
requested per run, rejecting exact matching by default for its memory and throughput cost.
Keeping the 64-bit default was rejected because it leaves a higher accidental
collision risk. [Choice of default](https://github.com/kixel-ai/rust2/pull/1234#issuecomment-7353716093)
· [Choice of builder](https://github.com/kixel-ai/rust2/pull/1301#issuecomment-7395664897)
· [64-bit baseline measurement](https://github.com/kixel-ai/rust2/tree/12c8a87e670439699c08c7e3f141cbf9755c1bdc/kla/bench/state-matching)

## Cyclic liveness

The alternating bit workload reaches 810,000 distinct states through 12,744,000 steps, 112 inline
bytes each plus up to four channel allocations. Its `Progress` property, that the first link's
receiver advances each time it waits, holds only after the liveness analysis prunes and
re-splits components 20 times for a strongly fair class enabled but never taken, and drops 4
that starve a weakly fair one: 21 Tarjan passes. Promising receives only weak fairness breaks it.

One run each, on a host shared with other work, used peak bytes per state of 64.6 / 309.8
(128-bit / exact) for safety and 243.1 / 474.8 for liveness. Load made its throughput unreliable.

## Refusals without a clone

The search used to clone a state before offering it each event, even one `step` refused. It now
keeps one copy across refusals, which [`Machine::step`] must leave unchanged and the search
asserts did. A copy a step changed is restored before the next event with `clone_from`, which
reuses allocations where the type's `Clone` implements it, as `Vec` does and `#[derive(Clone)]`
does not.

Load on the shared host made wall-clock comparisons unreliable, so the table counts millions of
user-space instructions (`perf stat -e instructions:u`) for one 128-bit run of each binary, built
against `main`'s klaw and this one.

| Workload | Checker | Before | After |
| --- | --- | ---: | ---: |
| Group spans | Safety | 1,943 | 1,930 |
| Group spans | Liveness | 1,950 | 1,940 |
| SendCreditStreams | Safety | 2,133 | 2,158 |
| SendCreditStreams | Liveness | 3,050 | 3,005 |
| Alternating bit | Safety | 22,334 | 19,975 |
| Alternating bit | Liveness | 26,263 | 23,246 |

The heap-backed alternating bit state, offered mostly refused events, saves 11%. Group spans
does not change: its cost is its own `step`, which replays the whole history through moq's real
producers, so cloning was never what made it about 35 times slower per state than the
send-credit workloads.

The table predates making that assertion run in release builds too, where it compares the copy
with the state by `Eq` after each refusal. Over three wall-clock runs of each build on one
Windows host, it cost about 2% on the alternating bit (128-bit safety 2.15 to 2.19 seconds,
exact 3.12 to 3.23) and 6 to 11% on the smaller SendCreditStreams state (128-bit safety 0.175 to
0.186, liveness 0.260 to 0.289): a refusal there is cheap to clone, so comparing it costs
relatively more. A model whose refusal changes its state would otherwise pass in release builds
with successors that don't exist.

[`Machine::step`]: https://docs.rs/klaw/latest/klaw/trait.Machine.html#tymethod.step

## Parentless safety search

`check` used to keep every visited state's parent index and the event that reached it, which a
passing run never reads. It now keeps only the visited set and the frontier. A check that stops
frees both, then searches again to where it stopped, keeping a parent index and the event's
position among the parent's events, 8 bytes a state with no event clone, and replays the trace.
`find` and `live` keep those 8-byte entries from the start.

Medians of three runs per mode on one Windows 11 host with an Intel Core Ultra 7 260K, before and
after, in 128-bit / exact order. Every run passed with the same counts. See the individual runs in
[parentless.csv](parentless.csv).

| Workload | Checker | Peak bytes/state before | After | States/s before | After |
| --- | --- | ---: | ---: | ---: | ---: |
| Group spans | Safety | 827 / 966 | 783 / 923 | 38,341 / 36,991 | 40,545 / 39,830 |
| Alternating bit | Safety | 75.9 / 284.6 | 45.4 / 266.4 | 382,650 / 258,039 | 410,461 / 278,715 |
| Alternating bit | Liveness | 243.9 / 437.2 | 222.2 / 412.8 | 349,967 / 224,332 | 357,261 / 237,358 |
| SendCreditStreams | Safety | 102.9 / 194.8 | 76.2 / 173.5 | 1,888,474 / 1,034,983 | 1,963,981 / 1,048,298 |
| SendCreditStreams, four groups | Safety | 74.7 / 158.8 | 50.9 / 142.7 | 1,089,220 / 627,006 | 1,082,655 / 629,616 |
| SendCreditStreams, four groups | Liveness | 158.3 / 213.4 | 142.3 / 197.3 | 756,707 / 481,656 | 739,955 / 481,400 |

A passing 128-bit safety check now takes 32% less memory on the largest workload and 40% less on
the alternating bit, whose events are larger, at the same throughput. A check that stops pays
for the search to that point twice, and its second search keeps less than the first used to.

## Parallel safety search

This section measures the first parallel search, whose locked shards
[batched lookups](#batched-lookups) replaced. `check` and `find` run on several threads through
`.threads(n)` or `.parallel()`. Every thread expands states of the same level, claimed in small batches, and marks the states they reach in
one visited set split into 1,024 shards, each behind its own lock. One thread moves its states
into the same sharded set once it holds 16,384, then inserts without locking. A shard grows on its own, so a growing set holds two copies of one
shard rather than of the whole table, which is what cut one thread's peak memory below. A search
that stopped searched again on one thread, as one-thread `check` does, for the trace, which now
[runs on them all](#traces-on-several-threads).

Medians of three runs per mode on one Windows 11 host with an Intel Core Ultra 7 260K (20 cores),
shared with other work, before and after, in 128-bit / exact order. Every run passed with the
same states and steps. `check` is one thread through the serial search; after it, `threads(n)`
runs the parallel search. See the individual runs in [parallel.csv](parallel.csv).

| Workload | Checker | Seconds | States/s | Peak bytes/state |
| --- | --- | ---: | ---: | ---: |
| Alternating bit | `check` before | 2.24 / 3.38 | 361,938 / 239,889 | 45.4 / 266.5 |
| Alternating bit | `check` after | 2.34 / 3.32 | 346,016 / 243,960 | 41.3 / 236.3 |
| Alternating bit | 1 thread | 2.35 / 3.59 | 344,732 / 225,772 | 46.7 / 235.1 |
| Alternating bit | 2 threads | 1.43 / 2.13 | 567,520 / 380,204 | 47.9 / 227.1 |
| Alternating bit | 4 threads | 0.76 / 1.21 | 1,060,276 / 667,649 | 49.1 / 228.6 |
| Alternating bit | 8 threads | 0.49 / 0.80 | 1,655,292 / 1,012,669 | 50.4 / 233.1 |
| SendCreditStreams | `check` before | 0.183 / 0.331 | 1,615,453 / 895,423 | 75.7 / 177.1 |
| SendCreditStreams | `check` after | 0.185 / 0.324 | 1,598,257 / 915,603 | 74.2 / 143.1 |
| SendCreditStreams | 8 threads | 0.057 / 0.076 | 5,194,259 / 3,896,748 | 80.9 / 154.0 |
| SendCreditStreams, four groups | `check` before | 11.23 / 18.51 | 976,460 / 592,735 | 50.9 / 142.7 |
| SendCreditStreams, four groups | `check` after | 11.82 / 19.03 | 928,384 / 576,495 | 40.3 / 105.1 |
| SendCreditStreams, four groups | 1 thread | 11.58 / 19.44 | 947,390 / 564,394 | 46.5 / 111.4 |
| SendCreditStreams, four groups | 2 threads | 6.67 / 10.61 | 1,645,278 / 1,033,650 | 44.1 / 109.3 |
| SendCreditStreams, four groups | 4 threads | 3.38 / 5.45 | 3,245,558 / 2,012,468 | 43.7 / 108.3 |
| SendCreditStreams, four groups | 8 threads | 2.08 / 3.09 | 5,262,948 / 3,550,183 | 43.5 / 108.7 |

On the largest workload, 8 threads ran 5.6 / 6.3 times as fast as one, and one-thread `check`
peaked at 21% / 26% less memory with the sharded set. Its throughput moved within the spread of
runs on the shared host, where the locking one-thread parallel search ran as fast. The parallel
search keeps two whole levels at the switch between them, where the serial one queues about one,
so it peaks a little higher than one-thread `check`, still below `check` before. Larger thread
counts were left unmeasured to keep the shared host's load down.

## Batched lookups

The parallel search used to spawn its threads for every level, lock a shard for every step, and
count every new state on one shared atomic. Now its threads stay for the whole search, and the
1,024 shards are dealt into one part for each thread expanding a level. A thread collects the
states it steps into in bins of 64, one for each part, and locks a part once to look a whole bin
up, setting the bin aside while another thread holds the part. A level too narrow for a second
thread runs on the calling one, looking each state up in place.

Median milliseconds before / after on Linux aarch64 with Rust 1.100.1 and 64 Neoverse-V3 cores,
shared with other work at a load average of 40 to 100. The builds, on klaw at `2ae7731`, alternate
for 15 runs of the 20×20×600 grid and 5 of the rest. Every run passed with the same states and
steps. See each run in [batched.csv](batched.csv).

Exact matching:

| Workload | `check` | 1 | 2 | 4 | 8 | 16 | 32 | 64 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Grid 20×20×600 | 33 / 33 | 39 / 36 | 100 / 28 | 93 / 24 | 90 / 24 | 92 / 24 | 93 / 24 | 90 / 24 |
| Grid 100³ | 174 / 177 | 262 / 184 | 284 / 113 | 211 / 75 | 189 / 55 | 265 / 116 | 351 / 166 | 439 / 131 |
| Grid 200³ | 1,932 / 1,964 | 3,127 / 2,124 | 2,551 / 1,064 | 1,664 / 618 | 1,265 / 349 | 1,394 / 359 | 2,116 / 497 | 2,264 / 446 |
| SendCreditStreams | 262 / 246 | 275 / 248 | 174 / 132 | 95 / 67 | 69 / 39 | 58 / 20 | 60 / 15 | 77 / 38 |
| SendCreditStreams, four groups | 11,557 / 11,521 | 14,593 / 12,564 | 8,270 / 6,680 | 4,737 / 3,345 | 2,814 / 1,765 | 2,255 / 983 | 2,183 / 1,089 | 2,156 / 872 |
| Alternating bit | 2,305 / 2,473 | 2,846 / 2,634 | 2,148 / 2,009 | 1,446 / 1,228 | 984 / 846 | 858 / 638 | 803 / 631 | 870 / 699 |

128-bit fingerprints:

| Workload | `check` | 1 | 2 | 4 | 8 | 16 | 32 | 64 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Grid 20×20×600 | 31 / 30 | 44 / 32 | 98 / 27 | 90 / 23 | 96 / 23 | 94 / 25 | 92 / 23 | 92 / 24 |
| Grid 100³ | 182 / 183 | 293 / 188 | 299 / 124 | 210 / 82 | 208 / 64 | 270 / 80 | 362 / 107 | 716 / 128 |
| Grid 200³ | 2,045 / 2,045 | 3,090 / 2,049 | 2,494 / 1,163 | 1,615 / 673 | 1,365 / 478 | 1,643 / 547 | 1,737 / 469 | 2,587 / 475 |
| SendCreditStreams | 177 / 175 | 201 / 177 | 139 / 94 | 83 / 50 | 60 / 31 | 58 / 14 | 59 / 12 | 77 / 22 |
| SendCreditStreams, four groups | 10,456 / 9,894 | 11,337 / 10,552 | 6,836 / 4,349 | 3,985 / 2,185 | 2,369 / 1,126 | 2,027 / 608 | 2,018 / 418 | 2,206 / 554 |
| Alternating bit | 1,535 / 1,532 | 1,682 / 1,598 | 1,180 / 1,044 | 711 / 541 | 489 / 298 | 421 / 218 | 430 / 175 | 586 / 358 |

Every median on several threads improved, and none of `check`'s moved past its range. Past 32
threads little improved, though 64 threads never had 64 idle cores.

A search often has fewer cores than threads, as when several tests search at once. Held to 4 cores
by `taskset`, 5 runs each in [batched-pinned.csv](batched-pinned.csv):

| Workload | Matching | 4 | 8 | 16 |
| --- | --- | ---: | ---: | ---: |
| Grid 100³ | Exact | 156 / 56 | 177 / 76 | 200 / 102 |
| Grid 100³ | 128-bit | 147 / 53 | 172 / 75 | 209 / 102 |
| SendCreditStreams | Exact | 103 / 81 | 90 / 67 | 92 / 73 |
| SendCreditStreams | 128-bit | 74 / 47 | 84 / 52 | 81 / 54 |
| Alternating bit | Exact | 1,283 / 1,108 | 1,277 / 1,218 | 1,276 / 1,377 |
| Alternating bit | 128-bit | 759 / 619 | 690 / 626 | 701 / 719 |

On 16 threads the alternating bit's runs overlap, so neither build is faster there. An earlier
version had each thread alone look up its own part, answering the bins others sent it. It was as
fast with cores to spare, but held to 4 cores it took 2.2 and 5.1 seconds for the alternating bit on
8 and 16 threads, against 0.9 and 1.2 before, as each thread the host suspended stopped the rest.

Bins and each thread's allocator arena cost memory where states are large and threads many. The
alternating bit peaked at 282 MB, up from 211, on 32 threads in exact matching and at 345, up from
224, on 64. Four groups peaked at most 11% higher.

## Traces on several threads

A search on several threads that needed a trace used to search again on one: a `check` that stopped,
a `find` that met its goal, and a covered `check` whose witness was read. Now that search runs on
the threads too, keeping each state's way in and numbering each level's states as one thread would,
and `find` keeps them as it goes, so it searches once.

Median milliseconds before / after on 8 threads, over 5 alternating runs of each build, on Linux
aarch64 with 64 Neoverse-V3 cores shared with other work at a load average of 20 to 60. Before is
klaw at `8281c1b`. `cover` covers the quiet state and reads its witness, `find` finds it, `bounded`
is a `check` allowed one state too few, and `exhaust` finds what no state is. See each run in
[traces.csv](traces.csv).

| Workload | Matching | `cover` | `find` | `bounded` | `exhaust` | `check` |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| Grid 100³ | Exact | 243 / 127 | 225 / 70 | 224 / 115 | 48 / 70 | 49 / 47 |
| SendCreditStreams | Exact | 209 / 67 | 205 / 35 | 239 / 72 | 29 / 37 | 33 / 33 |
| Alternating bit | Exact | | | 3,212 / 1,666 | 751 / 970 | 749 / 716 |
| Alternating bit | 128-bit | | | 2,212 / 899 | 324 / 582 | 326 / 319 |

A `find` that meets no goal is the one that slows, by 1.3 to 1.8 times, and it peaks 9% to 73%
higher: it keeps ways in nothing reads. On one thread, a covered `check` that reads its witness did
not change.

The threads wait for each other up to three times a level, rather than once, so a host with fewer
free cores than threads gains less. Held to 4 cores by `taskset`, 8 threads took a median 1.9 times
less time on `bounded` SendCreditStreams and 1.4 times less on the alternating bit (128-bit), but
1.1 times more on Grid 100³, whose 298 levels are narrow and steps nearly free.

## Compact liveness

`live` used to look each step's target up twice, keep the table of visited states until the end,
and run Tarjan's algorithm over the whole graph for every property. Now:

- One lookup both marks a state and finds its number. The tables hold only numbers, sharded so
  each grows alone, beside one dense array of fingerprints or states.
- The tables are freed before the analysis. A broken property in 128-bit mode searches again to
  recall the fingerprints its lasso passes, checking a digest of every one visited; exact mode
  keeps the states instead.
- An edge takes 4 bytes, plus only the bits naming its fairness classes, and none where every edge
  has the same ones. Predicate results are packed alike.
- States on no cycle are peeled off in linear time before Tarjan's algorithm runs, and properties
  that hold over the whole graph share one set of fair components.

Medians of three interleaved runs of each build on one shared Linux host with 64 Neoverse-V3
cores, each workload pinned to a core. Every run passed with the same counts. See the individual
runs in [liveness.csv](liveness.csv).

| Workload | Matching | Peak bytes/state before | After | Seconds before | After |
| --- | --- | ---: | ---: | ---: | ---: |
| Alternating bit | 128-bit | 238.9 | 120.1 | 1.842 | 1.891 |
| Alternating bit | Exact | 469.4 | 334.5 | 3.259 | 2.629 |
| Alternating bit, four properties | 128-bit | 262.6 | 127.6 | 2.940 | 2.153 |
| Alternating bit, four properties | Exact | 495.3 | 352.2 | 4.353 | 2.979 |
| Grid, four properties | 128-bit | 167.6 | 56.1 | 0.466 | 0.277 |
| Grid, four properties | Exact | 133.0 | 53.3 | 0.473 | 0.224 |
| SendCreditStreams | 128-bit | 186.7 | 74.0 | 0.263 | 0.266 |
| SendCreditStreams | Exact | 251.8 | 118.7 | 0.464 | 0.373 |
| SendCreditStreams, four groups | 128-bit | 141.5 | 61.2 | 13.300 | 14.576 |
| SendCreditStreams, four groups | Exact | 196.8 | 108.3 | 21.706 | 19.302 |

With one property, a 128-bit check takes about as long as before, up to 10% longer on the largest
workload: the lookup it saves was of a slot already in cache, while reading a fingerprint apart
from its slot can miss. So the change saves time only in exact matching and with several
properties. Keeping fingerprints in the slots, which was not built, would cost an estimated 8
bytes a state more.
Group spans, whose 7 MB is mostly the process itself, does not change beyond noise.

A broken 128-bit property now takes the time of a second search, as a `check` that stops does.

## Liveness on several threads

`live` used to run on one thread only. Now `.threads(n).live()` and `.parallel().live()` run the
search that [builds traces](#traces-on-several-threads), in which each thread also records the
states it expands and the steps out of them. The threads then gather those parts into the graph one
thread records, array for array, and one thread analyzes it.

Median milliseconds, then peak MB, on Linux aarch64 with Rust 1.101.0 and 64 Neoverse-V3 cores
shared with other work at a load average of about 20. `live` is one thread through the serial
search. Four groups ran 3 times in 128-bit mode and once in exact mode, the rest 5 times. Every run
passed with the same states and steps. See each run in [live-threads.csv](live-threads.csv).

| Workload | Matching | `live` | 1 | 2 | 4 | 8 | 16 | 32 | 64 |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Alternating bit | 128-bit | 1,576 | 1,718 | 1,667 | 1,025 | 626 | 402 | 320 | 325 |
| Alternating bit | Exact | 1,932 | 2,538 | 2,411 | 1,536 | 1,013 | 764 | 667 | 660 |
| SendCreditStreams | 128-bit | 234 | 256 | 162 | 94 | 62 | 45 | 41 | 47 |
| SendCreditStreams | Exact | 246 | 286 | 187 | 102 | 67 | 53 | 45 | 49 |
| SendCreditStreams, four groups | 128-bit | 13,150 | 13,575 | 7,734 | 4,471 | 2,847 | 2,082 | 1,709 | 1,650 |
| SendCreditStreams, four groups | Exact | 15,631 | 17,395 | 10,446 | 5,800 | 3,502 | 2,376 | 1,894 | 1,743 |

| Workload | Matching | `live` | 1 | 2 | 4 | 8 | 16 | 32 | 64 |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Alternating bit | 128-bit | 98 | 152 | 163 | 170 | 167 | 185 | 234 | 325 |
| Alternating bit | Exact | 271 | 337 | 338 | 342 | 352 | 365 | 390 | 481 |
| SendCreditStreams | 128-bit | 23 | 34 | 41 | 47 | 44 | 52 | 81 | 109 |
| SendCreditStreams | Exact | 36 | 46 | 52 | 56 | 63 | 57 | 73 | 104 |
| SendCreditStreams, four groups | 128-bit | 663 | 972 | 1,145 | 1,211 | 1,239 | 1,261 | 1,196 | 1,341 |
| SendCreditStreams, four groups | Exact | 1,178 | 1,341 | 1,410 | 1,475 | 1,544 | 1,545 | 1,566 | 1,672 |

At best that is 8.0 times as fast as `live` on four groups, 5.7 on SendCreditStreams, and 4.9 on the
alternating bit. On 32 threads or more, the analysis on one thread, about a second, is over half of
what four groups takes. On one thread the parallel search is 3 to 31% slower than the serial one, and
two threads gain nothing on the alternating bit in 128-bit mode.

Peak memory is up to 2 times one thread's on four groups and 4.7 on the smallest workload, where
each of 64 threads' first chunks weigh more. The threads hold a level's new states twice, once in the
order found and once in the order placed, and each keeps its steps until every state is found.

Since then `Fair::fairness` reads the state a step leads to, so the threads take each step again to
ask it, once that state is known to keep the invariant and the bounds. Against klaw at `d562361`, by
the medians of 5 alternating runs in 128-bit mode, that costs the alternating bit 28% on one thread,
16% on 8, and 7% on 32, and SendCreditStreams 18%, 14%, and 11%, with peak memory within 3%.

The threaded search also halves what is held of a new state, whose unused key it no longer keeps
beside it. An `exhaust` peaked 16 to 28% lower than on klaw at `92040e2`, on 16 and 64 threads of the
alternating bit and four groups in 128-bit mode, and took 5 to 18% less time. `check` and one-thread
`live` did not slow.

The threads now analyze the graph too. They find the states a counterexample may pass and peel off
those on no cycle, level by level, leaving only what lies on cycles to one thread, and check several
properties at once. Median milliseconds of that analysis alone, before / after, against klaw at
`c546065`, by a timer added to both builds, over 3 alternating runs in 128-bit mode (5 for the
alternating bit's first two rows on 2 and 4 threads) on Linux x86-64 with 24 hardware threads shared
with other work:

| Workload | 2 threads | 4 | 8 | 16 | 24 | 64 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| SendCreditStreams, four groups | 770 / 643 | 875 / 406 | 981 / 257 | 2,559 / 883 | 1,014 / 202 | 1,475 / 284 |
| Alternating bit | 53 / 49 | 54 / 49 | | | 67 / 48 | |
| Alternating bit, three trivial properties more | 249 / 254 | 219 / 214 | | | 261 / 240 | |
| Alternating bit, its property four times | | 300 / 81 | | | 309 / 65 | |

The runs on 16 threads shared the host with more work than the rest. On 24 threads four groups took
1.53 s in all, down from 2.47. All its states are peeled, while nearly all the alternating bit's lie
on cycles, so it gains only where several properties each split them: the trivial ones share one
split. Peak memory stayed within 3%.

## AES fingerprints

Fingerprints come from the hash in [hash.rs](../../src/hash.rs): four AES rounds per 16-byte block
on a CPU with AES instructions, and SipHash-1-3-128 on any other. klaw used SipHash for both modes
before, with the 128-bit variant from the `siphasher` crate and exact matching's 64 bits from the
standard library.

Medians and ranges in milliseconds of five alternating one-thread `check` runs, before and after, on Linux
arm64 (Neoverse-V3, shared with other work). Every run agreed on the counts. The grids come from
[the visited-set probe](../visited/probe.rs).

| Workload | Matching | SipHash | AES | Change |
| --- | --- | ---: | ---: | ---: |
| SendCreditStreams | 128-bit | 209 (195-217) | 194 (179-255) | -7% |
| SendCreditStreams | Exact | 431 (408-480) | 241 (232-265) | -44% |
| SendCreditStreams, four groups | 128-bit | 11,347 (10,900-15,033) | 10,492 (9,936-12,443) | -8% |
| Alternating bit | 128-bit | 1,693 (1,587-2,160) | 1,606 (1,507-2,123) | -5% |
| Alternating bit | Exact | 2,995 (2,788-3,322) | 2,354 (2,248-2,464) | -21% |
| Grid, 1,000,000 states of 8 bytes | 128-bit | 185 (176-187) | 171 (164-175) | -8% |
| Grid, 1,000,000 states of 8 bytes | Exact | 194 (186-199) | 166 (157-167) | -14% |
| Grid, 262,144 states of 512 bytes | 128-bit | 157 (154-159) | 96 (92-100) | -39% |

Host load spreads the longer runs' ranges into each other. Counted in user-space cycles, which
load moves less, five runs each of SendCreditStreams (612-644 million before, 553-562 after) and
the alternating bit (5,013-5,166 before, 4,800-4,846 after) do not overlap.

The AES rounds themselves are now a few percent of a search. The rest of hashing is walking a
state's fields, so states of many small fields gain least, and the table and the model's own
steps bound what a faster hash can save.

## Compact visited set

A safety search's visited set used to be a hash table a shard, each with an eighth to over half
of its slots empty, and all 1,024 doubling at about the same time. Now, in 128-bit mode:

- A shard keeps its fingerprints in a quotient filter. The shard and the slot a fingerprint
  belongs in fix some of its bits, so only the rest are stored, with 3 bits a slot that recover
  where each belongs. Every one of the 128 bits still counts.
- A full filter is frozen, and a second takes the rest: a quarter of its size, then half, until
  the two merge into one twice the first's size. So a shard of thousands takes about 15 to 21 bytes a
  state at any count, where a hash table took 19.4 to 38.9.

In exact mode a shard keeps its states end to end in chunks, and a hash table only of their
indices, 8 bytes each.

Medians on one Linux host with 64 Neoverse-V3 cores shared with other work, in 128-bit / exact
order, before and after, both with [AES fingerprints](#aes-fingerprints) and
[batched lookups](#batched-lookups). Every run passed with the same counts. A `check` ran three
times (alternating bit and four groups) or five, both builds and modes at once so they shared the
same load, and its time is in user-space cycles. Eight threads ran five times, alternating
between builds, and are timed by the clock. See the individual runs in [compact.csv](compact.csv).

| Workload | Checker | Peak bytes/state before | After | Time, after over before |
| --- | --- | ---: | ---: | ---: |
| Alternating bit | `check` | 39.0 / 266.2 | 36.7 / 247.9 | 1.29 / 1.01 |
| Alternating bit | 8 threads | 58.6 / 291.0 | 58.2 / 268.8 | 1.20 / 1.02 |
| SendCreditStreams | `check` | 59.0 / 130.1 | 45.2 / 101.1 | 1.19 / 0.89 |
| SendCreditStreams | 8 threads | 108.7 / 182.9 | 72.9 / 147.0 | 1.29 / 1.03 |
| SendCreditStreams, four groups | `check` | 39.2 / 105.7 | 31.3 / 83.4 | 1.14 / 1.05 |
| SendCreditStreams, four groups | 8 threads | 51.3 / 114.2 | 44.5 / 96.6 | 1.30 / 0.92 |
| Grid, 1,000,000 states of 8 bytes | `check` | 41.3 / 18.6 | 21.4 / 31.1 | 2.20 / 1.10 |

Before AES made hashing cheap, exact matching took up to 19% fewer cycles than before on one thread,
as it no longer hashes states again to grow. It now takes from 11% fewer to 5% more on these
models; an earlier run of four groups measured 10% more. States of a few bytes take more memory in exact
mode, as each has an index entry as large as itself.

The rest of a 128-bit check's peak is its frontier, the allocator's slack, and the process.

The filter costs 14 to 30% more time in 128-bit mode: finding a run takes more
instructions than probing a hash table, and there may be two filters to look in. On alternating
bit and four groups it mispredicts 1.6 to 1.8 times as many branches, and misses the L2 cache 1.8
to 2.2 times as often. A model whose steps cost almost nothing is the worst case: the 1,000,000-state grid of
[the visited benchmark](../visited/README.md#compact-shards) takes twice as long.

Two other layouts were no faster: marks that count how far each block's values spill, as in a
counting quotient filter, and a single filter that grows by a quarter to a third at a time.

## Reproduce

From the repository root on Linux, run:

```sh
quest gate nix develop --command python3 bench/state-matching/run.py
```

On Windows with the repository's pinned Rust toolchain and Python 3.12 or later, run:

```powershell
quest gate python bench/state-matching/run.py
```

The runner builds one release binary against this checkout's klaw, in
`.tmp/klaw-state-matching`, after downloading the pinned MoQ source, whose real producers the Group spans workload runs. It runs each sample in a
fresh process and rotates the leading mode across sequential repeats. `--case` selects an
individual workload, `--runs` changes the repeat count, `--matching` selects one mode, and
`--checker` selects `check`, `live`, `threads-N` or `live-N` for those on N threads, or a search that builds a trace, `cover`, `find`,
`exhaust`, or `bounded`, each with `-N` for threads, by default `check` and `live`. `--base REF`
alternates each sample with a build of klaw at `REF`, which must have the API that
[main.rs](main.rs) calls, threaded `live` among it. The `grid-*` cases, in [grid.rs](grid.rs),
step three counters, so nearly all their time is the search's own; they run only when named.

Throughput divides distinct states by in-process time for the full search and verdict. Peak RSS
comes from `VmHWM` in `/proc/self/status` on Linux and the peak working set on Windows. It
includes the whole benchmark process, including the frontier and liveness graph.
Peak bytes per state divides that RSS by the distinct-state count. The runner requires counts to
agree across modes and between check and live, and that each nonempty group-span history has
exactly one predecessor.
