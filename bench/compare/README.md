# Comparing klaw against TLC and Stateright

This benchmark compares `klaw 0.7.0`, `stateright 0.31.0`, and `TLC 1.7.4`.
The harness checks each run against the expected number of distinct states.
Matching counts alone cannot establish that two graphs have the same states and transitions.

## Workloads

- **SendCreditLive** (`41,622` distinct states) and **SendCreditStreams** (`296,373` distinct
  states): moq's send-credit protocol, in [`SendCredit.tla`](models/SendCredit.tla) for TLC and in
  its direct Rust port, [`send_credit/world.rs`](models/send_credit/world.rs), for the others.
  All three tools reach the exact same state counts. Safety includes the spec's `Progress`, an action
  property that every step raises a measure. Liveness adds `<>Quiet` under `WF_vars(System)`.
- **SendCreditStreams, 4 groups** (`10,969,374` distinct states): extends `SendCreditStreams` from
  3 to 4 groups per subscription (56 inline bytes per state, 35.2M generated transitions).
- **Alternating bit** (`810,000` distinct states): two independent links over lossy, heap-backed
  4-slot FIFO channels ([`models/abp.rs`](models/abp.rs)). Its state graph is
  cyclic, most offered events are refused, and its liveness property requires strong fairness.
  The first Tarjan pass finds 20 components that starve a strongly fair class. Removing states
  that enable a starved class empties 16 components and leaves four for another pass each.
- **Async semaphore** (`985` histories): three real `async` tasks contend on a one-permit
  semaphore, one of which may be cancelled at any await ([`async_sem.rs`](models/async_sem.rs)).
  `klaw::history` replays every schedule of polls and cancellations through `klaw::Tasks`. Neither
  other tool polls futures, so it has nothing to compare against.

The models are vendored in [`models/`](models), so a run downloads nothing but crates and TLC:

| Files | From | Changes |
| --- | --- | --- |
| `SendCredit.tla`, its `*.cfg` | [`moq-dev/moq` at `b45179d`](https://github.com/moq-dev/moq/tree/b45179d39b1148cb9d3628bc73e1bed08ec2ab35/rs/moq-net/verify/credit) | None |
| `send_credit.rs`, `send_credit/` | [`kixel-ai/kio` at `83330d6`](https://github.com/kixel-ai/kio/tree/83330d603dbf330eee226e95672456e012776d57/lab/pure-machine/src) | Ported to klaw 0.7 |

[`SendCreditQuiets.tla`](models/SendCreditQuiets.tla) is this benchmark's own. The spec argues that
every behavior ends quiet through `Progress`, so none of its configs has TLC check liveness. The module
adds the property, and states its fairness through the spec's hand-written `Enabled`: with
`WF_vars(System)` itself, TLC took 109 seconds in one run of SendCreditLive on 8 threads, rather than the
2.9 below, as it computes `ENABLED System` by trying every step.

Both repositories are licensed under MIT or Apache-2.0, as klaw is. The port keeps every rule and
state. A session's step now returns the next session, and the world asks klaw for a copy to change
only once an action is enabled, so a refused one clones no world. It also gained the fairness and
liveness property the harness used to declare, and lost its Kani attributes and the replay helper
nothing here uses. The tests in `just ci` check all four TLA+ configs' state counts and three
injected regressions that must each break a rule.

## Methodology

- Host: Linux x86-64, Intel Core Ultra 7 270K Plus (24 cores), Rust 1.101.0, OpenJDK 8u514 (via
  `nixpkgs#tlaplus` 1.7.4). It was shared with other work,
  at a load average of 23 to 30. Its load slowed some runs several times over, those on 8 threads
  most, so the tables give medians and small differences between those rows mean little.
- Three sequential runs per workload and tool, rotating tool order across repeats, each sample in a
  fresh process.
- **Search** time is what each tool reports. `klaw` and `stateright` time the search alone. TLC's
  `Finished in` leaves out JVM startup and shutdown but includes parsing the spec, about 0.2 seconds
  here. States/s divides by it.
- **Process** time is the wall clock around the whole process, JVM startup included.
- **Matching** is how a tool tells states apart. Exact `Eq` cannot merge two different states. A
  hash can, more likely the narrower it is and the more states there are.
- Peak RSS is Linux `VmHWM` for the Rust binaries, built with `--release`, and `wait4` `ru_maxrss`
  for TLC. TLC ran with the JVM's default heap limit, which bounds how much it takes.
- `stateright` adapts the exact same machine via `stateright::Model` with identical
  `invariant()` and `transition()` checks, using default `checker().threads(n).spawn_bfs().join()`.
  klaw also checks the model's `quiet()` rules in each state with no enabled event, as TLC does in
  its invariants.
- `TLC` runs with `-deadlock -cleanup -nowarning -tool -workers N`, on the spec's own configs for
  safety and with `Quiets` added for liveness. The harness fails if TLC checks a temporal property in
  the first or none in the second. `-tool` reports its time in milliseconds rather than whole seconds.
- klaw's `live` checks the safety rules too, as TLC's liveness runs do.
- Raw per-run data is in [results.csv](results.csv).

## Results (medians of 3 runs)

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../../assets/charts/vs-stateright-dark.svg">
  <img src="../../assets/charts/vs-stateright-light.svg" alt="Single-thread safety throughput and memory per state of klaw's exact and 128-bit matching and Stateright on three models" width="100%">
</picture>

### SendCreditLive (`41,622` distinct states)

| Tool | Matching | Check | Threads | Search (s) | Process (s) | States/s | Peak RSS | Bytes/state |
| --- | --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| `klaw` | Exact `Eq` | Safety | 1 | 0.021 | 0.022 | 1,997,792 | 8.8 MiB | 220.7 |
| `klaw` | Exact `Eq` | Safety | 8 | 0.022 | 0.023 | 1,931,505 | 10.4 MiB | 262.1 |
| `klaw` | 128-bit | Safety | 1 | 0.024 | 0.025 | 1,753,243 | 5.8 MiB | 147.3 |
| `klaw` | 128-bit | Safety | 8 | 0.011 | 0.013 | 3,661,008 | 7.9 MiB | 198.9 |
| `stateright` 0.31 | 64-bit | Safety | 1 | 0.027 | 0.029 | 1,527,693 | 7.5 MiB | 190.0 |
| `stateright` 0.31 | 64-bit | Safety | 8 | 0.0072 | 0.0089 | 5,759,236 | 8.0 MiB | 201.5 |
| `TLC` 1.7.4 | 64-bit | Safety | 1 | 7.442 | 8.021 | 5,593 | 2.38 GiB | 61,330.4 |
| `TLC` 1.7.4 | 64-bit | Safety | 8 | 2.675 | 3.268 | 15,560 | 2.37 GiB | 61,089.9 |
| `klaw` | Exact `Eq` | Liveness (`WF`) | 1 | 0.027 | 0.029 | 1,524,615 | 8.8 MiB | 222.7 |
| `klaw` | Exact `Eq` | Liveness (`WF`) | 8 | 0.023 | 0.024 | 1,809,967 | 13.0 MiB | 326.8 |
| `klaw` | 128-bit | Liveness (`WF`) | 1 | 0.023 | 0.024 | 1,814,148 | 6.8 MiB | 170.4 |
| `klaw` | 128-bit | Liveness (`WF`) | 8 | 0.035 | 0.036 | 1,199,274 | 10.7 MiB | 268.6 |
| `TLC` 1.7.4 | 64-bit | Liveness (`WF`) | 1 | 8.604 | 9.174 | 4,838 | 2.39 GiB | 61,646.0 |
| `TLC` 1.7.4 | 64-bit | Liveness (`WF`) | 8 | 2.860 | 3.477 | 14,553 | 2.37 GiB | 61,189.5 |

### SendCreditStreams (`296,373` distinct states)

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../../assets/charts/vs-tlc-dark.svg">
  <img src="../../assets/charts/vs-tlc-light.svg" alt="Search throughput and peak memory of klaw's exact and 128-bit matching and TLC on SendCreditStreams, for safety and liveness on 1 and 8 threads" width="100%">
</picture>

| Tool | Matching | Check | Threads | Search (s) | Process (s) | States/s | Peak RSS | Bytes/state |
| --- | --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| `klaw` | Exact `Eq` | Safety | 1 | 0.214 | 0.217 | 1,382,047 | 29.4 MiB | 104.1 |
| `klaw` | Exact `Eq` | Safety | 8 | 0.064 | 0.066 | 4,663,106 | 32.6 MiB | 115.3 |
| `klaw` | 128-bit | Safety | 1 | 0.187 | 0.188 | 1,585,264 | 13.1 MiB | 46.5 |
| `klaw` | 128-bit | Safety | 8 | 0.052 | 0.053 | 5,710,793 | 17.0 MiB | 60.3 |
| `stateright` 0.31 | 64-bit | Safety | 1 | 0.254 | 0.257 | 1,169,037 | 30.8 MiB | 108.9 |
| `stateright` 0.31 | 64-bit | Safety | 8 | 0.048 | 0.050 | 6,154,691 | 33.4 MiB | 118.2 |
| `TLC` 1.7.4 | 64-bit | Safety | 1 | 56.656 | 57.177 | 5,231 | 2.74 GiB | 9,939.8 |
| `TLC` 1.7.4 | 64-bit | Safety | 8 | 11.685 | 12.257 | 25,364 | 2.75 GiB | 9,945.5 |
| `klaw` | Exact `Eq` | Liveness (`WF`) | 1 | 0.215 | 0.216 | 1,378,562 | 35.1 MiB | 124.1 |
| `klaw` | Exact `Eq` | Liveness (`WF`) | 8 | 0.196 | 0.199 | 1,514,928 | 53.2 MiB | 188.4 |
| `klaw` | 128-bit | Liveness (`WF`) | 1 | 0.214 | 0.216 | 1,382,595 | 21.9 MiB | 77.6 |
| `klaw` | 128-bit | Liveness (`WF`) | 8 | 0.094 | 0.097 | 3,147,948 | 40.2 MiB | 142.1 |
| `TLC` 1.7.4 | 64-bit | Liveness (`WF`) | 1 | 64.001 | 64.647 | 4,631 | 2.73 GiB | 9,881.8 |
| `TLC` 1.7.4 | 64-bit | Liveness (`WF`) | 8 | 13.791 | 14.382 | 21,490 | 2.76 GiB | 10,012.0 |

### SendCreditStreams, 4 groups (`10,969,374` distinct states)

| Tool | Matching | Check | Threads | Search (s) | Process (s) | States/s | Peak RSS | Bytes/state |
| --- | --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| `klaw` | Exact `Eq` | Safety | 1 | 9.514 | 9.516 | 1,152,927 | 869.5 MiB | 83.1 |
| `klaw` | Exact `Eq` | Safety | 8 | 1.323 | 1.326 | 8,291,821 | 979.1 MiB | 93.6 |
| `klaw` | 128-bit | Safety | 1 | 8.570 | 8.573 | 1,279,978 | 328.5 MiB | 31.4 |
| `klaw` | 128-bit | Safety | 8 | 1.203 | 1.213 | 9,115,462 | 440.4 MiB | 42.1 |
| `stateright` 0.31 | 64-bit | Safety | 1 | 11.123 | 11.152 | 986,186 | 925.4 MiB | 88.5 |
| `stateright` 0.31 | 64-bit | Safety | 8 | 1.847 | 1.878 | 5,938,083 | 929.8 MiB | 88.9 |
| `klaw` | Exact `Eq` | Liveness (`WF`) | 1 | 10.937 | 10.938 | 1,002,986 | 1.10 GiB | 107.3 |
| `klaw` | Exact `Eq` | Liveness (`WF`) | 8 | 2.438 | 2.473 | 4,499,034 | 1.43 GiB | 140.4 |
| `klaw` | 128-bit | Liveness (`WF`) | 1 | 10.489 | 10.492 | 1,045,829 | 633.2 MiB | 60.5 |
| `klaw` | 128-bit | Liveness (`WF`) | 8 | 2.108 | 2.120 | 5,202,629 | 1.14 GiB | 111.9 |

### Alternating bit (`810,000` distinct states, cyclic, heap-backed channels)

| Tool | Matching | Check | Threads | Search (s) | Process (s) | States/s | Peak RSS | Bytes/state |
| --- | --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| `klaw` | Exact `Eq` | Safety | 1 | 1.622 | 1.630 | 499,246 | 191.1 MiB | 247.4 |
| `klaw` | Exact `Eq` | Safety | 8 | 0.518 | 0.523 | 1,564,797 | 200.0 MiB | 258.9 |
| `klaw` | 128-bit | Safety | 1 | 1.407 | 1.408 | 575,833 | 27.9 MiB | 36.2 |
| `klaw` | 128-bit | Safety | 8 | 0.297 | 0.299 | 2,729,938 | 37.4 MiB | 48.4 |
| `stateright` 0.31 | 64-bit | Safety | 1 | 2.130 | 2.140 | 380,206 | 65.2 MiB | 84.4 |
| `stateright` 0.31 | 64-bit | Safety | 8 | 0.442 | 0.447 | 1,834,127 | 81.6 MiB | 105.7 |
| `klaw` | Exact `Eq` | Liveness (`SF`) | 1 | 1.659 | 1.662 | 488,381 | 256.2 MiB | 331.7 |
| `klaw` | Exact `Eq` | Liveness (`SF`) | 8 | 0.870 | 0.881 | 930,988 | 326.6 MiB | 422.7 |
| `klaw` | 128-bit | Liveness (`SF`) | 1 | 1.279 | 1.282 | 633,262 | 93.0 MiB | 120.4 |
| `klaw` | 128-bit | Liveness (`SF`) | 8 | 0.607 | 0.610 | 1,335,135 | 149.9 MiB | 194.1 |

### Async semaphore (`985` histories, of up to 9 polls and cancellations)

klaw checked every history in 0.39 ms, or 2.5 million histories a second, timing 1,000 checks in a
row on one thread. The process peaked at 3.2 MiB. `results.csv` counts all 985,000 histories.

## Reproduce

From the repository root on Linux:

```sh
nix develop --command nix shell --inputs-from . nixpkgs#tlaplus --command quest gate python3 bench/compare/run.py --runs 3 > bench/compare/results.csv
nix develop --command quest gate python3 bench/compare/run.py --scaling --runs 3 > bench/compare/scaling.csv
python3 bench/charts.py
```

The first command regenerates [results.csv](results.csv) for the comparison tables (`just bench` runs `bench/compare/run.py` directly, skipping TLC if `tlc` is not on `PATH`). The second regenerates [scaling.csv](scaling.csv) for the scaling chart. Its one-thread rows use the parallel search, matching the 8-thread scaling comparison rather than the serial search in the comparison tables. `python3 bench/charts.py` draws all six charts from both files.
Pass `--skip-tlc` to run only `klaw` and `stateright`, or `--case <name>` (repeatable: `credit-live`, `credit-streams`, `credit-four`, `abp`, `async-sem`) to run specific workloads.

### Fingerprint matching ROI

`quotient-roi.csv` records the controlled five-run alternating comparison used by the visited-table
consolidation quest. It runs the quotient filter and a plain `HashTable<[u64; 2]>` in fresh processes
for the 4-group SendCreditStreams and ABP workloads, in release and dev-opt-klaw builds, with one and
eight search threads. Every run returned the expected state count. RSS is process `VmHWM` and throughput
is distinct states per search second. The five-run medians are recorded in the PR body. The quotient
filter saves less than 20% peak RSS in the eight-thread runs and is slower in every workload, so the
plain table is retained.
